//! A run's conversation as it happened, kept between requests: each look
//! the model was shown, its call with the reasoning it came with (under the
//! provider's own field names), and one result for that call. Modeled on
//! Orb's assistant transcript (lab 32).
//!
//! Requests repeat it byte for byte, so the prompt cache holds from one look
//! to the next. Two things change it, each in a batch so the cache breaks
//! rarely: earlier looks lose their screenshot and listing (only the newest
//! few keep them), and past a size budget the oldest turns become short lines.
//! Reasoning goes back only to the endpoint and model that wrote it, and not
//! at all when the request options say not to keep it.

use serde_json::{Value, json};

use crate::{ANTHROPIC_THINKING, Client, REASONING_FIELDS, ToolCall, Ttl, cache_control, image_part, system_message};

/// Earlier looks keep their screenshots up to `SHOTS_MAX`; past that only the
/// newest `SHOTS_MIN` do. With the look being sent, the model sees 3 to 5.
const SHOTS_MAX: usize = 4;
const SHOTS_MIN: usize = 2;
/// How big the conversation may grow before its oldest turns go, in
/// characters, a kept screenshot counted as `SHOT_CHARS`. A smaller context
/// lowers it (`fit`); a larger one doesn't raise it, since every look reads
/// all of it again.
const BUDGET: usize = 60_000;
const MIN_BUDGET: usize = 8_000;
/// Tokens a request needs besides the conversation: system and tools, the
/// look being sent, and the reply with its reasoning.
const RESERVE_TOKENS: u64 = 10_000;
/// Characters per token, on the low side: listings and JSON run short.
const CHARS_PER_TOKEN: u64 = 3;
const SHOT_CHARS: usize = 6_000;
/// In place of a look's listing and screenshot once they are gone.
pub const GONE: &str = "(This look's screenshot and on-screen text are no longer kept.)";
/// The result of a call nothing was said about.
const NO_RESULT: &str = "(no result)";
const EARLIER: &str = "Earlier in this conversation (older turns, summarized):";
const LINE_CHARS: usize = 400;

/// What the model is shown at one look.
#[derive(Clone, Debug, Default)]
pub struct Look {
    /// Shown before the view and left out of summaries. Always-on keeps
    /// what the user said here, then moves it to the head itself.
    pub preface: String,
    /// The time and what is in front.
    pub text: String,
    /// Kept even when a long window title and the screenshot are dropped.
    pub zoomed: bool,
    /// Shown as "Look N." so the model can cite it (task mode).
    pub number: Option<usize>,
    /// The listing and caption go with the screenshot.
    pub detail: String,
    pub caption: String,
    pub jpeg: Option<Vec<u8>>,
    /// Names this look: its saved copy, and what a caller keeps about it.
    pub id: u128,
}

#[derive(Debug)]
struct Line {
    text: String,
    user: bool,
}

/// One line, including the ellipsis if it needs one.
fn compact(text: &str, limit: usize) -> String {
    let mut line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if let Some((cut, _)) = line.char_indices().nth(limit) {
        line.truncate(cut);
        line.pop();
        line.push('…');
    }
    line
}

#[derive(Debug)]
struct Turn {
    look: Look,
    /// The assistant message, with the id `result` answers.
    reply: Value,
    /// `reply`'s size as sent.
    reply_chars: usize,
    /// The endpoint and model that wrote `reply`: its reasoning is theirs.
    by: (String, String),
    id: String,
    /// Name and arguments for the summary, without the steps.
    call: String,
    /// What came of the call, a line at a time, until the next look.
    result: Vec<Line>,
}

impl Turn {
    fn size(&self) -> usize {
        let shot = if self.look.jpeg.is_some() { SHOT_CHARS } else { 0 };
        self.look.preface.len() + self.look.text.len() + self.look.detail.len() + self.look.caption.len() + shot + self.reply_chars + self.result.iter().map(|l| l.text.len()).sum::<usize>()
    }

    fn summary(&self) -> Line {
        let view = &self.look.text;
        let call = if !view.is_empty() && view.chars().count() <= 100 { format!("{view}; {}", self.call) } else { self.call.clone() };
        let tag = match (self.look.number, self.look.zoomed) {
            (Some(n), true) => format!("[look {n}, zoomed] "),
            (Some(n), false) => format!("[look {n}] "),
            (None, true) => "[zoomed] ".into(),
            (None, false) => String::new(),
        };
        let call = format!("{tag}{call}");
        let user = self.result.iter().any(|l| l.user);
        let mut results: Vec<_> = self.result.iter().collect();
        // Reserve up to half the line for results. If they won't fit, put
        // the user's answer before any long list of steps.
        let room = self.result.iter().map(|l| l.text.chars().count() + 2).sum::<usize>();
        let call = compact(&call, LINE_CHARS - room.min(LINE_CHARS / 2));
        if user && call.chars().count() + room > LINE_CHARS {
            results.sort_by_key(|l| !l.user);
        }
        let mut parts = vec![call.as_str()];
        parts.extend(results.iter().map(|l| l.text.as_str()));
        Line { text: compact(&parts.join("; "), LINE_CHARS), user }
    }
}

#[derive(Debug, Default)]
struct Earlier {
    lines: Vec<Line>,
    omitted: usize,
}

impl Earlier {
    fn missing(&self) -> String {
        if self.omitted == 0 { String::new() } else { format!("\n({} earlier turns not shown)", self.omitted) }
    }

    fn size(&self) -> usize {
        if self.lines.is_empty() && self.omitted == 0 {
            return 0;
        }
        EARLIER.len() + self.missing().len() + self.lines.iter().map(|l| 1 + l.text.chars().count()).sum::<usize>()
    }

    fn push(&mut self, line: Line, limit: usize) {
        self.lines.push(line);
        while self.size() > limit && !self.lines.is_empty() {
            let oldest = self.lines.iter().position(|l| !l.user).unwrap_or(0);
            self.lines.remove(oldest);
            self.omitted += 1;
        }
    }

    fn after(&self, head: &str) -> String {
        let mut text = head.to_string();
        if !self.lines.is_empty() || self.omitted > 0 {
            if !text.is_empty() {
                text.push_str("\n\n");
            }
            text.push_str(EARLIER);
            text.push_str(&self.missing());
            for line in &self.lines {
                text.push('\n');
                text.push_str(&line.text);
            }
        }
        text
    }
}

#[derive(Debug)]
pub struct Transcript {
    /// First in the conversation whatever is dropped: the goal, or what the
    /// user said in looks no longer kept.
    pub head: String,
    earlier: Earlier,
    ttl: Ttl,
    turns: Vec<Turn>,
    /// Lines for the next look: things the model should know that no call of
    /// its own led to (a reply that couldn't be used).
    next: Vec<String>,
    calls: usize,
    /// See `BUDGET`.
    budget: usize,
}

/// The reasoning fields Cube replays, all of them.
pub(super) fn strip_reasoning(reply: &mut Value) {
    if let Some(o) = reply.as_object_mut() {
        for k in REASONING_FIELDS.iter().chain([&ANTHROPIC_THINKING]) {
            o.remove(*k);
        }
    }
}

/// The caption comes last so a text-only breakpoint covers the screenshot.
fn look_message(head: Option<&str>, next: &[String], look: &Look, marker: Option<Ttl>, image: &dyn Fn(&Look, &[u8]) -> Value) -> Value {
    let next = next.join("\n");
    let view = match look.number {
        Some(n) => format!("Look {n}. {}", look.text),
        None => look.text.clone(),
    };
    let parts = [head.unwrap_or(""), &next, &look.preface, &view, &look.detail];
    let text: Vec<&str> = parts.into_iter().filter(|p| !p.is_empty()).collect();
    let mut content = vec![json!({"type":"text","text":text.join("\n\n")})];
    if let Some(jpeg) = &look.jpeg {
        let caption = if look.caption.is_empty() { "Screenshot above." } else { &look.caption };
        content.push(image(look, jpeg));
        content.push(json!({"type":"text","text":caption}));
    }
    if let Some(ttl) = marker {
        content.last_mut().unwrap()["cache_control"] = cache_control(ttl);
    }
    json!({"role":"user","content":content})
}

impl Transcript {
    pub fn new(head: impl Into<String>, ttl: Ttl) -> Self {
        Self { head: head.into(), earlier: Earlier::default(), ttl, turns: vec![], next: vec![], calls: 0, budget: BUDGET }
    }

    /// Size the conversation for a model whose context holds this many
    /// tokens, where the endpoint says. Returns the new budget in characters
    /// when it changed.
    pub fn fit(&mut self, context_tokens: Option<u64>) -> Option<usize> {
        let room = |n: u64| usize::try_from(n.saturating_sub(RESERVE_TOKENS).saturating_mul(CHARS_PER_TOKEN)).unwrap_or(usize::MAX);
        let budget = context_tokens.map_or(BUDGET, room).clamp(MIN_BUDGET, BUDGET);
        (std::mem::replace(&mut self.budget, budget) != budget).then_some(budget)
    }

    /// The request for `look`: system, every turn so far, then the look.
    pub fn messages(&self, client: &Client, system: &str, look: &Look) -> Vec<Value> {
        self.render(client, system, look, &|_, jpeg| image_part(jpeg))
    }

    /// The same request for keeping on disk: without the system prompt, and
    /// each screenshot named by its look's id.
    pub fn record(&self, client: &Client, look: &Look) -> Vec<Value> {
        let mut out = self.render(client, "", look, &|l, _| json!({"type":"image_url","image_url":{"url":format!("look:{}", l.id)}}));
        out.remove(0);
        out
    }

    fn render(&self, client: &Client, system: &str, look: &Look, image: &dyn Fn(&Look, &[u8]) -> Value) -> Vec<Value> {
        let me = (client.endpoint.as_str(), client.model.as_str());
        let keep = !client.options.drop_reasoning;
        let first = self.earlier.after(&self.head);
        let mut head = Some(first.as_str());
        let mut out = vec![system_message(system, self.ttl)];
        for t in &self.turns {
            out.push(look_message(head.take(), &[], &t.look, None, image));
            let mut reply = t.reply.clone();
            if !keep || (t.by.0.as_str(), t.by.1.as_str()) != me {
                strip_reasoning(&mut reply);
            }
            out.push(reply);
            let result = if t.result.is_empty() { NO_RESULT.into() } else { t.result.iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join("\n") };
            out.push(json!({"role":"tool","tool_call_id":t.id,"content":result}));
        }
        out.push(look_message(head, &self.next, look, Some(self.ttl), image));
        out
    }

    /// The model answered `look` with `call`: from now on both are part of
    /// the conversation, and what follows is the call's result.
    pub fn push(&mut self, client: &Client, mut look: Look, call: &ToolCall) {
        self.calls += 1;
        let mut reply = call.message.clone();
        if !reply["tool_calls"].is_array() {
            reply["tool_calls"] = json!([{"type":"function","function":{"name":call.name,"arguments":call.args.to_string()}}]);
        }
        // Each result answers one call: a provider that numbers every call
        // the same (or not at all) gets ids of its own. Nine letters and
        // digits, which every provider takes.
        let id = match reply["tool_calls"][0]["id"].as_str() {
            Some(id) if !id.is_empty() && !self.turns.iter().any(|t| t.id == id) => id.to_string(),
            _ => format!("call{:05}", self.calls % 100_000),
        };
        reply["tool_calls"][0]["id"] = id.clone().into();
        // Rendered the same as it was sent, the lines for this look first.
        if !self.next.is_empty() {
            let next = std::mem::take(&mut self.next).join("\n");
            look.preface = if look.preface.is_empty() { next } else { format!("{next}\n\n{}", look.preface) };
        }
        let reply_chars = reply.to_string().len();
        let mut description = call.name.clone();
        if let Some(args) = call.args.as_object() {
            for (key, value) in args {
                if key != "steps" {
                    description.push_str(&format!(" {key}={value}"));
                }
            }
        }
        self.turns.push(Turn { look, reply, reply_chars, by: (client.endpoint.clone(), client.model.clone()), id, call: compact(&description, LINE_CHARS), result: vec![] });
    }

    /// Something that came of the last call; before any call, something the
    /// first look says.
    pub fn note(&mut self, line: impl Into<String>) {
        self.result(line.into(), false);
    }

    /// An answer or decision from the user. Keep it ahead of other results
    /// when space runs short.
    pub fn note_user(&mut self, line: impl Into<String>) {
        self.result(line.into(), true);
    }

    fn result(&mut self, text: String, user: bool) {
        match self.turns.last_mut() {
            Some(t) => t.result.push(Line { text, user }),
            None => self.next.push(text),
        }
    }

    /// Something the next look says, ahead of what it shows.
    pub fn note_next(&mut self, line: impl Into<String>) {
        self.next.push(line.into());
    }

    /// Summarize the oldest turns in batches. Return their looks so the
    /// caller can keep what it needs from them.
    pub fn trim(&mut self) -> Vec<Look> {
        let shots = self.turns.iter().filter(|t| t.look.jpeg.is_some()).count();
        if shots > SHOTS_MAX {
            let mut drop = shots - SHOTS_MIN;
            for t in self.turns.iter_mut().filter(|t| t.look.jpeg.is_some()) {
                if drop == 0 {
                    break;
                }
                t.look.jpeg = None;
                t.look.detail = GONE.into();
                t.look.caption.clear();
                drop -= 1;
            }
        }
        // Past the budget, down to a quarter under it.
        let mut size = self.size();
        if size <= self.budget {
            return vec![];
        }
        let keep = self.budget - self.budget / 4;
        size -= self.earlier.size();
        let mut cut = 0;
        while cut + 1 < self.turns.len() && size + self.earlier.size() > keep {
            let turn = &self.turns[cut];
            size -= turn.size();
            self.earlier.push(turn.summary(), self.budget / 6);
            cut += 1;
        }
        self.turns.drain(..cut).map(|t| t.look).collect()
    }

    fn size(&self) -> usize {
        self.head.len() + self.earlier.size() + self.next.iter().map(String::len).sum::<usize>() + self.turns.iter().map(Turn::size).sum::<usize>()
    }

    /// The looks still in the conversation, oldest first.
    pub fn looks(&self) -> impl Iterator<Item = &Look> {
        self.turns.iter().map(|t| &t.look)
    }

    pub fn is_empty(&self) -> bool {
        self.turns.is_empty()
    }

    /// Start over, keeping the head.
    pub fn clear(&mut self) {
        self.earlier = Earlier::default();
        self.turns.clear();
        self.next.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn client(model: &str) -> Client {
        Client::new("http://localhost:5000/v1", "", model)
    }

    fn call(name: &str, id: &str, reasoning: &str) -> ToolCall {
        let message = json!({"role":"assistant","content":"","reasoning_content":reasoning,
            "tool_calls":[{"id":id,"type":"function","function":{"name":name,"arguments":"{}"}}]});
        ToolCall { name: name.into(), args: json!({}), cost: None, prompt_tokens: 0, cached_tokens: 0, output_tokens: 0, sent_bytes: 0, message, reasoning: reasoning.into(), text: String::new() }
    }

    fn look(n: usize) -> Look {
        Look { text: format!("Now 12:00:0{n}."), detail: "t1 OK".into(), caption: format!("Above: screenshot {n}."), jpeg: Some(vec![255, 216]), ..Default::default() }
    }

    #[test]
    fn each_request_extends_the_last() {
        let c = client("m");
        let mut t = Transcript::new("Goal: g", Ttl::Short);
        let mut first = t.messages(&c, "sys", &look(1));
        assert_eq!(first.len(), 2);
        assert_eq!(first[1]["content"], json!([
            {"type":"text","text":"Goal: g\n\nNow 12:00:01.\n\nt1 OK"},
            image_part(&[255, 216]),
            {"type":"text","text":"Above: screenshot 1.","cache_control":cache_control(Ttl::Short)}
        ]));
        t.push(&c, look(1), &call("computer", "x", "the field is empty"));
        t.note("1. click t1 → changed");
        t.note_next("Your last reply could not be used.");
        let mut second = t.messages(&c, "sys", &look(2));
        first[1]["content"][2].as_object_mut().unwrap().remove("cache_control");
        assert_eq!(serde_json::to_vec(&second[..first.len()]).unwrap(), serde_json::to_vec(&first).unwrap());
        assert_eq!(second[2]["reasoning_content"], "the field is empty");
        assert_eq!(second[2]["tool_calls"][0]["id"], "x");
        assert_eq!(second[3], json!({"role":"tool","tool_call_id":"x","content":"1. click t1 → changed"}));
        assert_eq!(second[4]["content"][0]["text"], "Your last reply could not be used.\n\nNow 12:00:02.\n\nt1 OK");
        assert_eq!(second[4]["content"][2]["cache_control"], cache_control(Ttl::Short));
        // Once answered, the look keeps the line it was sent with.
        t.push(&c, look(2), &call("idle", "x", ""));
        let third = t.messages(&c, "sys", &Look { text: "Now".into(), ..Default::default() });
        second[4]["content"][2].as_object_mut().unwrap().remove("cache_control");
        assert_eq!(serde_json::to_vec(&third[..second.len()]).unwrap(), serde_json::to_vec(&second).unwrap());
        assert_eq!(third[7]["content"], json!([{"type":"text","text":"Now","cache_control":cache_control(Ttl::Short)}]));
        assert_eq!(third[5]["tool_calls"][0]["id"], "call00002", "a repeated id is replaced");
        assert_eq!(third[6]["content"], NO_RESULT);
    }

    #[test]
    fn dropped_turns_leave_a_summary_in_the_cached_prefix() {
        let c = client("m");
        let mut t = Transcript::new("Goal: g", Ttl::Short);
        t.fit(Some(4096));
        let mut computer = call("computer", "x", "private reasoning");
        computer.args = json!({"note":"save draft","steps":[{"action":"click","target":"t3"}],"wake":{"minutes":5}});
        t.push(&c, look(1), &computer);
        t.note("1. click t3 → changed");
        t.note("2. wait → unchanged");
        t.push(&c, look(2), &call("idle", "y", ""));
        assert_eq!(t.trim().len(), 1);
        let next = Look { text: "Now".into(), ..Default::default() };
        let mut first = t.messages(&c, "sys", &next);
        let text = first[1]["content"][0]["text"].as_str().unwrap();
        assert_eq!(text, format!("Goal: g\n\n{EARLIER}\nNow 12:00:01.; computer note=\"save draft\" wake={{\"minutes\":5}}; 1. click t3 → changed; 2. wait → unchanged\n\nNow 12:00:02.\n\nt1 OK"));
        assert_eq!(t.record(&c, &next)[0]["content"][0]["text"], text);
        t.push(&c, next, &call("tell", "z", ""));
        assert!(t.trim().is_empty());
        let second = t.messages(&c, "sys", &look(3));
        first.last_mut().unwrap()["content"][0].as_object_mut().unwrap().remove("cache_control");
        assert_eq!(serde_json::to_vec(&second[..first.len()]).unwrap(), serde_json::to_vec(&first).unwrap());
        t.clear();
        assert_eq!(t.messages(&c, "sys", &look(4))[1]["content"][0]["text"], "Goal: g\n\nNow 12:00:04.\n\nt1 OK");
    }

    #[test]
    fn user_answers_outlast_other_turns_then_the_oldest_answer_goes() {
        let c = client("m");
        let mut t = Transcript::new("", Ttl::Short);
        t.fit(Some(4096));
        // The smallest budget holds three full summary lines.
        for n in 0..=7 {
            t.push(&c, look(n), &call("computer", "", ""));
            t.note("x".repeat(500));
            if matches!(n, 0 | 3 | 5 | 6) {
                t.note_user(format!("The user answered: choice {n}"));
            }
            t.trim();
            assert!(t.earlier.size() <= t.budget / 6);
            if n == 5 {
                let shown = t.earlier.after("");
                assert!(shown.contains("(2 earlier turns not shown)"));
                assert!(shown.contains("choice 0") && shown.contains("choice 3") && shown.contains("12:00:04."));
            }
        }
        let messages = t.messages(&c, "sys", &look(8));
        let text = messages[1]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("(4 earlier turns not shown)") && !text.contains("choice 0"));
        assert!(text.contains("choice 3") && text.contains("choice 5") && text.contains("choice 6"));
        t.clear();
        assert_eq!(t.size(), 0);
    }

    #[test]
    fn zoom_survives_a_long_view_and_a_dropped_caption() {
        let mut t = Transcript::new("", Ttl::Short);
        let view = Look { zoomed: true, text: "long window title ".repeat(20), ..Default::default() };
        t.push(&client("m"), view, &call("computer", "", ""));
        assert!(t.turns[0].summary().text.starts_with("[zoomed] computer"));
    }

    #[test]
    fn a_numbered_look_says_its_number_and_keeps_it_in_the_summary() {
        let look = Look { number: Some(7), zoomed: true, text: "In front: Notes".into(), ..Default::default() };
        let m = look_message(None, &[], &look, None, &|_, _| json!({}));
        assert_eq!(m["content"][0]["text"], "Look 7. In front: Notes");
        let mut t = Transcript::new("", Ttl::Short);
        t.push(&client("m"), Look { text: "long window title ".repeat(20), ..look }, &call("computer", "", ""));
        assert!(t.turns[0].summary().text.starts_with("[look 7, zoomed] computer"));
    }

    #[test]
    fn summary_is_one_line_cut_on_a_character_boundary() {
        let c = client("m");
        let mut t = Transcript::new("", Ttl::Short);
        let mut tell = call("tell", "", "");
        tell.args = json!({"message":"Draft ready"});
        t.push(&c, look(1), &tell);
        t.note(format!("Shown.\n{}", "🌏".repeat(500)));
        t.fit(Some(4096));
        t.push(&c, look(2), &call("idle", "", ""));
        t.trim();
        let line = &t.earlier.lines[0].text;
        assert!(line.contains("tell message=\"Draft ready\"; Shown. 🌏"));
        assert!(line.ends_with('…') && line.chars().count() == LINE_CHARS);
    }

    #[test]
    fn reasoning_goes_back_only_to_its_model() {
        let mut t = Transcript::new("", Ttl::Short);
        t.push(&client("a"), look(1), &call("idle", "x", "thinking"));
        assert_eq!(t.messages(&client("a"), "s", &look(2))[2]["reasoning_content"], "thinking");
        assert!(t.messages(&client("b"), "s", &look(2))[2].get("reasoning_content").is_none());
        let mut off = client("a");
        off.options.drop_reasoning = true;
        assert!(t.messages(&off, "s", &look(2))[2].get("reasoning_content").is_none());
    }

    #[test]
    fn screenshots_and_old_turns_go_in_batches() {
        let c = client("m");
        let mut t = Transcript::new("Goal: g", Ttl::Short);
        let shots = |t: &Transcript| t.looks().filter(|l| l.jpeg.is_some()).count();
        let mut seen = vec![];
        for n in 0..9 {
            t.push(&c, look(n), &call("idle", "", ""));
            assert!(t.trim().is_empty());
            seen.push(shots(&t));
        }
        assert_eq!(seen, [1, 2, 3, 4, 2, 3, 4, 2, 3]);
        assert_eq!(t.looks().next().unwrap().detail, GONE);
        assert_eq!(t.messages(&c, "sys", &look(9))[1]["content"], json!([{"type":"text","text":format!("Goal: g\n\nNow 12:00:00.\n\n{GONE}")}]));
        // Past the budget the oldest turns go, a quarter of it at once; the head stays.
        let big = "x".repeat(10_000);
        let mut dropped = 0;
        for n in 0..12 {
            t.push(&c, Look { text: big.clone(), ..look(n) }, &call("idle", "", ""));
            dropped += t.trim().len();
        }
        assert!(dropped > 0 && t.size() <= BUDGET);
        assert!(t.messages(&c, "s", &look(0))[1]["content"][0]["text"].as_str().unwrap().starts_with("Goal: g\n\n"));
    }

    #[test]
    fn a_small_context_lowers_the_budget() {
        let mut t = Transcript::new("", Ttl::Short);
        for (ctx, budget) in [(None, BUDGET), (Some(200_000), BUDGET), (Some(32_768), BUDGET), (Some(26_384), 49_152), (Some(4_096), MIN_BUDGET)] {
            t.fit(ctx);
            assert_eq!(t.budget, budget, "{ctx:?}");
            assert_eq!(t.fit(ctx), None, "unchanged");
        }
        let c = client("m");
        for n in 0..10 {
            t.push(&c, Look { text: "x".repeat(3_000), ..look(n) }, &call("idle", "", ""));
            t.trim();
        }
        // The newest turn stays even when it alone is over.
        assert_eq!(t.looks().count(), 1);
    }

    #[test]
    fn the_record_names_screenshots() {
        let c = client("m");
        let mut t = Transcript::new("", Ttl::Short);
        t.push(&c, Look { id: 7, ..look(1) }, &call("idle", "", ""));
        let r = t.record(&c, &Look { id: 8, ..look(2) });
        assert_eq!(r.len(), 4, "no system prompt");
        assert_eq!((&r[0]["content"][1]["image_url"]["url"], &r[3]["content"][1]["image_url"]["url"]), (&json!("look:7"), &json!("look:8")));
    }
}
