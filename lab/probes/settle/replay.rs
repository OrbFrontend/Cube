//! Lab 52 replay: does telling the model that each screenshot waits for the
//! screen to settle drop trailing `wait` steps, and does it still wait when
//! the screen shows something unfinished? Runs as a test module of
//! ambient.rs through a temporary hook (remove after use):
//!   #[cfg(test)] #[path = "../../../lab/probes/settle/replay.rs"] mod settle;
//! CUBE_LOOKS="id id …" (saved looks in ~/.config/cube/looks), CUBE_TIMES,
//! CUBE_ENDPOINT, CUBE_MODEL, CUBE_VARIANTS (default "A A- B B-").
//! Prints one line per call; nothing from the looks themselves.
use super::*;
use serde_json::{Value, json};

const LINE: &str = "Each screenshot is taken once the screen has stopped changing (up to 1.5 s), so a batch doesn't need to end with wait. ";
const WAIT: &str = "wait: 0.2–5. For things slower than the screenshot's own wait: downloads, long loads";
const ON: [&str; 3] = ["computer", "idle", "end"];

fn prompt(b: bool) -> String {
    let p = system_prompt(&ON, true);
    if !b {
        return p;
    }
    let anchor = "Prefer listed target IDs.";
    assert!(p.contains(anchor));
    p.replace(anchor, &format!("{LINE}{anchor}"))
}

fn tool_list(b: bool) -> Value {
    let mut t = tools(&ON);
    if b {
        let mut n = 0;
        for tool in t.as_array_mut().unwrap() {
            if let Some(Value::Array(branches)) = tool.pointer_mut("/function/parameters/properties/steps/items/anyOf") {
                for br in branches {
                    if let Some(d) = br.pointer_mut("/properties/seconds/description") {
                        *d = json!(WAIT);
                        n += 1;
                    }
                }
            }
        }
        assert_eq!(n, 1);
    }
    t
}

/// Drop trailing waits from earlier calls (and their result lines), as a
/// history written under the new prompt would look. Wait-only batches stay.
fn strip(m: &mut Value) -> usize {
    let mut dropped = 0;
    if let Some(Value::Array(calls)) = m.get_mut("tool_calls") {
        for c in calls {
            let Some(raw) = c["function"]["arguments"].as_str() else { continue };
            let Ok(mut args) = serde_json::from_str::<Value>(raw) else { continue };
            let Some(steps) = args["steps"].as_array_mut() else { continue };
            if steps.iter().all(|s| s["action"] == "wait") {
                continue;
            }
            while steps.last().is_some_and(|s| s["action"] == "wait") {
                steps.pop();
                dropped += 1;
            }
            c["function"]["arguments"] = json!(serde_json::to_string(&args).unwrap());
        }
    }
    dropped
}

fn strip_results(m: &mut Value) {
    if m["role"] != "tool" {
        return;
    }
    if let Some(s) = m["content"].as_str() {
        let lines: Vec<&str> = s.lines().collect();
        let mut keep = lines.len();
        while keep > 1 && lines[keep - 1].contains(". wait ") && lines[keep - 1].ends_with("→ waited") {
            keep -= 1;
        }
        m["content"] = json!(lines[..keep].join("\n"));
    }
}

fn messages(saved: &Value, dir: &std::path::Path, b: bool, stripped: bool) -> Vec<Value> {
    let mut out = vec![cube_llm::system_message(&prompt(b), cube_llm::Ttl::Hour)];
    for m in saved["conversation"].as_array().unwrap() {
        let mut m = m.clone();
        if stripped {
            strip(&mut m);
            strip_results(&mut m);
        }
        if let Some(parts) = m["content"].as_array_mut() {
            for p in parts.iter_mut() {
                let Some(id) = p["image_url"]["url"].as_str().and_then(|u| u.strip_prefix("look:")) else { continue };
                *p = match std::fs::read(dir.join(format!("{id}.jpg"))) {
                    Ok(jpeg) => cube_llm::image_part(&jpeg),
                    Err(_) => json!({"type":"text","text":"(screenshot no longer kept)"}),
                };
            }
        }
        out.push(m);
    }
    out
}

fn shape(call: &cube_llm::ToolCall) -> String {
    let steps: Vec<String> = call.args["steps"].as_array().map(|s| {
        s.iter().map(|st| {
            let a = st["action"].as_str().unwrap_or("?");
            if a == "wait" { format!("wait({})", st["seconds"]) } else { a.to_string() }
        }).collect()
    }).unwrap_or_default();
    let trailing = steps.last().is_some_and(|s| s.starts_with("wait"));
    let only = !steps.is_empty() && steps.iter().all(|s| s.starts_with("wait"));
    format!("tool={} trailing_wait={} wait_only={} wake={} steps=[{}]", call.name, trailing && !only, only, !call.args["wake"].is_null(), steps.join(","))
}

#[test]
#[ignore = "lab 52 replay: needs saved looks and a model endpoint"]
fn settle_replay() {
    let dir = std::path::PathBuf::from(std::env::var("HOME").unwrap()).join(".config/cube/looks");
    let ids = std::env::var("CUBE_LOOKS").expect("CUBE_LOOKS");
    let times: usize = std::env::var("CUBE_TIMES").ok().and_then(|n| n.parse().ok()).unwrap_or(1);
    let variants = std::env::var("CUBE_VARIANTS").unwrap_or("A A- B B-".into());
    let endpoint = std::env::var("CUBE_ENDPOINT").unwrap_or("http://localhost:5000/v1".into());
    for id in ids.split_whitespace() {
        let saved: Value = serde_json::from_slice(&std::fs::read(dir.join(format!("{id}.json"))).unwrap()).unwrap();
        let model = std::env::var("CUBE_MODEL").unwrap_or(saved["model"].as_str().unwrap().into());
        let mut client = Client::new(&endpoint, &std::env::var("CUBE_API_KEY").unwrap_or_default(), &model);
        client.options = serde_json::from_value(json!({"reasoning":"low"})).unwrap();
        for v in variants.split_whitespace() {
            let (b, stripped) = (v.starts_with('B'), v.ends_with('-'));
            let msgs = messages(&saved, &dir, b, stripped);
            let tl = tool_list(b);
            for rep in 0..times {
                match client.one_tool_call(&msgs, &tl) {
                    Ok(call) => println!("RESULT look={id} variant={v} rep={rep} {}", shape(&call)),
                    Err(e) => println!("RESULT look={id} variant={v} rep={rep} error={}", e.chars().take(80).collect::<String>().replace('\n', " ")),
                }
            }
        }
    }
}
