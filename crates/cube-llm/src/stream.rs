//! A streamed reply, put together as the JSON the same request gets without
//! `stream`, so everything after it reads one shape. Cube streams to tell a
//! slow reply from a dead connection (lab 73), and to show the reasoning as it comes.

use std::io::{BufRead, BufReader, Error, ErrorKind, Read, Result};

use serde_json::{Value, json};

use crate::circles::Circles;
use crate::route::Protocol;
use crate::written::Written;
use crate::{Doomed, cut_off};

/// Read a reply to its end. `begun` is called at every sign that the model
/// is answering: a ping or a comment isn't one, since OpenRouter sends those
/// for a provider that never answers. `thought` gets each piece of reasoning.
/// Once a call is `doomed`, the rest of the reply isn't read.
/// A server that doesn't stream answers in JSON, passed on as it came.
pub(crate) fn read(body: impl Read, protocol: Protocol, begun: impl Fn(), thought: impl Fn(&str), doomed: Option<&Doomed>) -> Result<String> {
    match protocol {
        Protocol::OpenAi => join(body, Chat { message: json!({"role":"assistant"}), ..Default::default() }, begun, thought, doomed),
        Protocol::Anthropic => join(body, Messages::default(), begun, thought, doomed),
        Protocol::SkyCua => {
            let mut whole = String::new();
            BufReader::new(body).read_to_string(&mut whole)?;
            Ok(whole)
        }
    }
}

/// Why a reply ended that went in circles (`Circles`): Cube stopped reading,
/// which closes the connection, so a local server stops writing.
const CIRCLES: &str = "cube_circles";

/// Whether Cube ended this reply because it went in circles. Nothing of it is
/// kept: sent back, it would lead the model there again.
pub(crate) fn went_in_circles(v: &Value) -> bool {
    v["stop_reason"] == CIRCLES
}

/// Set on a reply that ended within a call that was `Doomed`.
const STOPPED: &str = "cube_stopped";

/// Whether Cube ended this reply within its only call, whose arguments go only
/// as far as they were read. Nothing says what it cost.
pub(crate) fn was_stopped(v: &Value) -> bool {
    v[STOPPED] == true
}

/// A reply in the making.
trait Parts {
    fn add(&mut self, event: &Value);
    /// What the model thinks in this event, what it says and what it adds to
    /// a call's arguments.
    fn words(event: &Value) -> [Option<&str>; 3];
    /// Whether the model said it is done. A server that closes early can
    /// look like a normal end.
    fn whole(&self) -> bool;
    /// The first call and its arguments so far, while it is the only one.
    fn only_call(&self) -> Option<(&str, &str)>;
    /// End the reply in its only call, with these arguments.
    fn stop(&mut self, args: &Value);
    fn finish(self) -> Result<Value>;
}

/// Any earlier call, even one whose arguments have yet to arrive, could
/// make a later one work.
fn stops(parts: &impl Parts, written: &mut Written, doomed: &Doomed) -> Option<Value> {
    let (name, args) = parts.only_call()?;
    let (read, begun) = written.read_on(args)?;
    let read: Value = serde_json::from_str(&read).ok()?;
    doomed(name, &read, begun).then_some(read)
}

fn invalid(e: String) -> Error {
    Error::new(ErrorKind::InvalidData, e)
}

fn join<P: Parts>(body: impl Read, mut parts: P, begun: impl Fn(), thought: impl Fn(&str), doomed: Option<&Doomed>) -> Result<String> {
    let mut body = BufReader::new(body);
    let (mut line, mut events, mut done) = (vec![], false, false);
    let (mut circles, mut written) = (Circles::default(), Written::default());
    loop {
        line.clear();
        match body.read_until(b'\n', &mut line) {
            Ok(0) => break,
            Ok(_) => {}
            // Nothing of the reply is missing, only what follows it.
            Err(_) if done || parts.whole() => break,
            Err(e) => return Err(e),
        }
        let text = line.trim_ascii();
        if text.is_empty() {
            continue;
        }
        if !events && ![&b":"[..], b"data:", b"event:", b"id:", b"retry:"].iter().any(|f| text.starts_with(f)) {
            begun();
            body.read_to_end(&mut line)?;
            return Ok(String::from_utf8_lossy(&line).into_owned());
        }
        events = true;
        let Some(data) = text.strip_prefix(b"data:").map(<[u8]>::trim_ascii).filter(|d| !d.is_empty()) else { continue };
        if data == b"[DONE]" {
            done = true;
            continue;
        }
        let event: Value = serde_json::from_slice(data).map_err(|e| invalid(format!("unreadable event in the reply: {e}")))?;
        // As the whole answer: it takes the place of what came before.
        if let Some(e) = crate::errors::in_reply(&event) {
            return Ok(json!({"error":e}).to_string());
        }
        if event["type"] != "ping" {
            begun();
            let [thinks, says, arguments] = P::words(&event);
            if let Some(t) = thinks {
                thought(t);
            }
            if thinks.or(says).is_some_and(|w| circles.add(w)) || arguments.is_some_and(|a| circles.add_arguments(a)) {
                eprintln!("The model's reply went in circles: stopped reading it.");
                // Empty, in the shape of both protocols.
                return Ok(json!({"choices":[{"message":{"role":"assistant"}}],"content":[],"stop_reason":CIRCLES}).to_string());
            }
            parts.add(&event);
            if let Some(args) = doomed.and_then(|d| stops(&parts, &mut written, d)) {
                eprintln!("The call the model is writing can't work: stopped reading it.");
                parts.stop(&args);
                let mut reply = parts.finish()?;
                reply[STOPPED] = true.into();
                return Ok(reply.to_string());
            }
        }
    }
    if !done && !parts.whole() {
        return Err(Error::new(ErrorKind::UnexpectedEof, "the reply ended before it was complete"));
    }
    circles.ended();
    Ok(parts.finish()?.to_string())
}

/// A string with something in it.
fn text(v: &Value) -> Option<&str> {
    v.as_str().filter(|s| !s.is_empty())
}

/// Add a piece to the end of the text under `key`.
fn append(to: &mut Value, key: &str, piece: &Value) {
    let (Some(to), Some(piece)) = (to.as_object_mut(), piece.as_str()) else { return };
    match to.get_mut(key) {
        Some(Value::String(s)) => s.push_str(piece),
        _ => _ = to.insert(key.into(), piece.into()),
    }
}

/// Take over the fields that say something.
fn set(to: &mut Value, fields: &Value) {
    let (Some(to), Some(fields)) = (to.as_object_mut(), fields.as_object()) else { return };
    to.extend(fields.iter().filter(|(_, v)| !v.is_null()).map(|(k, v)| (k.clone(), v.clone())));
}

/// Anthropic Messages: blocks that open, grow and close, by index.
#[derive(Default)]
struct Messages {
    message: Value,
    usage: Value,
    blocks: Vec<Value>,
    /// Each block's tool arguments, which come as pieces of JSON text.
    inputs: Vec<String>,
}

impl Parts for Messages {
    fn add(&mut self, e: &Value) {
        let i = e["index"].as_u64().map_or(usize::MAX, |i| i as usize);
        match e["type"].as_str().unwrap_or("") {
            "message_start" => {
                self.message = e["message"].clone();
                self.usage = json!({});
                set(&mut self.usage, &e["message"]["usage"]);
            }
            "content_block_start" => {
                self.blocks.push(e["content_block"].clone());
                self.inputs.push(String::new());
            }
            "content_block_delta" => {
                let (Some(block), Some(input)) = (self.blocks.get_mut(i), self.inputs.get_mut(i)) else { return };
                let d = &e["delta"];
                match d["type"].as_str().unwrap_or("") {
                    "text_delta" => append(block, "text", &d["text"]),
                    "thinking_delta" => append(block, "thinking", &d["thinking"]),
                    "signature_delta" => append(block, "signature", &d["signature"]),
                    "input_json_delta" => input.push_str(d["partial_json"].as_str().unwrap_or("")),
                    _ => {}
                }
            }
            "message_delta" => {
                set(&mut self.message, &e["delta"]);
                // Counts so far, not since the last one.
                set(&mut self.usage, &e["usage"]);
            }
            _ => {}
        }
    }

    fn words(e: &Value) -> [Option<&str>; 3] {
        ["thinking", "text", "partial_json"].map(|k| text(&e["delta"][k]))
    }

    fn whole(&self) -> bool {
        text(&self.message["stop_reason"]).is_some()
    }

    fn only_call(&self) -> Option<(&str, &str)> {
        let mut calls = self.blocks.iter().zip(&self.inputs).filter(|(b, _)| b["type"] == "tool_use");
        let (block, input) = calls.next()?;
        calls.next().is_none().then_some((block["name"].as_str()?, input.as_str()))
    }

    fn stop(&mut self, args: &Value) {
        if let Some(i) = self.blocks.iter().rposition(|b| b["type"] == "tool_use") {
            self.inputs[i] = args.to_string();
        }
        set(&mut self.message, &json!({"stop_reason":"tool_use"}));
    }

    fn finish(mut self) -> Result<Value> {
        let cut = cut_off(&self.message);
        for (block, input) in self.blocks.iter_mut().zip(&self.inputs).filter(|(_, input)| !input.trim().is_empty()) {
            block["input"] = match serde_json::from_str(input) {
                Ok(v) => v,
                // As without streaming: the call is there, but not what it says.
                Err(_) if cut => json!({}),
                Err(e) => return Err(invalid(format!("bad tool arguments: {e}"))),
            };
        }
        set(&mut self.message, &json!({"content":self.blocks,"usage":self.usage}));
        Ok(self.message)
    }
}

/// chat/completions: pieces of one message.
#[derive(Default)]
struct Chat {
    message: Value,
    calls: Vec<Value>,
    /// OpenRouter's `reasoning_details`.
    details: Vec<Value>,
    finish: Value,
    usage: Value,
}

impl Chat {
    /// A piece of a call belongs to the one with its index, or the latest if
    /// it has none. One that brings another ID and a name starts a new call:
    /// not every server counts the index up.
    fn call(&mut self, piece: &Value) {
        let at = match &piece["index"] {
            Value::Null => self.calls.len().checked_sub(1),
            i => self.calls.iter().rposition(|c| c["index"] == *i),
        };
        let (id, name) = (text(&piece["id"]), text(&piece["function"]["name"]));
        let same = |c: &Value| id.is_none() || name.is_none() || text(&c["id"]) == id;
        let Some(at) = at.filter(|&at| same(&self.calls[at])) else {
            return self.calls.push(piece.clone());
        };
        let call = &mut self.calls[at];
        let known = (call["id"].take(), call["function"].take());
        set(call, piece);
        // The first ID and name stay: some servers make up an ID per piece.
        call["id"] = if text(&known.0).is_some() { known.0 } else { piece["id"].clone() };
        call["function"] = if known.1.is_object() { known.1 } else { json!({}) };
        if text(&call["function"]["name"]).is_none() {
            call["function"]["name"] = piece["function"]["name"].clone();
        }
        append(&mut call["function"], "arguments", &piece["function"]["arguments"]);
    }

    /// A block of reasoning comes in pieces with the same type and index; its
    /// signature must come back with exactly the text it was made for.
    fn detail(&mut self, piece: &Value) {
        const GROWS: [&str; 3] = ["text", "summary", "data"];
        let other = |a: &Value, b: &Value| !a.is_null() && !b.is_null() && a != b;
        match self.details.last_mut().filter(|d| d["type"] == piece["type"] && d["index"] == piece["index"] && !other(&d["id"], &piece["id"])) {
            Some(last) => {
                let mut rest = piece.clone();
                for key in GROWS {
                    append(last, key, &piece[key]);
                    rest[key] = Value::Null;
                }
                set(last, &rest);
            }
            None => self.details.push(piece.clone()),
        }
    }
}

impl Parts for Chat {
    fn add(&mut self, e: &Value) {
        // Comes last, in a chunk of its own on some servers.
        if e["usage"].is_object() {
            self.usage = e["usage"].clone();
        }
        let choice = &e["choices"][0];
        if text(&choice["finish_reason"]).is_some() {
            self.finish = choice["finish_reason"].clone();
        }
        for (key, piece) in choice["delta"].as_object().into_iter().flatten().filter(|(_, piece)| !piece.is_null()) {
            match (key.as_str(), piece) {
                ("tool_calls", Value::Array(pieces)) => pieces.iter().filter(|p| p.is_object()).for_each(|p| self.call(p)),
                ("reasoning_details", Value::Array(pieces)) => pieces.iter().filter(|p| p.is_object()).for_each(|p| self.detail(p)),
                ("content" | "reasoning" | "reasoning_content" | "refusal", _) => append(&mut self.message, key, piece),
                _ => self.message[key] = piece.clone(),
            }
        }
    }

    fn words(e: &Value) -> [Option<&str>; 3] {
        let delta = &e["choices"][0]["delta"];
        // Some servers send the reasoning under two names.
        let thinks = text(&delta["reasoning_content"]).or(text(&delta["reasoning"]));
        [thinks, text(&delta["content"]), text(&delta["tool_calls"][0]["function"]["arguments"])]
    }

    fn whole(&self) -> bool {
        !self.finish.is_null()
    }

    fn only_call(&self) -> Option<(&str, &str)> {
        let [call] = self.calls.as_slice() else { return None };
        if call["index"].as_u64().is_some_and(|i| i != 0) {
            return None;
        }
        let f = &call["function"];
        Some((f["name"].as_str()?, f["arguments"].as_str()?))
    }

    fn stop(&mut self, args: &Value) {
        if let Some(call) = self.calls.last_mut() {
            call["function"]["arguments"] = args.to_string().into();
        }
        self.finish = "tool_calls".into();
    }

    fn finish(mut self) -> Result<Value> {
        for call in &mut self.calls {
            // Only a stream's pieces have one.
            call.as_object_mut().unwrap().remove("index");
        }
        for (key, list) in [("tool_calls", self.calls), ("reasoning_details", self.details)] {
            if !list.is_empty() {
                self.message[key] = list.into();
            }
        }
        Ok(json!({"choices":[{"message":self.message,"finish_reason":self.finish}],"usage":self.usage}))
    }
}

#[cfg(test)]
mod tests {

    use super::*;

    fn sse(events: &[Value]) -> String {
        events.iter().map(|e| format!("event: x\r\ndata: {e}\r\n\r\n")).collect()
    }

    fn whole(body: &str, protocol: Protocol) -> Value {
        serde_json::from_str(&read(body.as_bytes(), protocol, || {}, |_| {}, None).unwrap()).unwrap()
    }

    fn messages(input: &[&str], stop: &str) -> Vec<Value> {
        let mut e = vec![
            json!({"type":"message_start","message":{"role":"assistant","content":[],"stop_reason":null,"usage":{"input_tokens":5,"cache_read_input_tokens":100,"output_tokens":1}}}),
            json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"","signature":""}}),
            json!({"type":"ping"}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"A dia"}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"log."}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"s1"}}),
            json!({"type":"content_block_stop","index":0}),
            json!({"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"t","name":"tell","input":{}}}),
        ];
        e.extend(input.iter().map(|p| json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":p}})));
        e.push(json!({"type":"message_delta","delta":{"stop_reason":stop,"stop_sequence":null},"usage":{"output_tokens":40}}));
        e.push(json!({"type":"message_stop"}));
        e
    }

    #[test]
    fn messages_come_out_as_without_streaming() {
        let got = whole(&sse(&messages(&["", "{\"text\":", "\"hi\"}"], "tool_use")), Protocol::Anthropic);
        assert_eq!(got["content"], json!([{"type":"thinking","thinking":"A dialog.","signature":"s1"}, {"type":"tool_use","id":"t","name":"tell","input":{"text":"hi"}}]));
        assert_eq!((&got["stop_reason"], &got["usage"]), (&json!("tool_use"), &json!({"input_tokens":5,"cache_read_input_tokens":100,"output_tokens":40})));
    }

    /// Half the arguments are never taken for a call without any.
    #[test]
    fn half_the_arguments_are_cut_off_or_an_error() {
        let half = ["{\"text\":\"h"];
        let got = whole(&sse(&messages(&half, "max_tokens")), Protocol::Anthropic);
        assert!(cut_off(&got) && got["content"][1]["input"] == json!({}));
        assert!(read(sse(&messages(&half, "tool_use")).as_bytes(), Protocol::Anthropic, || {}, |_| {}, None).is_err());
    }

    #[test]
    fn chat_comes_out_as_without_streaming() {
        let d = |delta: Value| json!({"choices":[{"index":0,"delta":delta,"finish_reason":null}],"usage":null});
        let events = [
            d(json!({"role":"assistant","content":"","reasoning":"A dia","reasoning_details":[{"type":"reasoning.text","text":"A dia","index":0}]})),
            d(json!({"reasoning":"log.","reasoning_details":[{"type":"reasoning.text","text":"log.","index":0}]})),
            d(json!({"reasoning":null,"reasoning_details":[{"type":"reasoning.text","text":null,"signature":"s1","index":0}]})),
            d(json!({"reasoning_details":[{"type":"reasoning.encrypted","data":"xyz","id":"r","index":1}]})),
            d(json!({"content":"Now."})),
            d(json!({"content":null,"tool_calls":[{"index":0,"id":"a","type":"function","function":{"name":"tell","arguments":""},"extra_content":{"signed":"s2"}}]})),
            d(json!({"tool_calls":[{"index":0,"function":{"arguments":"{\"text\":"}}]})),
            d(json!({"tool_calls":[{"index":0,"id":"","function":{"name":null,"arguments":"\"hi\"}"}}]})),
            json!({"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]}),
            json!({"choices":[],"usage":{"prompt_tokens":9,"cost":0.001}}),
        ];
        let got = whole(&format!(": PROCESSING\n\n{}data: [DONE]\n\n", sse(&events)), Protocol::OpenAi);
        assert_eq!(got, json!({
            "choices":[{"finish_reason":"tool_calls","message":{
                "role":"assistant","content":"Now.","reasoning":"A dialog.",
                "reasoning_details":[{"type":"reasoning.text","text":"A dialog.","signature":"s1","index":0}, {"type":"reasoning.encrypted","data":"xyz","id":"r","index":1}],
                "tool_calls":[{"id":"a","type":"function","function":{"name":"tell","arguments":"{\"text\":\"hi\"}"},"extra_content":{"signed":"s2"}}]
            }}],
            "usage":{"prompt_tokens":9,"cost":0.001}
        }));
    }

    #[test]
    fn calls_are_told_apart_however_the_server_numbers_them() {
        let calls = |pieces: &[Value]| {
            let events: Vec<Value> = pieces.iter().map(|p| json!({"choices":[{"delta":{"tool_calls":[p]}}]})).collect();
            let got = whole(&format!("{}data: [DONE]\n\n", sse(&events)), Protocol::OpenAi);
            got["choices"][0]["message"]["tool_calls"].as_array().unwrap().iter().map(|c| format!("{}{}", c["id"].as_str().unwrap(), c["function"]["arguments"].as_str().unwrap())).collect::<Vec<_>>()
        };
        let first = |i: Value, id: &str| json!({"index":i,"id":id,"function":{"name":"idle","arguments":"{"}});
        let rest = |i: Value, id: Value| json!({"index":i,"id":id,"function":{"arguments":"}"}});
        let none = Value::Null;
        assert_eq!(calls(&[first(json!(0), "a"), first(json!(1), "b"), rest(json!(0), none.clone()), rest(json!(1), none.clone())]), ["a{}", "b{}"]);
        assert_eq!(calls(&[first(json!(0), "a"), rest(json!(0), none.clone()), first(json!(0), "b"), rest(json!(0), none.clone())]), ["a{}", "b{}"], "all numbered 0");
        assert_eq!(calls(&[first(none.clone(), "a"), rest(none.clone(), none.clone()), first(none.clone(), "b"), rest(none.clone(), none.clone())]), ["a{}", "b{}"], "not numbered");
        assert_eq!(calls(&[first(json!(0), "a"), rest(json!(0), json!("made-up"))]), ["a{}"], "a new ID for every piece");
    }

    #[test]
    fn a_reply_without_its_end_is_no_reply() {
        let events = messages(&["{}"], "tool_use");
        for n in 1..events.len() - 2 {
            assert_eq!(read(sse(&events[..n]).as_bytes(), Protocol::Anthropic, || {}, |_| {}, None).unwrap_err().kind(), ErrorKind::UnexpectedEof);
        }
        let chat = sse(&[json!({"choices":[{"delta":{"content":"Hel"},"finish_reason":null}]})]);
        assert!(read(chat.as_bytes(), Protocol::OpenAi, || {}, |_| {}, None).is_err());
        assert!(read(&b": PROCESSING\n\n"[..], Protocol::OpenAi, || {}, |_| {}, None).is_err());
    }

    /// A piece of a call in a stream of chat/completions.
    fn piece(i: usize, name: &str, args: &str) -> Value {
        json!({"choices":[{"delta":{"tool_calls":[{"index":i,"id":name,"function":{"name":name,"arguments":args}}]}}]})
    }

    fn read_with(events: &[Value], protocol: Protocol, doomed: impl Fn(&str, &Value, Option<&str>) -> bool + Send + Sync + 'static) -> Value {
        let doomed: Doomed = std::sync::Arc::new(doomed);
        serde_json::from_str(&read(format!("{}data: [DONE]\n\n", sse(events)).as_bytes(), protocol, || {}, |_| {}, Some(&doomed)).unwrap()).unwrap()
    }

    /// It ends where its call can't work any more, and has what was read.
    #[test]
    fn a_doomed_call_ends_the_reply() {
        let written = ["{\"path\":\"a", "\",\"old\":\"b\"", ",\"with\":\"never read"];
        let chat: Vec<_> = written.iter().map(|p| piece(0, "tell", p)).collect();
        for (events, protocol) in [(messages(&written, "tool_use"), Protocol::Anthropic), (chat, Protocol::OpenAi)] {
            let got = read_with(&events, protocol, |name, args, begun| name == "tell" && args["old"] == "b" && begun.is_none());
            let (called, reply) = crate::parse(&got, protocol).unwrap();
            assert!(called && was_stopped(&got) && !reply.cut_off);
            assert_eq!(reply.calls().collect::<Vec<_>>(), [("tell", &json!({"path":"a","old":"b"}))]);
            assert_eq!(reply.message["tool_calls"][0]["function"]["arguments"], "{\"path\":\"a\",\"old\":\"b\"}", "what is sent back is JSON");
        }
    }

    /// The first may make it work, also one that has no arguments yet because
    /// they come mixed with the second's.
    #[test]
    fn a_call_after_another_is_read_to_its_end() {
        let second = ["{\"old\":\"b\"", ",\"with\":\"c\"}"];
        let chat = [piece(0, "first", ""), piece(1, "second", second[0]), piece(0, "first", "{\"text\":\"hi\"}"), piece(1, "second", second[1])];
        let mut m = messages(&["{\"text\":\"hi\"}"], "tool_use");
        m.insert(m.len() - 2, json!({"type":"content_block_start","index":2,"content_block":{"type":"tool_use","id":"u","name":"second","input":{}}}));
        for p in second {
            m.insert(m.len() - 2, json!({"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":p}}));
        }
        for (events, protocol) in [(&m[..], Protocol::Anthropic), (&chat, Protocol::OpenAi)] {
            let got = read_with(events, protocol, |_, args, _| args["old"] == "b");
            let (_, reply) = crate::parse(&got, protocol).unwrap();
            assert!(!was_stopped(&got));
            assert_eq!(reply.calls().map(|(_, args)| args.clone()).collect::<Vec<_>>(), [json!({"text":"hi"}), json!({"old":"b","with":"c"})]);
        }
    }

    #[test]
    fn an_error_takes_the_place_of_the_reply() {
        let mut events = messages(&[], "tool_use");
        events.insert(3, json!({"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}));
        assert_eq!(whole(&sse(&events), Protocol::Anthropic), json!({"error":{"type":"overloaded_error","message":"Overloaded"}}));
        let chat = sse(&[json!({"error":{"code":429,"message":"Slow down"},"choices":[{"delta":{"content":""},"finish_reason":"error"}]})]);
        assert_eq!(whole(&chat, Protocol::OpenAi)["error"]["code"], 429);
        let begun = json!({"choices":[{"delta":{"content":"So"},"finish_reason":null,"error":null}]});
        let chat = sse(&[begun, json!({"choices":[{"delta":{"content":""},"finish_reason":"error","error":{"code":429,"message":"Slow down"}}]})]);
        assert_eq!(whole(&chat, Protocol::OpenAi), json!({"error":{"code":429,"message":"Slow down"}}));
        // Out of credits, not down: a summary waits for them.
        let status = |e: Value| crate::errors::status(&e);
        assert_eq!((status(json!({"code":"insufficient_quota"})), status(json!({"code":"402"})), status(json!({"type":"overloaded_error"}))), (429, 402, 502));
    }
}
