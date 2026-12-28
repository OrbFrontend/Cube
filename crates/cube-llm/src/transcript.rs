//! A run's conversation as it happened, kept between requests: each look
//! the model was shown, its reply with the reasoning it came with (under the
//! provider's own field names), and one result for each call in it. Modeled on
//! Orb's assistant transcript (lab 32).
//!
//! Requests repeat it byte for byte, so the prompt cache holds from one look
//! to the next. Two things change it, each in a batch so the cache breaks
//! rarely: earlier looks lose their screenshot and listing (only the newest
//! few keep them), and past a token limit the oldest turns are retired into a
//! rolling summary the model writes itself, as Orb's rolling compression does
//! (`compact`). Reasoning goes back only to the endpoint and model that wrote
//! it, and not at all when the request options say not to keep it.
//!
//! Size is counted in tokens. The provider's count of the last request is
//! the truth; what changed since (a reply, results, a look, turns retired,
//! screenshots dropped) is estimated: text at `CHARS_PER_TOKEN`, a screenshot
//! by its pixels as the model's family tokenizes images (`Vision`). Without a
//! count from the provider everything is estimated.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::route::Dialect;
use crate::{ANTHROPIC_THINKING, Client, Piece, REASONING_FIELDS, ToolCall, Ttl, cache_control, image_part, remove_replayed, system_message};

/// Earlier looks keep their screenshots up to `SHOTS_MAX`; past that only the
/// newest `SHOTS_MIN` do. With the look being sent, the model sees 3 to 5.
const SHOTS_MAX: usize = 4;
const SHOTS_MIN: usize = 2;
/// Cube's context, in tokens, unless Request options set one: what the
/// endpoint lists for the model, at most this, since every look reads all of
/// it again.
pub const CONTEXT: u64 = 128_000;
/// Room in the context for the reply and its reasoning.
const REPLY: u64 = 4_000;
const MIN_LIMIT: u64 = 3_000;
/// The system prompt and tools, while the provider hasn't counted a request.
const FIXED: u64 = 3_000;
/// Characters (bytes) per token, on the low side: listings and JSON run short.
const CHARS_PER_TOKEN: u64 = 3;
/// A screenshot whose size can't be read.
const SHOT_TOKENS: u64 = 1_600;
/// In place of a look's listing and screenshot once they are gone.
pub const GONE: &str = "(This look's screenshot and on-screen text are no longer kept.)";
/// The result of a call nothing was said about.
const NO_RESULT: &str = "(no result)";
/// And of one in a reply that ended before it was its turn (`finish`).
const NOT_RUN: &str = "Not run: Cube didn't get to it. Make it again if it still fits.";
const EARLIER: &str = "Earlier in this conversation (older turns, summarized):";
const LINE_CHARS: usize = 400;

/// A summary replaces either the retiring turns alone or the entire prefix.
/// `focus`: what the user asked to keep, besides what is always kept.
/// `must_call`: the request makes the model call a tool, as every other does.
fn summary_prompt(whole: bool, words: u64, focus: Option<&str>, must_call: bool) -> String {
    let task = if whole {
        "Combine the earlier summary and subsequent turns into one replacement summary."
    } else {
        "Write the next summary paragraph for the turns above, without repeating any earlier summary."
    };
    let focus = focus.map(|f| format!(" The user asked to keep this in particular: {f}")).unwrap_or_default();
    let how = Piece::Summary.how(must_call);
    format!("Cube is shortening this conversation. {task} {how} Use plain prose under {words} words, without headings or preamble. \
             Keep user requests, answers and decisions, actions and results, failed approaches, app and window state, exact details needed later and remaining work. \
             For each completed part, keep its look number and what it showed when available.{focus}")
}

/// Asks for the user's next message, to offer them in the message box.
fn suggestion_prompt(must_call: bool) -> String {
    format!("This is from Cube, not the user. You have replied and it is the user's turn. Write their next message for them: they see it in the empty message box, and use it only if they want to. \
             If the conversation makes the next step clear, write it as one definite instruction to you. Otherwise ask in general terms whether anything was missed, without naming what (like \"Any gaps left?\"). \
             Write as the user, in their language and tone: one line, 12 words at most, no quotes, options or explanation. Don't ask for what is already done or was declined. {}", Piece::Message.how(must_call))
}

fn tokens(chars: usize) -> u64 {
    (chars as u64).div_ceil(CHARS_PER_TOKEN)
}

/// How a model family turns a screenshot into tokens, from what each
/// provider documents. Only an estimate: the provider's own count of each
/// request replaces it once a request has been answered.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Vision {
    /// Claude: (w × h) / 750, scaled to a 1568 px long edge, ~1600 at most.
    Claude,
    /// OpenAI's high detail: within 2048², the short side at most 768, then
    /// 170 per 512 px tile plus 85.
    Gpt,
    /// Gemini: 258 for a small image, else 258 per 768 px tile.
    Gemini,
    /// Open vision models (Qwen-VL, most llama.cpp projectors): one token per
    /// 28 × 28 px.
    Patches,
}

impl Vision {
    fn of(client: &Client) -> Self {
        let model = client.model.to_lowercase();
        let name = model.rsplit('/').next().unwrap_or(&model);
        let o_series = name.len() > 1 && name.starts_with('o') && name.as_bytes()[1].is_ascii_digit();
        match Dialect::of(&client.endpoint) {
            _ if model.contains("claude") => Vision::Claude,
            _ if model.contains("gemini") => Vision::Gemini,
            _ if name.starts_with("gpt-") || name.starts_with("chatgpt") || o_series => Vision::Gpt,
            Dialect::Google => Vision::Gemini,
            Dialect::OpenAi => Vision::Gpt,
            _ => Vision::Patches,
        }
    }

    fn tokens(self, w: u64, h: u64) -> u64 {
        let fit = |(w, h): (u64, u64), side: u64, by_short: bool| {
            let edge = if by_short { w.min(h) } else { w.max(h) };
            if edge <= side { (w, h) } else { (w * side / edge, h * side / edge) }
        };
        match self {
            Vision::Claude => {
                let (w, h) = fit((w, h), 1568, false);
                (w * h).div_ceil(750).min(1600)
            }
            Vision::Gpt => {
                let (w, h) = fit(fit((w, h), 2048, false), 768, true);
                85 + 170 * w.div_ceil(512) * h.div_ceil(512)
            }
            Vision::Gemini if w <= 384 && h <= 384 => 258,
            Vision::Gemini => 258 * w.div_ceil(768) * h.div_ceil(768),
            Vision::Patches => w.div_ceil(28) * h.div_ceil(28),
        }
    }
}

/// Width and height from a JPEG's frame header.
fn jpeg_size(jpeg: &[u8]) -> Option<(u64, u64)> {
    if !jpeg.starts_with(&[0xFF, 0xD8]) {
        return None;
    }
    let mut i = 2;
    while i + 9 <= jpeg.len() {
        if jpeg[i] != 0xFF {
            return None;
        }
        let marker = jpeg[i + 1];
        if marker == 0xFF {
            i += 1;
            continue;
        }
        let be = |at: usize| u64::from(u16::from_be_bytes([jpeg[at], jpeg[at + 1]]));
        if (0xC0..=0xCF).contains(&marker) && !matches!(marker, 0xC4 | 0xC8 | 0xCC) {
            return Some((be(i + 7), be(i + 5)));
        }
        i += 2 + be(i + 2) as usize;
    }
    None
}

/// An image the user pasted into a message, or the model opened.
#[derive(Clone, Debug)]
pub struct Image {
    /// The message, or the result of the call, names it by this number.
    pub number: u32,
    /// Empty in a conversation from disk until `load_images`.
    pub jpeg: Arc<[u8]>,
}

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
    /// What the user pasted or the model opened. Unlike the screenshot, kept as long as the look.
    pub images: Vec<Image>,
    /// Names this look: its saved copy, and what a caller keeps about it.
    pub id: u128,
}

/// A line or paragraph of the summary, and how many turns it stands for.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Line {
    text: String,
    user: bool,
    turns: usize,
}

/// One line, including the ellipsis if it needs one.
fn one_line(text: &str, limit: usize) -> String {
    let mut line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if let Some((cut, _)) = line.char_indices().nth(limit) {
        line.truncate(cut);
        line.pop();
        line.push('…');
    }
    line
}

/// The model's calls and what came of them, or its reply in words. Saved as it is.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Call {
    /// The assistant message, with the ids the results answer. Words alone have
    /// no call, so no id and no result either.
    reply: Value,
    /// `reply`'s size as sent.
    reply_chars: usize,
    /// The endpoint and model that wrote `reply`: its reasoning is theirs.
    by: (String, String),
    #[serde(rename = "call_id")]
    id: String,
    /// Name and arguments for the summary, without the steps.
    #[serde(rename = "call")]
    line: String,
    /// What came of the call, a line at a time, until the next look.
    #[serde(default)]
    result: Vec<Line>,
    /// Nothing more comes of the call by itself (`finish`).
    #[serde(default)]
    done: bool,
    /// The calls after the first, each with its own result.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    more: Vec<Also>,
    /// How many of those have begun: what comes now is the result of the last
    /// of them, or of the first call while there is none.
    #[serde(default, skip_serializing_if = "none")]
    begun: usize,
}

fn none(n: &usize) -> bool {
    *n == 0
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Also {
    #[serde(rename = "call_id")]
    id: String,
    #[serde(default)]
    result: Vec<Line>,
}

impl Call {
    /// Each call's id and result.
    fn results(&self) -> impl Iterator<Item = (&str, &[Line])> {
        std::iter::once((self.id.as_str(), &self.result[..])).chain(self.more.iter().map(|a| (a.id.as_str(), &a.result[..])))
    }

    /// Every line that came of it.
    fn lines(&self) -> impl Iterator<Item = &Line> {
        self.results().flat_map(|(_, r)| r)
    }

    /// Where what comes now goes.
    fn open(&mut self) -> &mut Vec<Line> {
        match self.begun.checked_sub(1).and_then(|i| self.more.get_mut(i)) {
            Some(also) => &mut also.result,
            None => &mut self.result,
        }
    }

    /// The next call's turn. False: there is none.
    fn next(&mut self) -> bool {
        let more = self.begun < self.more.len();
        self.begun += usize::from(more);
        more
    }

    /// A reply in words alone.
    fn is_words(&self) -> bool {
        !self.reply["tool_calls"].is_array()
    }
}

#[derive(Debug)]
struct Turn {
    look: Look,
    /// The screenshot's tokens while it is kept.
    shot: u64,
    /// The tokens of the look's pasted images.
    pasted: u64,
    call: Call,
}

/// A turn as saved: without its screenshot and listing.
#[derive(Serialize, Deserialize)]
struct SavedTurn {
    id: u64,
    preface: String,
    text: String,
    #[serde(default)]
    zoomed: bool,
    #[serde(default)]
    number: Option<usize>,
    /// It had a screenshot or a listing: `GONE` stands in for them.
    #[serde(default)]
    gone: bool,
    /// The numbers of its pasted images. They are saved elsewhere.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    images: Vec<u32>,
    #[serde(flatten)]
    call: Call,
}

impl SavedTurn {
    fn of(t: &Turn) -> Self {
        let l = &t.look;
        Self {
            // Milliseconds since 1970: it fits.
            id: u64::try_from(l.id).unwrap_or(u64::MAX),
            preface: l.preface.clone(),
            text: l.text.clone(),
            zoomed: l.zoomed,
            number: l.number,
            gone: l.jpeg.is_some() || !l.detail.is_empty(),
            images: l.images.iter().map(|i| i.number).collect(),
            call: t.call.clone(),
        }
    }

    fn turn(self) -> Turn {
        let detail = if self.gone { GONE.into() } else { String::new() };
        let images: Vec<_> = self.images.into_iter().map(|number| Image { number, jpeg: Arc::default() }).collect();
        let pasted = SHOT_TOKENS * images.len() as u64;
        let look = Look { preface: self.preface, text: self.text, zoomed: self.zoomed, number: self.number, detail, images, id: self.id.into(), ..Look::default() };
        Turn { look, shot: 0, pasted, call: self.call }
    }
}

/// The conversation as saved (`Transcript::checkpoint`).
#[derive(Serialize, Deserialize)]
struct Checkpoint {
    head: String,
    earlier: Earlier,
    turns: Vec<SavedTurn>,
    next: Vec<String>,
    calls: usize,
}

/// One change since the checkpoint (`Transcript::take_changes`).
#[derive(Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
enum Change {
    /// A look and the call it led to. The lines waiting for it went with it.
    Turn(Box<SavedTurn>),
    /// Something that came of the last call.
    Result(Line),
    /// The next call of the same reply has its turn.
    Call,
    /// A line for the next look.
    Next { text: String },
    /// The last call is over.
    Done,
}

impl Turn {
    fn look_tokens(&self) -> u64 {
        let l = &self.look;
        tokens(l.preface.len() + l.text.len() + l.detail.len() + l.caption.len()) + if l.jpeg.is_some() { self.shot } else { 0 } + self.pasted
    }

    fn tokens(&self) -> u64 {
        self.look_tokens() + tokens(self.call.reply_chars + self.call.lines().map(|l| l.text.len()).sum::<usize>())
    }

    /// The turn as one line: the summary when the model's can't be had.
    fn summary(&self) -> Line {
        let view = &self.look.text;
        let line = &self.call.line;
        let call = if !view.is_empty() && view.chars().count() <= 100 { format!("{view}; {line}") } else { line.clone() };
        let tag = match (self.look.number, self.look.zoomed) {
            (Some(n), true) => format!("[look {n}, zoomed] "),
            (Some(n), false) => format!("[look {n}] "),
            (None, true) => "[zoomed] ".into(),
            (None, false) => String::new(),
        };
        let call = format!("{tag}{call}");
        let user = self.call.lines().any(|l| l.user);
        let mut results: Vec<_> = self.call.lines().collect();
        // Reserve up to half the line for results. If they won't fit, put
        // the user's answer before any long list of steps.
        let room = results.iter().map(|l| l.text.chars().count() + 2).sum::<usize>();
        let call = one_line(&call, LINE_CHARS - room.min(LINE_CHARS / 2));
        if user && call.chars().count() + room > LINE_CHARS {
            results.sort_by_key(|l| !l.user);
        }
        let mut parts = vec![call.as_str()];
        parts.extend(results.iter().map(|l| l.text.as_str()));
        Line { text: one_line(&parts.join("; "), LINE_CHARS), user, turns: 1 }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Earlier {
    lines: Vec<Line>,
    /// Turns whose summary was dropped to stay small.
    omitted: usize,
}

impl Earlier {
    fn is_empty(&self) -> bool {
        self.lines.is_empty() && self.omitted == 0
    }

    fn size(&self) -> usize {
        self.after("").len()
    }

    /// Past `limit` characters the oldest lines go, an answer from the user
    /// last; the line just added stays.
    fn push(&mut self, line: Line, limit: usize) {
        self.lines.push(line);
        while self.size() > limit && self.lines.len() > 1 {
            let older = &self.lines[..self.lines.len() - 1];
            let oldest = older.iter().position(|l| !l.user).unwrap_or(0);
            self.omitted += self.lines.remove(oldest).turns;
        }
    }

    fn after(&self, head: &str) -> String {
        let mut text = head.to_string();
        if self.is_empty() {
            return text;
        }
        if !text.is_empty() {
            text.push_str("\n\n");
        }
        text.push_str(EARLIER);
        if self.omitted > 0 {
            text.push_str(&format!("\n({} earlier turns not shown)", self.omitted));
        }
        for line in &self.lines {
            text.push('\n');
            text.push_str(&line.text);
        }
        text
    }
}

/// What `compact` did, for the log.
#[derive(Debug, Default)]
pub struct Compaction {
    /// The retired turns' looks, oldest first, so the caller can keep what
    /// it needs from them.
    pub looks: Vec<Look>,
    /// None when nothing was retired.
    pub note: Option<String>,
}

/// Asks the model for a summary: the request in, its words out.
pub type Write<'a> = dyn FnMut(&[Value]) -> Result<String, String> + 'a;

/// Why there is no summary.
enum NoSummary {
    /// The client was stopped.
    Stopped(String),
    Failed(String),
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
    /// Tokens a request may hold before the oldest turns are retired (`fit`).
    limit: u64,
    /// The context that limit leaves room for a reply in.
    context: u64,
    /// The provider's count of the last request, and Cube's estimate of the
    /// conversation as it was then.
    counted: Option<(u64, u64)>,
    /// Changes not saved yet, for one that is (`keep_changes`).
    changes: Option<Vec<Value>>,
}

/// The reasoning fields Cube replays, all of them.
pub(super) fn strip_reasoning(reply: &mut Value) {
    remove_replayed(reply, &REASONING_FIELDS);
    remove_replayed(reply, &[ANTHROPIC_THINKING]);
}

/// Makes the part for a look's screenshot, or for the pasted image with this number.
type ImagePart<'a> = &'a dyn Fn(&Look, Option<u32>, &[u8]) -> Value;

/// The caption comes last so a text-only breakpoint covers the screenshot.
fn look_message(head: Option<&str>, next: &[String], look: &Look, marker: Option<Ttl>, image: ImagePart) -> Value {
    let next = next.join("\n");
    let view = match look.number {
        Some(n) => format!("Look {n}. {}", look.text),
        None => look.text.clone(),
    };
    let parts = [head.unwrap_or(""), &next, &look.preface, &view, &look.detail];
    let text: Vec<&str> = parts.into_iter().filter(|p| !p.is_empty()).collect();
    let mut content = vec![];
    // Ahead of the text, which can then take the breakpoint.
    for i in look.images.iter().filter(|i| !i.jpeg.is_empty()) {
        content.push(json!({"type":"text","text":format!("Image {}:", i.number)}));
        content.push(image(look, Some(i.number), &i.jpeg));
    }
    content.push(json!({"type":"text","text":text.join("\n\n")}));
    if let Some(jpeg) = &look.jpeg {
        let caption = if look.caption.is_empty() { "Screenshot above." } else { &look.caption };
        content.push(image(look, None, jpeg));
        content.push(json!({"type":"text","text":caption}));
    }
    if let Some(ttl) = marker {
        content.last_mut().unwrap()["cache_control"] = cache_control(ttl);
    }
    json!({"role":"user","content":content})
}

impl Transcript {
    pub fn new(head: impl Into<String>, ttl: Ttl) -> Self {
        Self { head: head.into(), earlier: Earlier::default(), ttl, turns: vec![], next: vec![], calls: 0, limit: CONTEXT - REPLY, context: CONTEXT, counted: None, changes: None }
    }

    /// Size the conversation for the context set in the client's Request
    /// options, else `CONTEXT`, either way no more than the `listed` context
    /// where the endpoint says. Returns the new limit in tokens when it
    /// changed.
    pub fn fit(&mut self, client: &Client, listed: Option<u64>) -> Option<u64> {
        let chosen = client.options.context.unwrap_or(CONTEXT);
        self.context = listed.map_or(chosen, |l| l.min(chosen));
        let limit = self.context.saturating_sub(REPLY).max(MIN_LIMIT);
        (std::mem::replace(&mut self.limit, limit) != limit).then_some(limit)
    }

    /// The request for `look`: system, every turn so far, then the look.
    pub fn messages(&self, client: &Client, system: &str, look: &Look) -> Vec<Value> {
        self.render(client, system, self.turns.len(), Some(look), &|_, _, jpeg| image_part(jpeg))
    }

    /// The same request for keeping on disk: without the system prompt, and
    /// each screenshot named by its look's id.
    pub fn record(&self, client: &Client, look: &Look) -> Vec<Value> {
        let mut out = self.render(client, "", self.turns.len(), Some(look), &|l, pasted, _| {
            let url = pasted.map_or_else(|| format!("look:{}", l.id), |n| format!("pasted:{n}"));
            json!({"type":"image_url","image_url":{"url":url}})
        });
        out.remove(0);
        out
    }

    /// The request for the user's next message, as they may want to write it:
    /// the conversation so far, then what is asked. Neither that nor the
    /// answer (`Client::prose`) becomes part of it.
    pub fn suggest(&self, client: &Client, system: &str) -> Vec<Value> {
        self.asking(client, system, self.turns.len(), &suggestion_prompt(client.options.must_call()))
    }

    /// System, the first `upto` turns, then `ask`.
    fn asking(&self, client: &Client, system: &str, upto: usize, ask: &str) -> Vec<Value> {
        let mut messages = self.render(client, system, upto, None, &|_, _, jpeg| image_part(jpeg));
        messages.push(json!({"role":"user","content":[{"type":"text","text":ask,"cache_control":cache_control(self.ttl)}]}));
        messages
    }

    /// System, the first `upto` turns, then `look` if there is one.
    fn render(&self, client: &Client, system: &str, upto: usize, look: Option<&Look>, image: ImagePart) -> Vec<Value> {
        let me = (client.endpoint.as_str(), client.model.as_str());
        let keep = !client.options.drop_reasoning;
        let first = self.earlier.after(&self.head);
        let mut head = Some(first.as_str());
        let mut out = vec![system_message(system, self.ttl)];
        for (i, t) in self.turns[..upto].iter().enumerate() {
            // The last request ended here. After many calls the lookback from
            // this one's end may not reach that far.
            let marker = (i + 1 == upto && !t.call.more.is_empty()).then_some(self.ttl);
            out.push(look_message(head.take(), &[], &t.look, marker, image));
            let Call { reply, by, .. } = &t.call;
            let mut reply = reply.clone();
            if !keep || (by.0.as_str(), by.1.as_str()) != me {
                strip_reasoning(&mut reply);
            }
            out.push(reply);
            if t.call.is_words() {
                continue;
            }
            for (id, result) in t.call.results() {
                let result = if result.is_empty() { NO_RESULT.into() } else { result.iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join("\n") };
                out.push(json!({"role":"tool","tool_call_id":id,"content":result}));
            }
        }
        if let Some(look) = look {
            out.push(look_message(head, &self.next, look, Some(self.ttl), image));
        }
        out
    }

    /// The model answered `look` with `call`: from now on both are part of
    /// the conversation, and what follows is the call's result, or of its
    /// first until `next_call`. The call's
    /// token count, where the provider gave one, measures the conversation.
    pub fn push(&mut self, client: &Client, mut look: Look, call: &ToolCall) {
        let mut reply = call.message.clone();
        let words = call.is_words();
        if !words && reply["tool_calls"].as_array().is_none_or(|c| c.len() != call.calls().count()) {
            reply["tool_calls"] = call.calls().map(|(name, args)| json!({"type":"function","function":{"name":name,"arguments":args.to_string()}})).collect();
        }
        // Each result answers one call: a provider that numbers every call
        // the same (or not at all) gets ids of its own. Nine letters and
        // digits, which every provider takes.
        let mut ids: Vec<String> = vec![];
        for c in reply.get_mut("tool_calls").and_then(Value::as_array_mut).into_iter().flatten() {
            self.calls += 1;
            let known = |id: &str| ids.iter().any(|i| i == id) || self.turns.iter().any(|t| t.call.results().any(|(i, _)| i == id));
            let id = match c["id"].as_str() {
                Some(id) if !id.is_empty() && !known(id) => id.to_string(),
                _ => format!("call{:05}", self.calls % 100_000),
            };
            c["id"] = id.clone().into();
            ids.push(id);
        }
        // Words count too: `apply` counts the same.
        self.calls += usize::from(words);
        let mut ids = ids.into_iter();
        let id = ids.next().unwrap_or_default();
        let more = ids.map(|id| Also { id, result: vec![] }).collect();
        // Rendered the same as it was sent, the lines for this look first.
        if !self.next.is_empty() {
            let next = std::mem::take(&mut self.next).join("\n");
            look.preface = if look.preface.is_empty() { next } else { format!("{next}\n\n{}", look.preface) };
        }
        // As sent: reasoning that won't go back isn't counted.
        let mut sent = reply.clone();
        if client.options.drop_reasoning {
            strip_reasoning(&mut sent);
        }
        let reply_chars = sent.to_string().len();
        let said = |(name, args): (&str, &Value)| {
            let args = args.as_object().into_iter().flatten().filter(|(key, _)| *key != "steps").map(|(key, value)| format!(" {key}={value}"));
            name.to_string() + &args.collect::<String>()
        };
        let line = if words { format!("replied: {}", call.text) } else { call.calls().map(said).collect::<Vec<_>>().join(", then ") };
        let size = |j: &[u8]| jpeg_size(j).map_or(SHOT_TOKENS, |(w, h)| Vision::of(client).tokens(w, h));
        let shot = look.jpeg.as_deref().map_or(0, size);
        let pasted = look.images.iter().map(|i| size(&i.jpeg)).sum();
        let by = (client.endpoint.clone(), client.model.clone());
        let made = Call { reply, reply_chars, by, id, line: one_line(&line, LINE_CHARS), result: vec![], done: false, more, begun: 0 };
        self.turns.push(Turn { look, shot, pasted, call: made });
        self.changed(|t| Change::Turn(Box::new(SavedTurn::of(t.turns.last().expect("just added")))));
        if call.prompt_tokens > 0 {
            self.counted = Some((call.prompt_tokens, self.estimate().saturating_sub(tokens(reply_chars))));
        }
    }

    /// Something that came of the last call. Before any call, or after a
    /// reply in words, something the next look says.
    pub fn note(&mut self, line: impl Into<String>) {
        self.result(line.into(), false);
    }

    /// An answer or decision from the user. Keep it ahead of other results
    /// when space runs short.
    pub fn note_user(&mut self, line: impl Into<String>) {
        self.result(line.into(), true);
    }

    fn result(&mut self, text: String, user: bool) {
        match self.turns.last_mut().filter(|t| !t.call.is_words()) {
            Some(t) => {
                let line = Line { text, user, turns: 1 };
                t.call.open().push(line.clone());
                self.changed(|_| Change::Result(line));
            }
            None => self.note_next(text),
        }
    }

    /// Something the next look says, ahead of what it shows.
    pub fn note_next(&mut self, line: impl Into<String>) {
        self.next.push(line.into());
        self.changed(|t| Change::Next { text: t.next.last().expect("just added").clone() });
    }

    /// The next call of the last reply has its turn: what follows is its
    /// result. False: there is none.
    pub fn next_call(&mut self) -> bool {
        let next = self.turns.last_mut().is_some_and(|t| !t.call.done && t.call.next());
        if next {
            self.changed(|_| Change::Call);
        }
        next
    }

    /// The last reply's calls are over: what they did is in their results.
    /// One that didn't get its turn never ran, and says so.
    pub fn finish(&mut self) {
        while self.next_call() {
            self.note(NOT_RUN);
        }
        if let Some(t) = self.turns.last_mut().filter(|t| !t.call.done) {
            t.call.done = true;
            self.changed(|_| Change::Done);
        }
    }

    /// The tool of the last call, if it never finished: Cube stopped during it.
    pub fn unfinished(&self) -> Option<&str> {
        let t = self.turns.last().filter(|t| !t.call.done)?;
        t.call.reply["tool_calls"][t.call.begun]["function"]["name"].as_str()
    }

    /// No turns, no summary: nothing the model did is in it.
    pub fn is_empty(&self) -> bool {
        self.turns.is_empty() && self.earlier.is_empty()
    }

    /// Queue what changes from now on for `take_changes`: every method that
    /// adds to the conversation does so itself, so none can be missed.
    /// `compact`, `rewind_to`, `clear` and `head` replace what is there: after those,
    /// save a `checkpoint`.
    pub fn keep_changes(&mut self) {
        self.changes.get_or_insert_default();
    }

    fn changed(&mut self, change: impl FnOnce(&Self) -> Change) {
        if self.changes.is_some() {
            let v = serde_json::to_value(change(self)).expect("plain data");
            self.changes.get_or_insert_default().push(v);
        }
    }

    /// What changed since the last time, oldest first, each for `apply`.
    pub fn take_changes(&mut self) -> Vec<Value> {
        self.changes.as_mut().map(std::mem::take).unwrap_or_default()
    }

    /// The whole conversation as saved, without its screenshots and listings,
    /// the system prompt and tools, or the provider's token count. The changes
    /// queued so far are in it.
    pub fn checkpoint(&mut self) -> Value {
        self.take_changes();
        let saved = Checkpoint {
            head: self.head.clone(),
            earlier: self.earlier.clone(),
            turns: self.turns.iter().map(SavedTurn::of).collect(),
            next: self.next.clone(),
            calls: self.calls,
        };
        serde_json::to_value(saved).expect("plain data")
    }

    /// The conversation of a `checkpoint`. Size it (`fit`) before its next request.
    pub fn restore(saved: &Value, ttl: Ttl) -> Result<Self, String> {
        let c = Checkpoint::deserialize(saved).map_err(|e| e.to_string())?;
        let turns = c.turns.into_iter().map(SavedTurn::turn).collect();
        Ok(Self { earlier: c.earlier, turns, next: c.next, calls: c.calls, ..Self::new(c.head, ttl) })
    }

    /// Give a conversation from disk its pasted images again. One that is gone
    /// leaves the look.
    pub fn load_images(&mut self, load: impl Fn(u32) -> Option<Arc<[u8]>>) {
        for t in &mut self.turns {
            t.look.images.retain_mut(|i| load(i.number).map(|jpeg| i.jpeg = jpeg).is_some());
            t.pasted = SHOT_TOKENS * t.look.images.len() as u64;
        }
    }

    /// Make a saved change again. Err: it isn't one, and nothing changed.
    pub fn apply(&mut self, change: &Value) -> Result<(), String> {
        match Change::deserialize(change).map_err(|e| e.to_string())? {
            Change::Turn(t) => {
                self.calls += 1 + t.call.more.len();
                self.next.clear();
                self.turns.push(t.turn());
            }
            Change::Result(line) => self.turns.last_mut().ok_or("a result without a call")?.call.open().push(line),
            Change::Call => return self.turns.last_mut().is_some_and(|t| t.call.next()).then_some(()).ok_or("a call that isn't there".into()),
            Change::Next { text } => self.next.push(text),
            Change::Done => self.turns.last_mut().ok_or("an end without a call")?.call.done = true,
        }
        Ok(())
    }

    /// Keep the next request under the limit, in batches so the cache breaks
    /// rarely. Earlier looks lose their screenshots first. Then, past the
    /// limit, the oldest turns are retired down to half of it: `write` (the
    /// model, asked over this same conversation) sums them up in a paragraph
    /// that joins the summary at the start, or once that summary has grown
    /// to a fifth of the limit, rewrites it whole with them. A failed or
    /// rambling summary leaves a line for each turn instead; a stopped one
    /// retires nothing (screenshots still go). Call it between turns: the
    /// summary takes a model call.
    pub fn compact(&mut self, client: &Client, system: &str, write: &mut Write) -> Compaction {
        self.shed_screenshots();
        let next = self.turns.last().map_or(0, Turn::look_tokens);
        let size = self.tokens() + next;
        if size <= self.limit {
            return Compaction::default();
        }
        let (mut cut, mut retiring) = (0, 0);
        while cut + 1 < self.turns.len() && size.saturating_sub(retiring) > self.limit / 2 {
            retiring += self.turns[cut].tokens();
            cut += 1;
        }
        if cut == 0 {
            return Compaction::default();
        }
        let note = match self.summarize(client, system, cut, None, write) {
            Ok((text, whole)) => return self.retire(cut, &text, whole),
            Err(NoSummary::Stopped(_)) => return Compaction::default(),
            Err(NoSummary::Failed(e)) => format!("Kept brief notes on earlier activity. {e}"),
        };
        for t in &self.turns[..cut] {
            self.earlier.push(t.summary(), self.summary_cap());
        }
        Compaction { looks: self.turns.drain(..cut).map(|t| t.look).collect(), note: Some(note) }
    }

    /// Retire every turn but the newest, whatever the size: the user asked.
    /// `focus` is what they want kept in particular. The newest stays, as
    /// what comes of its call is still added to it. An Err says why nothing
    /// changed: no brief notes stand in for a summary here. As with
    /// `compact`, call it between turns.
    pub fn compact_now(&mut self, client: &Client, system: &str, focus: Option<&str>, write: &mut Write) -> Result<Compaction, String> {
        let cut = self.turns.len().saturating_sub(1);
        if cut == 0 {
            return Err("there is nothing to compact yet".into());
        }
        match self.summarize(client, system, cut, focus, write) {
            Ok((text, whole)) => Ok(self.retire(cut, &text, whole)),
            Err(NoSummary::Stopped(e) | NoSummary::Failed(e)) => Err(e),
        }
    }

    /// The model's summary of the first `cut` turns, and whether it stands
    /// for the summary before them too. Changes nothing.
    fn summarize(&self, client: &Client, system: &str, cut: usize, focus: Option<&str>, write: &mut Write) -> Result<(String, bool), NoSummary> {
        let retiring: u64 = self.turns[..cut].iter().map(Turn::tokens).sum();
        let previous = tokens(self.earlier.size());
        let whole = previous > 0 && previous >= self.limit / 5;
        let mut failed = String::new();
        for whole in if whole { &[true, false][..] } else { &[false][..] } {
            let words = if *whole { (self.limit / 16).min(1_500) } else { (retiring / 20).clamp(60, 400) };
            let ask = summary_prompt(*whole, words, focus, client.options.must_call());
            let messages = self.asking(client, system, cut, &ask);
            let replaces = retiring + if *whole { previous } else { 0 };
            match write(&messages) {
                Ok(text) if tokens(text.len()) >= replaces => failed = "The summary was too long.".into(),
                Ok(text) => return Ok((text, *whole)),
                // Nor is anything lost for want of credits: it is due again
                // once the provider answers. A server that only fails at
                // summaries would leave it due for ever, so that counts.
                Err(e) if client.is_stopped() || client.turned_away() => return Err(NoSummary::Stopped(e)),
                Err(e) => failed = e,
            }
        }
        Err(NoSummary::Failed(failed))
    }

    /// Put `text` in place of the first `cut` turns, and with `whole` of the
    /// summary before them.
    fn retire(&mut self, cut: usize, text: &str, whole: bool) -> Compaction {
        let turns = cut + if whole { self.earlier.lines.drain(..).map(|l| l.turns).sum::<usize>() } else { 0 };
        self.earlier.push(Line { text: text.trim().to_string(), user: false, turns }, self.summary_cap());
        Compaction { looks: self.turns.drain(..cut).map(|t| t.look).collect(), note: Some("Summarized earlier activity".into()) }
    }

    /// How long the summary may get, in characters.
    fn summary_cap(&self) -> usize {
        usize::try_from(self.limit / 4 * CHARS_PER_TOKEN).unwrap_or(usize::MAX)
    }

    /// Past `SHOTS_MAX` earlier screenshots, all but the newest `SHOTS_MIN` go.
    fn shed_screenshots(&mut self) {
        let shots = self.turns.iter().filter(|t| t.look.jpeg.is_some()).count();
        if shots <= SHOTS_MAX {
            return;
        }
        for t in self.turns.iter_mut().filter(|t| t.look.jpeg.is_some()).take(shots - SHOTS_MIN) {
            t.look.jpeg = None;
            t.look.detail = GONE.into();
            t.look.caption.clear();
        }
    }

    /// Cube's estimate of the conversation, without system and tools.
    fn estimate(&self) -> u64 {
        tokens(self.head.len() + self.earlier.size() + self.next.iter().map(String::len).sum::<usize>()) + self.turns.iter().map(Turn::tokens).sum::<u64>()
    }

    /// The next request's tokens before its look: the provider's count of
    /// the last one, plus what changed since.
    pub fn tokens(&self) -> u64 {
        let now = self.estimate();
        match self.counted {
            Some((counted, then)) => (counted + now).saturating_sub(then),
            None => FIXED + now,
        }
    }

    /// How many tokens the conversation and a reply may take, as last `fit`.
    pub fn context(&self) -> u64 {
        self.context
    }

    /// The looks still in the conversation, oldest first.
    pub fn looks(&self) -> impl Iterator<Item = &Look> {
        self.turns.iter().map(|t| &t.look)
    }

    /// Go back to before the look with this id: it goes, and all that came
    /// after it. The summary before the turns stays. False, with nothing
    /// changed, if no turn has it: it was summarized, say.
    pub fn rewind_to(&mut self, look: u128) -> bool {
        let Some(at) = self.turns.iter().position(|t| t.look.id == look) else { return false };
        self.turns.truncate(at);
        self.next.clear();
        // Of a longer conversation. `calls` goes on: ids made from it stay unique.
        self.counted = None;
        true
    }

    /// Start over, keeping the head.
    pub fn clear(&mut self) {
        self.earlier = Earlier::default();
        self.turns.clear();
        self.next.clear();
        self.counted = None;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicBool;

    use super::*;

    fn client(model: &str) -> Client {
        Client::new("http://localhost:5000/v1", "", model)
    }

    fn call(name: &str, id: &str, reasoning: &str) -> ToolCall {
        let message = json!({"role":"assistant","content":"","reasoning_content":reasoning,
            "tool_calls":[{"id":id,"type":"function","function":{"name":name,"arguments":"{}"}}]});
        ToolCall { name: name.into(), args: json!({}), message, reasoning: reasoning.into(), ..Default::default() }
    }

    fn look(n: usize) -> Look {
        Look { text: format!("Now 12:00:0{n}."), detail: "t1 OK".into(), caption: format!("Above: screenshot {n}."), jpeg: Some(vec![255, 216]), ..Default::default() }
    }

    /// Turns with long results, one for each number.
    fn fill(t: &mut Transcript, c: &Client, turns: std::ops::RangeInclusive<usize>) {
        for n in turns {
            t.push(c, look(n), &call("computer", &format!("c{n}"), ""));
            t.note("x".repeat(3_000));
        }
    }

    /// A summary that can't be had: each turn keeps a line.
    fn no_summary(_: &[Value]) -> Result<String, String> {
        Err("off".into())
    }

    /// The start of a JPEG `w` × `h`: SOI, an APP0, then the frame header.
    fn jpeg(w: u16, h: u16) -> Vec<u8> {
        let mut j = vec![0xFF, 0xD8, 0xFF, 0xE0, 0, 16];
        j.extend(b"JFIF\0\x01\x01\0\0\x01\0\x01\0\0");
        j.extend([0xFF, 0xC0, 0, 17, 8]);
        j.extend(h.to_be_bytes());
        j.extend(w.to_be_bytes());
        j.extend([3, 1, 0x22, 0, 2, 0x11, 1, 3, 0x11, 1]);
        j
    }

    #[test]
    fn pasted_images_stay_with_their_look() {
        let c = client("m");
        let mut t = Transcript::new("", Ttl::Short);
        let pasted = Look { text: "Like [Image 3].".into(), images: vec![Image { number: 3, jpeg: Arc::from([255, 216, 3]) }], ..Default::default() };
        let first = t.messages(&c, "sys", &pasted);
        assert_eq!(first[1]["content"], json!([
            {"type":"text","text":"Image 3:"},
            image_part(&[255, 216, 3]),
            {"type":"text","text":"Like [Image 3].","cache_control":cache_control(Ttl::Short)}
        ]));
        assert!(!t.record(&c, &pasted).iter().any(|m| m.to_string().contains("base64")));
        t.push(&c, pasted, &call("idle", "x", ""));
        for n in 0..8 {
            t.push(&c, look(n), &call("idle", "", ""));
            t.compact(&c, "sys", &mut no_summary);
        }
        let shown = |t: &Transcript| t.messages(&c, "sys", &look(9))[1].to_string().contains(&image_part(&[255, 216, 3]).to_string());
        assert!(shown(&t), "screenshots go, a pasted image stays");
        // Saved by its number.
        let saved = t.checkpoint();
        assert!(!saved.to_string().contains("base64"));
        let mut back = Transcript::restore(&saved, Ttl::Short).unwrap();
        assert!(!shown(&back));
        back.load_images(|n| (n == 3).then(|| Arc::from([255, 216, 3])));
        assert!(shown(&back));
        back.load_images(|_| None);
        assert!(back.looks().all(|l| l.images.is_empty()));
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
        t.fit(&client("m"), Some(4096));
        let mut computer = call("computer", "x", "private reasoning");
        computer.args = json!({"note":"save draft","steps":[{"action":"click","target":"t3"}],"wake":{"minutes":5}});
        t.push(&c, look(1), &computer);
        t.note("1. click t3 → changed");
        t.note("2. wait → unchanged");
        t.push(&c, look(2), &call("idle", "y", ""));
        let done = t.compact(&c, "sys", &mut no_summary);
        assert_eq!(done.looks.len(), 1);
        assert_eq!(done.note.as_deref(), Some("Kept brief notes on earlier activity. off"));
        let next = Look { text: "Now".into(), ..Default::default() };
        let mut first = t.messages(&c, "sys", &next);
        let text = first[1]["content"][0]["text"].as_str().unwrap();
        assert_eq!(text, format!("Goal: g\n\n{EARLIER}\nNow 12:00:01.; computer note=\"save draft\" wake={{\"minutes\":5}}; 1. click t3 → changed; 2. wait → unchanged\n\nNow 12:00:02.\n\nt1 OK"));
        assert_eq!(t.record(&c, &next)[0]["content"][0]["text"], text);
        t.push(&c, next, &call("tell", "z", ""));
        t.fit(&c, None);
        assert!(t.compact(&c, "sys", &mut no_summary).looks.is_empty());
        let second = t.messages(&c, "sys", &look(3));
        first.last_mut().unwrap()["content"][0].as_object_mut().unwrap().remove("cache_control");
        assert_eq!(serde_json::to_vec(&second[..first.len()]).unwrap(), serde_json::to_vec(&first).unwrap());
        t.clear();
        assert_eq!(t.messages(&c, "sys", &look(4))[1]["content"][0]["text"], "Goal: g\n\nNow 12:00:04.\n\nt1 OK");
    }

    #[test]
    fn both_summary_modes_preserve_numbered_evidence() {
        for whole in [false, true] {
            let ask = summary_prompt(whole, 250, None, false);
            assert!(ask.contains("look number") && ask.contains("what it showed"));
            assert!(ask.contains("No tool calls") && ask.contains("250 words"));
            assert_eq!(ask.contains("replacement summary"), whole);
            assert_eq!(ask.contains("next summary paragraph"), !whole);
            // What the user wants kept comes on top.
            let focused = summary_prompt(whole, 250, Some("the file names"), false);
            assert!(focused.starts_with(&ask) && focused.ends_with("the file names"));
            // Where a call is required, it goes in one.
            let call = summary_prompt(whole, 250, None, true);
            assert!(call.contains(Piece::Summary.mark()) && !call.contains("No tool calls"));
        }
    }

    /// Not only the first summary: each one repeats the look before it, byte
    /// for byte and cache marks aside, up to what it is asked.
    #[test]
    fn every_summary_repeats_what_was_sent() {
        fn plain(m: &Value) -> Value {
            match m {
                Value::Object(o) => o.iter().filter(|(k, _)| *k != "cache_control").map(|(k, v)| (k.clone(), plain(v))).collect::<serde_json::Map<_, _>>().into(),
                Value::Array(a) => a.iter().map(plain).collect(),
                _ => m.clone(),
            }
        }
        let c = client("m");
        let mut t = Transcript::new("Goal: g", Ttl::Hour);
        t.fit(&c, Some(8_000));
        let (mut sent, mut summaries) = (vec![], 0);
        for n in 1..=40 {
            t.compact(&c, "sys", &mut |m| {
                summaries += 1;
                let (ask, repeated) = m.split_last().unwrap();
                assert!(ask["content"][0]["text"].as_str().unwrap().starts_with("Cube is shortening") && repeated.len() > 3);
                assert_eq!(plain(&repeated.into()).to_string(), plain(&sent[..repeated.len()].into()).to_string(), "summary {summaries}");
                Ok("It went on. ".repeat(20))
            });
            let look = Look { text: format!("Now {n}."), ..Default::default() };
            sent = t.messages(&c, "sys", &look);
            t.push(&c, look, &call("shell", &format!("c{n}"), "hm"));
            t.note("x".repeat(2_000));
        }
        assert!(summaries > 4, "{summaries}");
    }

    #[test]
    fn the_model_summarizes_over_the_same_prefix() {
        let c = client("m");
        let mut t = Transcript::new("Goal: g", Ttl::Short);
        t.fit(&client("m"), Some(4096));
        fill(&mut t, &c, 1..=3);
        let sent = t.messages(&c, "sys", &look(4));
        let mut asked = vec![];
        let done = t.compact(&c, "sys", &mut |m| {
            asked = m.to_vec();
            Ok("Opened the draft in Notes and typed the title.".into())
        });
        // The newest turn stays; the request is the conversation up to the
        // retired turns' last result, then the ask.
        assert_eq!(done.looks.len(), 2);
        assert_eq!(done.note.as_deref(), Some("Summarized earlier activity"));
        assert_eq!(asked.len(), 1 + 2 * 3 + 1);
        assert_eq!(serde_json::to_vec(&asked[..7]).unwrap(), serde_json::to_vec(&sent[..7]).unwrap());
        let text = t.messages(&c, "sys", &look(4))[1]["content"][0]["text"].as_str().unwrap().to_string();
        assert!(text.starts_with(&format!("Goal: g\n\n{EARLIER}\nOpened the draft in Notes and typed the title.\n\nLook")) || text.contains("Now 12:00:03."), "{text}");
        assert_eq!(t.earlier.lines[0].turns, 2);
        // Once the summary is a fifth of the limit, it is rewritten whole
        // with the next turns, and stands for all of them.
        t.earlier.lines[0].text = "y ".repeat(1_000);
        fill(&mut t, &c, 4..=5);
        let mut asks = 0;
        let done = t.compact(&c, "sys", &mut |_| {
            asks += 1;
            Ok("All of it, short.".into())
        });
        assert_eq!(asks, 1);
        assert_eq!(done.note.as_deref(), Some("Summarized earlier activity"));
        assert_eq!((t.earlier.lines.len(), t.earlier.lines[0].text.as_str(), t.earlier.lines[0].turns), (1, "All of it, short.", 2 + done.looks.len()));
    }

    #[test]
    fn a_failed_rewrite_adds_a_paragraph_and_a_rambling_one_keeps_lines() {
        let c = client("m");
        let mut t = Transcript::new("", Ttl::Short);
        t.fit(&client("m"), Some(4096));
        t.earlier.push(Line { text: "y ".repeat(1_000), user: false, turns: 3 }, usize::MAX);
        fill(&mut t, &c, 1..=3);
        let mut tries = 0;
        t.compact(&c, "", &mut |_| {
            tries += 1;
            if tries == 1 { Err("HTTP 500".into()) } else { Ok("Then the title.".into()) }
        });
        assert_eq!(tries, 2);
        assert_eq!(t.earlier.lines.iter().map(|l| l.turns).collect::<Vec<_>>(), [3, 2]);
        fill(&mut t, &c, 4..=5);
        let done = t.compact(&c, "", &mut |_| Ok("z ".repeat(20_000)));
        let note = done.note.unwrap();
        assert!(note.contains("The summary was too long."), "{note}");
        assert!(t.earlier.lines.last().unwrap().text.starts_with("Now 12:00:04."));
    }

    #[test]
    fn a_summary_over_the_cap_stays_and_a_low_count_retires_all_but_the_newest() {
        let mut e = Earlier::default();
        e.push(Line { text: "a".into(), user: true, turns: 2 }, 100);
        e.push(Line { text: "b".repeat(500), user: false, turns: 3 }, 100);
        assert_eq!((e.lines.len(), e.omitted, e.lines[0].turns), (1, 2, 3));
        let c = client("m");
        let mut t = Transcript::new("", Ttl::Short);
        t.fit(&client("m"), Some(4096));
        for n in 1..=3 {
            let mut counted = call("idle", "", "");
            counted.prompt_tokens = 3_100;
            t.push(&c, Look { text: "x".repeat(9_000), ..look(n) }, &counted);
        }
        assert_eq!(t.compact(&c, "", &mut no_summary).looks.len(), 2);
    }

    /// Asked for, it works under the limit, and what isn't a better
    /// conversation than before leaves the one there is.
    #[test]
    fn compacting_on_request_summarizes_all_but_the_newest_or_changes_nothing() {
        let c = client("m");
        let mut t = Transcript::new("Goal: g", Ttl::Short);
        let mut unasked = |_: &[Value]| -> Result<String, String> { panic!("no request") };
        assert!(t.compact_now(&c, "sys", None, &mut unasked).is_err());
        // More screenshots than are kept: a failure doesn't drop them either.
        for n in 1..=6 {
            t.push(&c, look(n), &call("computer", &format!("c{n}"), ""));
            t.note("x".repeat(300));
            if n == 1 {
                assert!(t.compact_now(&c, "sys", None, &mut unasked).is_err(), "only the newest");
            }
        }
        assert!(t.tokens() < t.limit);
        let (before, sent) = (t.checkpoint(), t.messages(&c, "sys", &look(7)));
        let long = |_: &[Value]| Ok("z ".repeat(20_000));
        assert_eq!(t.compact_now(&c, "sys", None, &mut { long }).unwrap_err(), "The summary was too long.");
        assert_eq!(t.compact_now(&c, "sys", None, &mut no_summary).unwrap_err(), "off");
        let stopped = client("m").with_abort(Arc::new(AtomicBool::new(true)));
        assert_eq!(t.compact_now(&stopped, "sys", None, &mut |_| Err(crate::ABORTED.into())).unwrap_err(), crate::ABORTED);
        assert_eq!((t.checkpoint(), t.messages(&c, "sys", &look(7))), (before, sent.clone()));
        let mut asked = vec![];
        let done = t.compact_now(&c, "sys", Some("the file names"), &mut |m| {
            asked = m.to_vec();
            Ok("Typed the title in notes.txt.".into())
        });
        assert_eq!(done.unwrap().looks.len(), 5);
        // The request goes on from the cached one, up to the turns that go.
        assert_eq!(asked[..1 + 5 * 3], sent[..1 + 5 * 3]);
        assert!(asked.last().unwrap().to_string().contains("in particular: the file names"));
        assert_eq!((t.turns.len(), t.earlier.lines[0].turns, t.earlier.lines[0].text.as_str()), (1, 5, "Typed the title in notes.txt."));
        t.note("and this came of it");
        assert!(t.messages(&c, "sys", &look(7))[3].to_string().contains("and this came of it"));
    }

    #[test]
    fn a_stopped_summary_changes_nothing() {
        let c = client("m").with_abort(Arc::new(AtomicBool::new(true)));
        let mut t = Transcript::new("", Ttl::Short);
        t.fit(&client("m"), Some(4096));
        for n in 1..=3 {
            t.push(&c, look(n), &call("computer", "", ""));
        }
        let done = t.compact(&c, "", &mut |_| Err(crate::ABORTED.into()));
        assert!(done.looks.is_empty() && done.note.is_none());
        assert_eq!((t.turns.len(), t.earlier.size()), (3, 0));
    }

    #[test]
    fn a_look_keeps_its_number_and_zoom_in_the_summary_of_a_long_view() {
        let look = Look { number: Some(7), zoomed: true, text: "In front: Notes".into(), ..Default::default() };
        let m = look_message(None, &[], &look, None, &|_, _, _| json!({}));
        assert_eq!(m["content"][0]["text"], "Look 7. In front: Notes");
        for (number, tag) in [(Some(7), "[look 7, zoomed] computer"), (None, "[zoomed] computer")] {
            let mut t = Transcript::new("", Ttl::Short);
            t.push(&client("m"), Look { number, zoomed: true, text: "long window title ".repeat(20), ..Default::default() }, &call("computer", "", ""));
            assert!(t.turns[0].summary().text.starts_with(tag));
        }
    }

    #[test]
    fn summary_is_one_line_cut_on_a_character_boundary() {
        let c = client("m");
        let mut t = Transcript::new("", Ttl::Short);
        let mut tell = call("tell", "", "");
        tell.args = json!({"message":"Draft ready"});
        t.push(&c, look(1), &tell);
        t.note(format!("Shown.\n{}", "🌏".repeat(500)));
        t.fit(&client("m"), Some(4096));
        t.push(&c, look(2), &call("idle", "", ""));
        t.compact(&c, "", &mut no_summary);
        let line = &t.earlier.lines[0].text;
        assert!(line.contains("tell message=\"Draft ready\"; Shown. 🌏"));
        assert!(line.ends_with('…') && line.chars().count() == LINE_CHARS);
    }

    /// Words alone go back as they were, with no call and no result. What
    /// comes after them is said in the next look, from disk too.
    #[test]
    fn a_reply_in_words_has_no_result() {
        let c = client("m");
        let words = ToolCall { text: "It is 42.".into(), message: json!({"role":"assistant","content":"It is 42."}), ..Default::default() };
        let mut t = Transcript::new("", Ttl::Short);
        t.keep_changes();
        t.push(&c, look(1), &words);
        t.note("a note");
        t.finish();
        let sent = t.messages(&c, "s", &look(2));
        assert_eq!((sent.len(), &sent[2]), (4, &json!({"role":"assistant","content":"It is 42."})));
        assert!(sent[3]["role"] == "user" && sent[3].to_string().contains("a note"));
        assert!(t.unfinished().is_none());
        let mut again = Transcript::new("", Ttl::Short);
        t.take_changes().iter().for_each(|change| again.apply(change).unwrap());
        assert_eq!(again.messages(&c, "s", &look(2))[2..], sent[2..]);
        assert!(t.turns[0].summary().text.contains("replied: It is 42."));
        t.push(&c, look(2), &call("idle", "x", ""));
        t.note("ok");
        assert_eq!(t.messages(&c, "s", &look(3))[5], json!({"role":"tool","tool_call_id":"x","content":"ok"}));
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
    fn the_providers_count_holds_and_only_changes_are_estimated() {
        let c = client("claude-haiku-5-5");
        let mut t = Transcript::new("", Ttl::Short);
        assert_eq!(t.tokens(), FIXED, "nothing counted yet");
        let mut first = call("idle", "", "");
        first.prompt_tokens = 5_000;
        t.push(&c, Look { jpeg: Some(jpeg(1440, 777)), ..look(1) }, &first);
        let reply = tokens(t.turns[0].call.reply_chars);
        assert_eq!(t.turns[0].shot, 1_492);
        assert_eq!(t.tokens(), 5_000 + reply);
        t.note("x".repeat(300));
        assert_eq!(t.tokens(), 5_000 + tokens(t.turns[0].call.reply_chars + 300));
        // A provider that doesn't count leaves the last count standing.
        t.push(&c, look(2), &call("idle", "", ""));
        let before = t.tokens();
        assert!(before > 5_000 + reply + 100);
        // A screenshot that goes takes its estimate with it.
        let gone = t.turns[0].shot + tokens(t.turns[0].look.detail.len() + t.turns[0].look.caption.len()) - tokens(GONE.len());
        t.turns[0].look.jpeg = None;
        t.turns[0].look.detail = GONE.into();
        t.turns[0].look.caption.clear();
        assert!(t.tokens().abs_diff(before - gone) <= 2, "{} vs {}", t.tokens(), before - gone);
    }

    #[test]
    fn screenshots_are_counted_as_each_family_reads_images() {
        assert_eq!(jpeg_size(&jpeg(1440, 777)), Some((1440, 777)));
        assert_eq!(jpeg_size(&[0xFF, 0xD8]), None);
        assert_eq!(jpeg_size(b"not a jpeg"), None);
        let cases = [
            (Vision::Claude, 1440, 777, 1_492),
            (Vision::Claude, 2880, 1800, 1_600),
            (Vision::Gpt, 1440, 777, 85 + 170 * 6),
            (Vision::Gpt, 512, 512, 85 + 170),
            (Vision::Gemini, 1440, 777, 258 * 4),
            (Vision::Gemini, 300, 200, 258),
            (Vision::Patches, 1440, 777, 52 * 28),
        ];
        for (vision, w, h, want) in cases {
            assert_eq!(vision.tokens(w, h), want, "{vision:?} {w}×{h}");
        }
        let of = |endpoint: &str, model: &str| Vision::of(&Client::new(endpoint, "", model));
        assert_eq!(of("https://openrouter.ai/api/v1", "anthropic/claude-haiku-5-5"), Vision::Claude);
        assert_eq!(of("https://api.anthropic.com", "claude-opus-5-5"), Vision::Claude);
        assert_eq!(of("https://openrouter.ai/api/v1", "openai/gpt-5.2"), Vision::Gpt);
        assert_eq!(of("https://openrouter.ai/api/v1", "openai/o4-mini"), Vision::Gpt);
        assert_eq!(of("https://api.openai.com/v1", "some-model"), Vision::Gpt);
        assert_eq!(of("https://openrouter.ai/api/v1", "google/gemini-3-flash"), Vision::Gemini);
        assert_eq!(of("https://generativelanguage.googleapis.com/v1beta/openai", "x"), Vision::Gemini);
        assert_eq!(of("http://localhost:5000/v1", "qwen3-vl"), Vision::Patches);
        assert_eq!(of("http://localhost:5000/v1", "ollama"), Vision::Patches, "o, then no digit");
    }
    /// `m` without screenshots, listings and captions: what isn't saved.
    fn unseen(m: &[Value]) -> Vec<Value> {
        let mut m = m.to_vec();
        for v in &mut m {
            if v["role"] == "user" {
                let text = v["content"][0]["text"].as_str().unwrap().replace("\n\nt1 OK", &format!("\n\n{GONE}"));
                v["content"] = json!([{"type":"text","text":text}]);
            }
        }
        m
    }
    /// Its checkpoint and changes, read back from text.
    fn reread(checkpoint: &Value, changes: &[Value]) -> Transcript {
        let read = |v: &Value| serde_json::from_str::<Value>(&v.to_string()).unwrap();
        let mut t = Transcript::restore(&read(checkpoint), Ttl::Short).unwrap();
        for c in changes {
            t.apply(&read(c)).unwrap();
        }
        t
    }
    #[test]
    fn a_restored_conversation_asks_the_same() {
        let c = client("m");
        let mut t = Transcript::new("Goal: g", Ttl::Short);
        t.keep_changes();
        let empty = t.checkpoint();
        t.note("before any call");
        t.push(&c, Look { id: 1_766_000_000_000, ..look(1) }, &call("shell", "same", "thinking"));
        t.note("ran");
        t.note_user("The user answered: yes");
        t.finish();
        t.note_next("paused for a while");
        // A repeated id, thinking blocks with signatures, and a turn without a screenshot.
        let mut second = call("tell", "same", "");
        second.message[ANTHROPIC_THINKING] = json!([{"type":"thinking","thinking":"hm","signature":"s=="}]);
        t.push(&c, Look { preface: "FROM THE USER (new):\n[12:00:02] hé".into(), text: "Now 12:00:02.".into(), id: 2, ..Look::default() }, &second);
        t.note_next("for later");
        let changes = t.take_changes();
        assert!(t.take_changes().is_empty(), "each is taken once");
        let now = Look { text: "Now 13:00:00.".into(), ..Look::default() };
        let want = unseen(&t.messages(&c, "sys", &now));
        let from_changes = reread(&empty, &changes);
        assert_eq!(unseen(&from_changes.messages(&c, "sys", &now)), want);
        assert!(want[1]["content"][0]["text"].as_str().unwrap().ends_with(GONE), "{want:?}");
        assert!(!want[4]["content"][0]["text"].as_str().unwrap().contains(GONE), "a chat had no listing");
        assert!(want[5].to_string().contains("s==") && want[2].to_string().contains("thinking"));
        let whole = reread(&t.checkpoint(), &[]);
        assert_eq!(unseen(&whole.messages(&c, "sys", &now)), want);
        // The numbering of calls goes on too: a third repeat gets the same id in each.
        let next = |mut t: Transcript| {
            t.push(&c, look(3), &call("idle", "same", ""));
            t.turns.last().unwrap().call.id.clone()
        };
        assert_eq!(next(from_changes), next(whole));
        // Another model gets none of the reasoning, as before.
        assert!(!reread(&empty, &changes).messages(&client("other"), "sys", &now).iter().any(|m| m.to_string().contains("s==")));
    }
    #[test]
    fn a_restored_summary_and_its_answers_stay() {
        let c = client("m");
        let mut t = Transcript::new("", Ttl::Short);
        t.limit = 300;
        for n in 1..9 {
            t.push(&c, look(n), &call("idle", &format!("id{n}"), &"x".repeat(300)));
            t.note("ok");
            t.note_user(format!("answer {n}"));
        }
        assert!(t.compact(&c, "sys", &mut no_summary).note.is_some());
        let r = reread(&t.checkpoint(), &[]);
        let now = Look { text: "Now.".into(), ..Look::default() };
        assert_eq!(unseen(&r.messages(&c, "sys", &now)), unseen(&t.messages(&c, "sys", &now)));
        assert!(r.earlier.lines.iter().any(|l| l.user) && !r.is_empty());
    }
    #[test]
    fn rewinding_drops_a_look_and_all_after_it() {
        let c = client("m");
        let whole = || {
            let mut t = Transcript::new("Goal: g", Ttl::Short);
            t.earlier.push(Line { text: "Before all that.".into(), user: false, turns: 2 }, usize::MAX);
            for n in 1..=3 {
                let mut counted = call("idle", "", "");
                counted.prompt_tokens = 5_000 * n as u64;
                t.push(&c, Look { id: n as u128 * 10, ..look(n) }, &counted);
            }
            t.note_next("for later");
            t
        };
        for (id, left) in [(10, 0), (20, 1), (30, 2)] {
            let mut t = whole();
            assert!(t.rewind_to(id));
            assert_eq!((t.turns.len(), t.next.len(), t.calls, t.counted), (left, 0, 3, None));
            let text = t.messages(&c, "sys", &look(9))[1]["content"][0]["text"].as_str().unwrap().to_string();
            assert!(text.starts_with(&format!("Goal: g\n\n{EARLIER}\nBefore all that.")), "{text}");
        }
        let mut t = whole();
        let before = t.checkpoint();
        assert!(!t.rewind_to(25) && t.counted.is_some());
        assert_eq!(t.checkpoint(), before);
    }
    #[test]
    fn a_call_cube_stopped_during_is_unfinished() {
        let c = client("m");
        let mut t = Transcript::new("", Ttl::Short);
        assert_eq!(t.unfinished(), None);
        t.push(&c, look(1), &call("shell", "a", ""));
        assert_eq!(reread(&t.checkpoint(), &[]).unfinished(), Some("shell"));
        t.finish();
        assert_eq!(reread(&t.checkpoint(), &[]).unfinished(), None);
        assert!(t.take_changes().is_empty(), "nothing is queued unless asked");
        assert!(t.apply(&json!({"t":"unheard of"})).is_err());
    }
    /// A reply that calls these, in a provider's own ids.
    fn several(calls: &[(&str, &str)]) -> ToolCall {
        let asked = |(name, id): &(&str, &str)| json!({"id":id,"type":"function","function":{"name":name,"arguments":"{\"n\":1}"}});
        let message = json!({"role":"assistant","content":"","reasoning_content":"hm","tool_calls":calls.iter().map(asked).collect::<Vec<_>>()});
        let more = calls[1..].iter().map(|(name, _)| crate::More { name: name.to_string(), args: json!({"n":1}), broken: None }).collect();
        ToolCall { name: calls[0].0.into(), args: json!({"n":1}), message, more, ..ToolCall::default() }
    }

    /// Each call's id and result in a request, in the order sent.
    fn answers(m: &[Value]) -> Vec<(String, String)> {
        let text = |v: &Value| v.as_str().unwrap().to_string();
        m.iter().filter(|m| m["role"] == "tool").map(|m| (text(&m["tool_call_id"]), text(&m["content"]))).collect()
    }

    #[test]
    fn every_call_of_a_reply_has_its_own_result() {
        let c = client("m");
        let mut t = Transcript::new("", Ttl::Short);
        t.keep_changes();
        let empty = t.checkpoint();
        // The same id twice, and none.
        t.push(&c, look(1), &several(&[("shell", "a"), ("edit_file", "a"), ("shell", ""), ("shell", "d")]));
        t.note("one");
        assert!(t.next_call());
        t.note("two");
        t.note_user("and more");
        assert_eq!(t.unfinished(), Some("edit_file"));
        let begun = reread(&empty, &t.take_changes());
        // Cube ended here: the rest say so, however it is read back.
        t.finish();
        for mut other in [begun, reread(&t.checkpoint(), &[])] {
            other.finish();
            assert_eq!(other.messages(&c, "sys", &look(2))[2..], reread(&t.checkpoint(), &[]).messages(&c, "sys", &look(2))[2..]);
        }
        assert!(!t.next_call() && t.unfinished().is_none());
        let m = t.messages(&c, "sys", &look(2));
        let ids: Vec<_> = m[2]["tool_calls"].as_array().unwrap().iter().map(|c| c["id"].as_str().unwrap().to_string()).collect();
        let got = answers(&m);
        assert_eq!(got.iter().map(|a| a.0.clone()).collect::<Vec<_>>(), ids, "in order, each once");
        assert_eq!(got.iter().map(|a| a.1.as_str()).collect::<Vec<_>>(), ["one", "two\nand more", NOT_RUN, NOT_RUN]);
        assert_eq!(ids.iter().collect::<std::collections::HashSet<_>>().len(), 4);
        assert!(m[2].to_string().contains("hm"), "the reasoning is on the one message");
        // Numbering goes on past every call, saved or not.
        let next = |mut t: Transcript| {
            t.push(&c, look(3), &call("idle", "a", ""));
            t.turns.last().unwrap().call.id.clone()
        };
        let saved = reread(&t.checkpoint(), &[]);
        let id = next(t);
        assert!(!ids.contains(&id));
        assert_eq!(id, next(saved));
    }

    /// Messages wants all results in the one user turn after the calls.
    #[test]
    fn several_results_go_back_in_one_turn_on_messages() {
        let c = client("m");
        let mut t = Transcript::new("", Ttl::Short);
        t.push(&c, look(1), &several(&[("shell", "a"), ("shell", "b")]));
        t.note("one");
        t.next_call();
        t.note("two");
        let b = crate::anthropic::body("m", &t.messages(&c, "sys", &look(2)), &json!([]), Default::default(), true).unwrap();
        let turns = b["messages"].as_array().unwrap();
        assert_eq!(turns.iter().map(|t| t["role"].as_str().unwrap()).collect::<Vec<_>>(), ["user", "assistant", "user"]);
        let kinds = |t: &Value| t["content"].as_array().unwrap().iter().map(|b| b["type"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        assert_eq!(kinds(&turns[1]), ["tool_use", "tool_use"]);
        assert_eq!(kinds(&turns[2])[..3], ["tool_result", "tool_result", "text"]);
        assert_eq!((&turns[2]["content"][0]["tool_use_id"], &turns[2]["content"][1]["tool_use_id"]), (&json!("a"), &json!("b")));
        // The last request ended at the first look: it can be read from there.
        let marks = |v: &Value| v.to_string().matches("cache_control").count();
        assert_eq!((marks(&b["system"]), marks(&turns[0]), marks(&turns[1]), marks(&turns[2])), (1, 1, 0, 1));
    }

    #[test]
    fn a_reply_of_several_calls_is_retired_and_rewound_whole() {
        let c = client("m");
        let mut t = Transcript::new("", Ttl::Short);
        fill(&mut t, &c, 1..=1);
        t.push(&c, Look { id: 7, ..look(2) }, &several(&[("shell", "a"), ("edit_file", "b")]));
        t.note("one");
        t.next_call();
        t.note_user("two");
        t.finish();
        let line = t.turns[1].summary();
        assert!(line.user && line.text.contains("shell n=1, then edit_file n=1; one; two"), "{}", line.text);
        let size = t.turns[1].tokens();
        t.turns[1].call.more[0].result.clear();
        assert!(t.turns[1].tokens() < size, "its results count");
        assert!(t.rewind_to(7));
        assert_eq!(answers(&t.messages(&c, "sys", &look(3))).len(), 1);
        fill(&mut t, &c, 2..=4);
        t.push(&c, look(5), &several(&[("shell", "x"), ("shell", "y")]));
        t.finish();
        t.compact_now(&c, "sys", None, &mut |_| Ok("short".into())).unwrap();
        assert_eq!(answers(&t.messages(&c, "sys", &look(6))).iter().map(|a| a.0.as_str()).collect::<Vec<_>>(), ["x", "y"]);
    }

    /// Nothing of the new fields is written for a single call, and a turn
    /// saved before them reads as it did.
    #[test]
    fn a_single_call_is_saved_as_before() {
        let c = client("m");
        let mut t = Transcript::new("", Ttl::Short);
        t.push(&c, look(1), &call("shell", "a", ""));
        t.note("ran");
        t.finish();
        let saved = t.checkpoint();
        let keys: Vec<_> = saved["turns"][0].as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(keys, ["id", "preface", "text", "zoomed", "number", "gone", "reply", "reply_chars", "by", "call_id", "call", "result", "done"]);
        assert_eq!(answers(&reread(&saved, &[]).messages(&c, "sys", &look(2))), [("a".to_string(), "ran".to_string())]);
        let m = t.messages(&c, "sys", &look(2));
        assert!(!m[1].to_string().contains("cache_control"), "one breakpoint less than after several");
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
