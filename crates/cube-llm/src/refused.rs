//! Fields Cube sends by itself that a strict server refuses by name: left out,
//! and the request sent again. Learned from the refusal, since no list of what
//! each provider takes stays right. What you set in Request options is never
//! left out: its refusal is shown. But a reasoning effort it refuses goes down
//! a level at a time until one is taken, and you are told. Ported from Orb's `endpoint_profiles.py`.

use crate::REASONING_FIELDS;
use crate::options::effort;
use crate::route::{Dialect, Protocol};
use serde_json::{Map, Value};
use std::collections::BTreeSet;

/// The fields Cube adds that a request can do without, a nested one before its
/// parent: an error that spells the whole path means that one.
const OWN: [&str; 6] = ["chat_template_kwargs.preserve_thinking", "chat_template_kwargs.clear_thinking", "chat_template_kwargs", "stream_options", "thinking", STREAM];

/// OpenAI streams some models only to organizations it has verified (opensky
/// a8d715c). Without it the reply comes in one piece, and a slow one can't be
/// told from a dead connection, so only an error's `param` counts, not a word
/// near a refusal.
const STREAM: &str = "stream";

/// How a provider says it doesn't take a field. Parts of words, so that a code
/// such as `unsupported_parameter` counts.
const REFUSALS: [&str; 9] =
    ["unsupported", "not support", "not allowed", "not permitted", "extra inputs", "additional properties", "unexpected", "unknown", "unrecognized"];

/// How it says so of a field's value.
const BAD_VALUES: [&str; 5] = ["invalid", "valid values", "must be", "should be", "supported values"];

/// How it says that it knows no such field, whatever its value.
const NO_FIELD: [&str; 7] =
    ["unsupported_parameter", "unsupported parameter", "extra inputs", "additional properties", "unknown field", "unknown parameter", "unrecognized request argument"];

/// The fields that carry the reasoning effort, by route and dialect.
const EFFORT: [&str; 3] = ["reasoning_effort", "reasoning", "output_config"];

/// How far from those words a field can be and still be the one they are
/// about: some errors go on to list every field that is accepted.
const NEAR: usize = 48;

/// What a server refused: the fields on chat/completions, the effort on any.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Refused {
    /// Of `OWN`.
    fields: BTreeSet<&'static str>,
    /// Of `REASONING_FIELDS`, on earlier replies.
    replayed: BTreeSet<&'static str>,
    /// Levels of reasoning effort.
    efforts: BTreeSet<String>,
    /// It takes no effort at all.
    no_effort: bool,
}

impl Refused {
    pub fn add(&mut self, other: Refused) {
        self.fields.extend(other.fields);
        self.replayed.extend(other.replayed);
        self.efforts.extend(other.efforts);
        self.no_effort |= other.no_effort;
    }

    /// The effort to send where you `set` this one. None: leave it out.
    pub fn effort<'a>(&self, protocol: Protocol, set: &'a str) -> Option<&'a str> {
        effort(protocol, set, &self.efforts).filter(|_| !self.no_effort)
    }

    /// Learn from an error that the effort in `fields` is refused, and which it
    /// was. A wrong guess ends too: each level is tried once, and what is
    /// learned counts only once a request is taken (`Client::request`).
    pub fn learn_effort(&mut self, dialect: Dialect, status: u16, text: &str, fields: &Map<String, Value>, yours: &Map<String, Value>) -> Option<String> {
        let level = sent_effort(fields, yours)?;
        if !matches!(status, 400 | 422) {
            return None;
        }
        // It is about another field.
        let params = params(text);
        if !params.is_empty() && !params.iter().any(|p| EFFORT.contains(&top(p)) || p.contains("effort")) {
            return None;
        }
        let mut low = text.to_lowercase();
        // What follows are all the fields it does know.
        if let Some(i) = low.find("unknown field").and_then(|i| Some(i + low[i..].find("expected")?)) {
            low.truncate(i);
        }
        let says = |list: &[&str]| list.iter().any(|s| low.contains(s));
        let about = says(&["effort", "thinking level", "thinking budget"]) || params.iter().any(|p| p.contains("effort"));
        // Some can't stop thinking. Google says no more than this of it.
        let always_thinks = level == "none"
            && (says(&["reasoning", "thinking"]) && says(&["mandatory", "be disabled"]) || dialect == Dialect::Google && says(&["request contains an invalid argument"]));
        if !always_thinks && !(about && (says(&REFUSALS) || says(&BAD_VALUES))) {
            return None;
        }
        let named = !places(&low, &level.to_lowercase(), true).is_empty();
        self.no_effort |= !always_thinks && (says(&NO_FIELD) || !named && low.contains("parameter") && !low.contains("value"));
        self.efforts.insert(level.clone());
        Some(level)
    }

    /// Take the refused fields out, but for those `yours` sets.
    pub fn strip(&self, fields: &mut Map<String, Value>, yours: &Map<String, Value>) {
        for name in self.fields.iter().filter(|n| !yours.contains_key(top(n))) {
            match name.split_once('.') {
                None => {
                    fields.remove(*name);
                    // It is only allowed with the other.
                    if *name == STREAM && !yours.contains_key("stream_options") {
                        fields.remove("stream_options");
                    }
                }
                Some((parent, key)) => {
                    let Some(o) = fields.get_mut(parent).and_then(Value::as_object_mut) else { continue };
                    o.remove(key);
                    if o.is_empty() {
                        fields.remove(parent);
                    }
                }
            }
        }
    }

    /// Whether earlier replies go without some of their reasoning.
    pub fn any_replayed(&self) -> bool {
        !self.replayed.is_empty()
    }

    pub fn strip_replayed(&self, messages: &mut [Value]) {
        for o in messages.iter_mut().filter_map(Value::as_object_mut) {
            o.retain(|k, _| !self.replayed.contains(k.as_str()));
        }
    }

    /// Learn from an error what to leave out of a request that had `fields`
    /// and `messages`. The names, or None if it refuses nothing Cube can leave
    /// out. Each is something the request still had, so this comes to an end.
    pub fn learn(&mut self, status: u16, text: &str, fields: &Map<String, Value>, yours: &Map<String, Value>, messages: &[Value]) -> Option<String> {
        if !matches!(status, 400 | 422) {
            return None;
        }
        let low = text.to_lowercase();
        let said: Vec<(usize, usize)> = REFUSALS.iter().flat_map(|r| low.match_indices(r).map(|(i, r)| (i, i + r.len()))).collect();
        if said.is_empty() {
            return None;
        }
        // Reasoning on earlier replies: the error has to point at the messages.
        if low.contains("messages") {
            let sent = |f: &str| !self.replayed.contains(f) && messages.iter().any(|m| m.get(f).is_some());
            let found: Vec<&str> = REASONING_FIELDS.into_iter().filter(|f| sent(f) && !places(&low, f, true).is_empty()).collect();
            if !found.is_empty() {
                self.replayed.extend(&found);
                return Some(format!("{} on earlier replies", found.join(", ")));
            }
        }
        let own: Vec<&str> = OWN.into_iter().filter(|n| !yours.contains_key(top(n)) && has(fields, n)).collect();
        let params = params(text);
        let gap = |name: &str| {
            let apart = |(a, b): (usize, usize)| said.iter().map(move |&(from, to)| from.saturating_sub(b).max(a.saturating_sub(to))).min();
            places(&low, name, false).into_iter().filter_map(apart).min()
        };
        let name = own.iter().copied().find(|n| params.iter().any(|p| p == n)).or_else(|| {
            let near = own.iter().filter(|n| **n != STREAM).filter_map(|n| gap(n).filter(|g| *g <= NEAR).map(|g| (g, *n)));
            // The first of those as near.
            near.min_by_key(|(g, _)| *g).map(|(_, n)| n)
        })?;
        self.fields.insert(name);
        Some(name.into())
    }
}

/// The reasoning effort in a request's fields, unless your extra fields put it there.
pub fn sent_effort(fields: &Map<String, Value>, yours: &Map<String, Value>) -> Option<String> {
    let of = |name: &&str| fields.get(*name).and_then(|v| v.as_str().or(v["effort"].as_str()));
    EFFORT.iter().filter(|n| !yours.contains_key(**n)).find_map(of).map(String::from)
}

/// Whether your extra fields decide on the effort.
pub fn effort_is_yours(yours: &Map<String, Value>) -> bool {
    EFFORT.iter().any(|n| yours.contains_key(*n))
}

/// The request field a name is in.
fn top(name: &str) -> &str {
    name.split_once('.').map_or(name, |(parent, _)| parent)
}

fn has(fields: &Map<String, Value>, name: &str) -> bool {
    match name.split_once('.') {
        None => fields.contains_key(name),
        Some((parent, key)) => fields.get(parent).is_some_and(|p| p.get(key).is_some()),
    }
}

/// Where `text` has a field's name as a word of its own. After a dot it is
/// part of something else (`messages.1.thinking`), unless `inside` allows
/// that. A nested one is found by its last name, with the path if that is there.
fn places(text: &str, name: &str, inside: bool) -> Vec<(usize, usize)> {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let (parent, key) = name.split_once('.').map_or((None, name), |(p, k)| (Some(p), k));
    let whole = |&(i, _): &(usize, &str)| {
        let before = text[..i].chars().next_back();
        !before.is_some_and(|c| word(c) || (c == '.' && !inside && parent.is_none())) && !text[i + key.len()..].chars().next().is_some_and(word)
    };
    let from = |i: usize| {
        let head = text[..i].trim_end_matches(|c| !word(c));
        parent.filter(|p| head.ends_with(p) && i - head.len() <= 6).map_or(i, |p| head.len() - p.len())
    };
    text.match_indices(key).filter(whole).map(|(i, _)| (from(i), i + key.len())).collect()
}

/// The fields an OpenAI-shaped error names outright (`error.param`).
fn params(text: &str) -> Vec<String> {
    let v: Value = serde_json::from_str(text).unwrap_or_default();
    let errors = v.as_array().cloned().unwrap_or_else(|| vec![v]);
    errors.iter().filter_map(|e| e["error"]["param"].as_str()).map(str::to_lowercase).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn map(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    fn sent() -> Map<String, Value> {
        map(json!({"stream":true,"stream_options":{"include_usage":true},"chat_template_kwargs":{"preserve_thinking":true,"clear_thinking":false},"temperature":0.2}))
    }

    fn learned(status: u16, text: &str) -> Option<String> {
        let messages = [json!({"role":"assistant","content":"","reasoning":"A dialog."})];
        Refused::default().learn(status, text, &sent(), &Map::new(), &messages)
    }

    #[test]
    fn the_field_a_refusal_names_is_found() {
        for (text, name) in [
            (r#"{"error":{"message":"property 'chat_template_kwargs' is unsupported","type":"invalid_request_error"}}"#, "chat_template_kwargs"),
            (r#"{"detail":[{"type":"extra_forbidden","loc":["body","chat_template_kwargs"],"msg":"Extra inputs are not permitted","input":{"preserve_thinking":true,"clear_thinking":false}}]}"#, "chat_template_kwargs"),
            (r#"{"error":{"message":"Invalid request: not supported here","param":"stream_options"}}"#, "stream_options"),
            (r#"{"error":{"message":"Your organization must be verified to stream this model.","param":"stream","code":"unsupported_value"}}"#, "stream"),
            // The accepted ones are listed after it.
            ("unknown field `chat_template_kwargs`, expected one of `model`, `messages`, `temperature`, `top_p`, `max_tokens`, `stream_options`", "chat_template_kwargs"),
            ("Unknown argument chat_template_kwargs.preserve_thinking", "chat_template_kwargs.preserve_thinking"),
            ("'messages.2' : for 'role:assistant' the following must be satisfied[('messages.2' : property 'reasoning' is unsupported)]", "reasoning on earlier replies"),
        ] {
            assert_eq!(learned(400, text).as_deref(), Some(name), "{text}");
        }
    }

    #[test]
    fn other_errors_leave_the_request_as_it_is() {
        for (status, text) in [
            (400, "Unsupported parameter: 'temperature' is not supported with this model."),
            (400, "The model 'x' is unknown"),
            (400, "stream_options must be an object"),
            (500, "chat_template_kwargs is unsupported"),
            (400, "This model does not support tools with stream"),
            // Reasoning, but not on a message.
            (400, "'reasoning' is not supported"),
        ] {
            assert_eq!(learned(status, text), None, "{text}");
        }
        // What you set yourself is yours to change.
        let yours = map(json!({"chat_template_kwargs":{"enable_thinking":false}}));
        let mut fields = sent();
        fields.extend(yours.clone());
        let mut r = Refused::default();
        assert_eq!(r.learn(400, "chat_template_kwargs is unsupported", &fields, &yours, &[]), None);
        r.fields.insert("chat_template_kwargs");
        let before = fields.clone();
        r.strip(&mut fields, &yours);
        assert_eq!(fields, before);
    }

    #[test]
    fn a_refused_effort_is_recognized() {
        let after = |level: &str, dialect, status, text: &str| {
            let mut r = Refused::default();
            let fields = map(json!({"reasoning_effort":level,"temperature":0.2}));
            r.learn_effort(dialect, status, text, &fields, &Map::new()).map(|_| r.effort(Protocol::OpenAi, level).unwrap_or("left out").to_string())
        };
        for (level, text, instead) in [
            ("xhigh", r#"{"error":{"message":"Unsupported value: 'reasoning_effort' does not support 'xhigh' with this model. Supported values are: 'low', 'medium', and 'high'.","param":"reasoning_effort","code":"unsupported_value"}}"#, "high"),
            ("xhigh", r#"{"error":{"message":"Invalid value: 'xhigh'. Supported values are: 'low' and 'high'.","param":"reasoning.effort","code":"invalid_value"}}"#, "high"),
            ("xhigh", "Thinking level XHIGH is not supported for this model.", "high"),
            ("minimal", r#"{"detail":[{"type":"literal_error","loc":["body","reasoning_effort"],"msg":"Input should be 'low', 'medium' or 'high'"}]}"#, "low"),
            ("none", "reasoning_effort none is not supported for this model", "minimal"),
            ("none", "Reasoning is mandatory for this endpoint and cannot be disabled.", "minimal"),
            // No effort at all, so the other levels aren't tried.
            ("high", r#"{"error":{"message":"Unsupported parameter: 'reasoning_effort' is not supported with this model.","param":"reasoning_effort","code":"unsupported_parameter"}}"#, "left out"),
            ("high", "This model does not support the effort parameter.", "left out"),
            ("high", "unknown field `reasoning_effort`, expected one of `model`, `messages`", "left out"),
        ] {
            assert_eq!(after(level, Dialect::Generic, 400, text).as_deref(), Some(instead), "{text}");
        }
        let bare = "Request contains an invalid argument.";
        assert_eq!(after("none", Dialect::Google, 400, bare).as_deref(), Some("minimal"));
        for (level, status, text) in [
            ("none", 400, bare),
            ("high", 400, "unknown field `min_p`, expected one of `model`, `reasoning_effort`"),
            ("high", 400, r#"{"error":{"message":"Unsupported parameter: 'temperature' is not supported with this reasoning effort.","param":"temperature"}}"#),
            ("high", 400, "The model 'x' is unknown"),
            ("high", 500, "reasoning_effort high is not supported"),
        ] {
            assert_eq!(after(level, Dialect::Generic, status, text), None, "{text}");
        }
        // One in your extra fields is yours to change.
        let yours = map(json!({"reasoning_effort":"xhigh"}));
        assert_eq!(Refused::default().learn_effort(Dialect::Generic, 400, "reasoning_effort xhigh is not supported", &yours, &yours), None);
    }

    #[test]
    fn refused_fields_are_left_out_one_by_one() {
        let (mut r, mut fields, none) = (Refused::default(), sent(), Map::new());
        for (text, left) in [
            ("unknown field preserve_thinking", json!({"stream":true,"stream_options":{"include_usage":true},"chat_template_kwargs":{"clear_thinking":false},"temperature":0.2})),
            ("unknown field clear_thinking", json!({"stream":true,"stream_options":{"include_usage":true},"temperature":0.2})),
            ("unknown field stream_options", json!({"stream":true,"temperature":0.2})),
        ] {
            assert!(r.learn(422, text, &fields, &none, &[]).is_some(), "{text}");
            r.strip(&mut fields, &none);
            assert_eq!(Value::Object(fields.clone()), left);
            assert_eq!(r.learn(422, text, &fields, &none, &[]), None, "no longer sent");
        }
        // Token counts come with a stream only.
        let mut fields = sent();
        Refused { fields: [STREAM].into(), ..Default::default() }.strip(&mut fields, &none);
        assert!(!fields.contains_key(STREAM) && !fields.contains_key("stream_options") && fields.contains_key("temperature"));
    }
}
