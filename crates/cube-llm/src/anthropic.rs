//! Cube's OpenAI-shaped request as Anthropic Messages, and the answer back.
//! Ported from Orb's `inference/anthropic.py`. The answer is read whole:
//! `stream` puts it together. Calls and their results become `tool_use` and
//! `tool_result` blocks; thinking blocks go back as they came, signatures
//! included, before the call they led to.

use serde_json::{Map, Value, json};

use crate::{ANTHROPIC_THINKING, MOST_CALLS, More, ToolCall, cut_off};

/// `text` and `image_url` parts as Messages blocks. A data URL becomes a
/// base64 image source; any other image URL becomes a URL source.
fn blocks(content: &Value, markers: bool) -> Vec<Value> {
    let parts = match content {
        Value::String(s) if !s.is_empty() => return vec![json!({"type":"text","text":s})],
        Value::Array(a) => a,
        _ => return vec![],
    };
    let mut out = vec![];
    for p in parts {
        match p["type"].as_str() {
            Some("text") => {
                let Some(text) = p["text"].as_str().filter(|t| !t.is_empty()) else { continue };
                let mut b = json!({"type":"text","text":text});
                if markers && p["cache_control"].is_object() {
                    b["cache_control"] = p["cache_control"].clone();
                }
                out.push(b);
            }
            Some("image_url") => {
                let url = p["image_url"]["url"].as_str().or(p["image_url"].as_str()).unwrap_or("");
                if let Some((header, data)) = url.strip_prefix("data:").and_then(|u| u.split_once(',')).filter(|(h, _)| h.ends_with(";base64")) {
                    let media = header.trim_end_matches(";base64");
                    out.push(json!({"type":"image","source":{"type":"base64","media_type":media,"data":data}}));
                } else if !url.is_empty() {
                    out.push(json!({"type":"image","source":{"type":"url","url":url}}));
                }
            }
            _ => {}
        }
    }
    out
}

/// The leading system text (one block carrying its breakpoint, when it has
/// one) and the turns, with consecutive same-role turns merged.
fn messages(msgs: &[Value], markers: bool) -> Result<(Value, Vec<Value>), String> {
    let mut system: Vec<String> = vec![];
    let mut cache: Option<Value> = None;
    let mut turns: Vec<Value> = vec![];
    for m in msgs {
        let role = m["role"].as_str().unwrap_or("");
        if role == "system" {
            if !turns.is_empty() {
                return Err("Anthropic's Messages API takes system text only before the first message.".into());
            }
            for b in blocks(&m["content"], true) {
                system.extend(b["text"].as_str().map(String::from));
                if b["cache_control"].is_object() {
                    cache = Some(b["cache_control"].clone());
                }
            }
            continue;
        }
        let (role, new) = match role {
            "user" => (role, blocks(&m["content"], markers)),
            "assistant" => {
                let mut new: Vec<Value> = m[ANTHROPIC_THINKING].as_array().cloned().unwrap_or_default();
                new.extend(blocks(&m["content"], markers));
                for c in m["tool_calls"].as_array().into_iter().flatten() {
                    new.extend(c[ANTHROPIC_THINKING].as_array().into_iter().flatten().cloned());
                    let f = &c["function"];
                    let input = match &f["arguments"] {
                        Value::String(a) => serde_json::from_str(a).unwrap_or_else(|_| json!({})),
                        Value::Object(_) => f["arguments"].clone(),
                        _ => json!({}),
                    };
                    new.push(json!({"type":"tool_use","id":c["id"],"name":f["name"],"input":input}));
                }
                (role, new)
            }
            // A result goes back in the user turn that follows its call.
            "tool" => {
                let content = blocks(&m["content"], markers);
                ("user", vec![json!({"type":"tool_result","tool_use_id":m["tool_call_id"],"content":content})])
            }
            _ => continue,
        };
        if new.is_empty() {
            continue;
        }
        match turns.last_mut() {
            Some(last) if last["role"] == role => last["content"].as_array_mut().unwrap().extend(new),
            _ => turns.push(json!({"role":role,"content":new})),
        }
    }
    let text = system.join("\n\n");
    let system = match cache.filter(|_| markers && !text.is_empty()) {
        Some(cc) => json!([{"type":"text","text":text,"cache_control":cc}]),
        None => Value::String(text),
    };
    Ok((system, turns))
}

fn tools(tools: &Value) -> Vec<Value> {
    tools
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|t| {
            let f = &t["function"];
            let name = f["name"].as_str()?;
            let schema = if f["parameters"].is_object() { f["parameters"].clone() } else { json!({"type":"object","properties":{}}) };
            let mut out = json!({"name":name,"input_schema":schema});
            if let Some(d) = f["description"].as_str() {
                out["description"] = d.into();
            }
            Some(out)
        })
        .collect()
}

/// A Messages body: the conversation translated, then `fields` (max_tokens,
/// tool_choice, sampling: `Options::fields` for this protocol).
pub fn body(model: &str, msgs: &[Value], tool_defs: &Value, fields: Map<String, Value>, markers: bool) -> Result<Value, String> {
    let (system, turns) = messages(msgs, markers)?;
    let mut b = Map::new();
    b.insert("model".into(), model.into());
    if system.as_str() != Some("") {
        b.insert("system".into(), system);
    }
    b.insert("messages".into(), turns.into());
    let tool_defs = tools(tool_defs);
    if !tool_defs.is_empty() {
        b.insert("tools".into(), tool_defs.into());
    }
    b.extend(fields);
    Ok(Value::Object(b))
}

/// The tool calls, the text, the thinking, and usage as all prompt
/// tokens and those read from cache; the message to replay is OpenAI-shaped,
/// with the thinking blocks under `ANTHROPIC_THINKING`: on the message, or on
/// the later call they came before. As `crate::parse`.
pub(crate) fn reply(v: &Value) -> (bool, ToolCall) {
    let content = v["content"].as_array().map(Vec::as_slice).unwrap_or_default();
    let (mut calls, mut asked): (Vec<More>, Vec<Value>) = (vec![], vec![]);
    let (mut thinking, mut waiting): (Vec<Value>, Vec<Value>) = (vec![], vec![]);
    for b in content {
        match b["type"].as_str() {
            Some("thinking" | "redacted_thinking") if asked.is_empty() => thinking.push(b.clone()),
            Some("thinking" | "redacted_thinking") => waiting.push(b.clone()),
            Some("tool_use") => {
                let Some(name) = b["name"].as_str() else { continue };
                let mut call = json!({"id":b["id"],"type":"function","function":{"name":name,"arguments":b["input"].to_string()}});
                if !waiting.is_empty() {
                    call[ANTHROPIC_THINKING] = std::mem::take(&mut waiting).into();
                }
                asked.push(call);
                calls.push(More { name: name.into(), args: b["input"].clone(), broken: None });
            }
            _ => {}
        }
    }
    asked.truncate(MOST_CALLS);
    thinking.append(&mut waiting);
    let text: Vec<&str> = content.iter().filter(|b| b["type"] == "text").filter_map(|b| b["text"].as_str()).collect();
    let text = text.join("\n");
    let reasoning: Vec<&str> = content.iter().filter(|b| b["type"] == "thinking").filter_map(|b| b["thinking"].as_str()).collect();
    let reasoning = reasoning.join("\n\n");
    let mut message = json!({"role":"assistant","content":text});
    if !thinking.is_empty() {
        message[ANTHROPIC_THINKING] = thinking.into();
    }
    if !asked.is_empty() {
        message["tool_calls"] = asked.into();
    }
    let u = &v["usage"];
    let n = |k: &str| u[k].as_u64().unwrap_or(0);
    let cached = n("cache_read_input_tokens");
    let mut answer = ToolCall {
        prompt_tokens: n("input_tokens") + cached + n("cache_creation_input_tokens"),
        cached_tokens: cached,
        output_tokens: n("output_tokens"),
        message,
        reasoning,
        text,
        // Neither a cost nor the bytes sent.
        ..Default::default()
    };
    (answer.take_calls(calls, cut_off(v)), answer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::options::Options;
    use crate::route::{Dialect, Protocol};
    use crate::{Ttl, system_message};

    #[test]
    fn translates_cubes_request() {
        let msgs = [
            system_message("sys", Ttl::Hour),
            json!({"role":"user","content":[
                {"type":"text","text":"Goal: g","cache_control":{"type":"ephemeral","ttl":"1h"}},
                {"type":"text","text":"now"},
                {"type":"image_url","image_url":{"url":"data:image/jpeg;base64,/9g="}}
            ]}),
            json!({"role":"user","content":"Answer with a tool."}),
        ];
        let defs = json!([{"type":"function","function":{"name":"idle","description":"Nothing to do.","parameters":{"type":"object","properties":{"note":{"type":"string"}}}}}]);
        let fields = Options::default().fields(Protocol::Anthropic, Dialect::OpenAi, true);
        let b = body("claude-haiku-5-5", &msgs, &defs, fields, true).unwrap();
        assert_eq!(
            b,
            json!({
                "model":"claude-haiku-5-5", "max_tokens":crate::options::MAX_TOKENS,
                "system":[{"type":"text","text":"sys","cache_control":{"type":"ephemeral","ttl":"1h"}}],
                "messages":[{"role":"user","content":[
                    {"type":"text","text":"Goal: g","cache_control":{"type":"ephemeral","ttl":"1h"}},
                    {"type":"text","text":"now"},
                    {"type":"image","source":{"type":"base64","media_type":"image/jpeg","data":"/9g="}},
                    {"type":"text","text":"Answer with a tool."}
                ]}],
                "tools":[{"name":"idle","description":"Nothing to do.","input_schema":{"type":"object","properties":{"note":{"type":"string"}}}}]
            })
        );
        // Without markers: plain system text, no breakpoints.
        let b = body("m", &msgs, &defs, Map::new(), false).unwrap();
        assert_eq!(b["system"], "sys");
        assert!(!b.to_string().contains("cache_control") && b.get("tool_choice").is_none() && b.get("temperature").is_none());
    }

    #[test]
    fn reads_the_reply() {
        let v = json!({"content":[{"type":"text","text":"Looking."},{"type":"tool_use","id":"t","name":"tell","input":{"text":"hi"}}],
            "usage":{"input_tokens":10,"cache_read_input_tokens":1500,"cache_creation_input_tokens":200,"output_tokens":30}});
        let (called, r) = reply(&v);
        assert_eq!((called, r.name.as_str(), r.args, r.text.as_str(), r.prompt_tokens, r.cached_tokens), (true, "tell", json!({"text":"hi"}), "Looking.", 1710, 1500));
        assert_eq!(r.message, json!({"role":"assistant","content":"Looking.","tool_calls":[{"id":"t","type":"function","function":{"name":"tell","arguments":"{\"text\":\"hi\"}"}}]}));
    }

    /// A call goes back as `tool_use` after its thinking (signature and
    /// all), and its result as a `tool_result` first in the next user turn.
    #[test]
    fn replays_thinking_calls_and_results() {
        let v = json!({"content":[
            {"type":"thinking","thinking":"The dialog is open.","signature":"sig1"},
            {"type":"redacted_thinking","data":"enc"},
            {"type":"tool_use","id":"toolu_1","name":"computer","input":{"note":"n"}}
        ],"usage":{}});
        let (_, r) = reply(&v);
        assert_eq!(r.reasoning, "The dialog is open.");
        let msgs = [
            json!({"role":"user","content":"look 1"}),
            r.message,
            json!({"role":"tool","tool_call_id":"toolu_1","content":"1. click → changed"}),
            json!({"role":"user","content":[{"type":"text","text":"look 2"}]}),
        ];
        let b = body("m", &msgs, &json!([]), Map::new(), true).unwrap();
        assert_eq!(
            b["messages"],
            json!([
                {"role":"user","content":[{"type":"text","text":"look 1"}]},
                {"role":"assistant","content":[
                    {"type":"thinking","thinking":"The dialog is open.","signature":"sig1"},
                    {"type":"redacted_thinking","data":"enc"},
                    {"type":"tool_use","id":"toolu_1","name":"computer","input":{"note":"n"}}
                ]},
                {"role":"user","content":[
                    {"type":"tool_result","tool_use_id":"toolu_1","content":[{"type":"text","text":"1. click → changed"}]},
                    {"type":"text","text":"look 2"}
                ]}
            ])
        );
    }

    /// Thinking between two calls goes back where it was: moved, its signature
    /// is refused. Chat/completions gets none of it.
    #[test]
    fn several_calls_and_the_thinking_between_them() {
        let content = json!([
            {"type":"thinking","thinking":"Both.","signature":"s1"},
            {"type":"text","text":"Reading."},
            {"type":"tool_use","id":"a","name":"shell","input":{"command":"ls"}},
            {"type":"thinking","thinking":"And this.","signature":"s2"},
            {"type":"tool_use","id":"b","name":"edit_file","input":{"path":"x"}}
        ]);
        let (called, r) = reply(&json!({"content":content,"stop_reason":"tool_use","usage":{}}));
        assert!(called && r.reasoning == "Both.\n\nAnd this.");
        assert_eq!(r.calls().map(|(n, _)| n).collect::<Vec<_>>(), ["shell", "edit_file"]);
        assert_eq!(r.more[0], More { name: "edit_file".into(), args: json!({"path":"x"}), broken: None });
        let b = body("m", std::slice::from_ref(&r.message), &json!([]), Map::new(), true).unwrap();
        assert_eq!(b["messages"][0]["content"], content);
        assert!(!json!(crate::for_chat(std::slice::from_ref(&r.message), true)).to_string().contains("thinking"));
        let mut other = r.message;
        crate::transcript::strip_reasoning(&mut other);
        assert!(!other.to_string().contains("thinking") && other["tool_calls"].as_array().unwrap().len() == 2);
    }

    #[test]
    fn a_reply_cut_off_keeps_the_calls_before() {
        let v = |n: usize| json!({"content":(0..n).map(|i| json!({"type":"tool_use","id":i.to_string(),"name":"shell","input":{}})).collect::<Vec<_>>(),"stop_reason":"max_tokens","usage":{}});
        let (_, one) = reply(&v(1));
        assert!(one.cut_off && one.more.is_empty());
        let (_, three) = reply(&v(3));
        assert!(!three.cut_off && three.more[0].broken.is_none() && three.more[1].broken == Some(crate::Broken::CutOff));
        // The one cut off is past those that count.
        let (_, many) = reply(&v(MOST_CALLS + 2));
        assert!((many.dropped, many.more.len()) == (2, MOST_CALLS - 1) && many.more.iter().all(|m| m.broken.is_none()));
        assert_eq!(many.message["tool_calls"].as_array().unwrap().len(), MOST_CALLS);
    }
}
