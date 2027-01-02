//! SkyCUA's own protocol, `POST …/v1/cua/act` (lab 98). A request is the task
//! in words, the screenshot and the actions so far with theirs. The reply is
//! the next action or that the task is over: no tools, no conversation. Here
//! it becomes a call to `computer`, or words, as any other model's would.
//!
//! The server has two routes. The fast one picks an action in one pass, and is
//! all Cube asks for: the user watches and says what is wrong. The slow one
//! reasons first, which takes minutes on a small machine. With `"mode":
//! "skycua_dual"` in the user's extra fields, the server takes it when the fast
//! one is unsure or `routing` says that nothing gets anywhere.

use base64::prelude::{BASE64_STANDARD, Engine as _};
use serde_json::{Map, Value, json};

use crate::ToolCall;
use crate::transcript::jpeg_size;

/// What a reply keeps under this name: what the next requests give back of it.
pub(crate) const KEPT: &str = "skycua";

/// What Cube can do of all the model knows. Asked for anything else, the
/// server takes the slow route or says so. The last two end the task: without
/// them the fast route never would, and goes on past its end.
const ABLE: [&str; 16] =
    ["click", "double_click", "triple_click", "right_click", "hover", "drag", "mouse_down", "mouse_up", "scroll", "type", "key", "hotkey", "wait", "screenshot", "done", "fail"];

/// How many screenshots before this one a request has. The server takes 9, but
/// each makes every step slower. The last one shows what the last step changed.
const FRAMES: usize = 1;

/// The most steps Cube takes in one call.
const STEPS: usize = 6;

/// The most steps that count as a round when they come again (`in_rounds`).
const LONGEST_ROUND: usize = 6;

/// A notch of the wheel, in screenshot pixels.
const NOTCH: i64 = 100;

/// What ran: the reply it was in, the screen before it, and whether it changed
/// anything there, as far as Cube could see.
pub(crate) struct Done<'a> {
    pub kept: &'a Value,
    pub jpeg: Option<&'a [u8]>,
    pub changed: bool,
}

impl Done<'_> {
    fn fast(&self) -> bool {
        self.kept["route"] == "fast"
    }

    fn waits(&self) -> bool {
        self.kept["plan"]["actions"].as_array().is_some_and(|a| a.iter().all(|a| a["kind"] == "wait"))
    }
}

/// Where the actions so far left the pointer.
#[derive(Clone, Copy, Default)]
pub(crate) struct Pointer {
    at: Option<(f64, f64)>,
    /// Where the model pressed the button and has yet to let go. Cube never
    /// holds one between looks: it drags from here once the model lets go.
    held: Option<(f64, f64)>,
}

impl Pointer {
    pub(crate) fn after(done: &[Done]) -> Self {
        let mut p = Self::default();
        done.iter().filter_map(|d| d.kept["plan"]["actions"].as_array()).flatten().for_each(|a| p.follow(a));
        p
    }

    fn follow(&mut self, action: &Value) {
        self.at = point(action, "end_point").or_else(|| point(action, "point")).or(self.at);
        match action["kind"].as_str() {
            Some("mouse_down") => self.held = self.at,
            Some("mouse_up") => self.held = None,
            _ => {}
        }
    }
}

fn point(action: &Value, key: &str) -> Option<(f64, f64)> {
    Some((action[key][0].as_f64()?, action[key][1].as_f64()?))
}

fn frame(jpeg: &[u8]) -> Option<Value> {
    let (w, h) = jpeg_size(jpeg)?;
    Some(json!({"width":w,"height":h,"encoding":"jpeg","data":BASE64_STANDARD.encode(jpeg)}))
}

/// Whether two replies ask for the same. A click may be a little off.
fn same(a: &Value, b: &Value) -> bool {
    let (Some(a), Some(b)) = (a["plan"]["actions"].as_array(), b["plan"]["actions"].as_array()) else { return false };
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| {
        let near = |key| match (point(a, key), point(b, key)) {
            (Some(p), Some(q)) => (p.0 - q.0).abs() <= 0.025 && (p.1 - q.1).abs() <= 0.025,
            (p, q) => p == q,
        };
        near("point") && near("end_point") && ["kind", "text", "key", "keys", "direction", "amount"].iter().all(|k| a[k] == b[k])
    })
}

/// Whether the newest of these, which come first, are the same few in the same
/// order as those before them: a round of several steps that leads nowhere.
fn in_rounds(newest: &[&Value]) -> bool {
    (2..=LONGEST_ROUND).any(|n| newest.len() >= 2 * n && (0..n).all(|i| same(newest[i], newest[i + n])))
}

/// How many of the last steps changed nothing. Waiting is none of them.
pub(crate) fn stuck(done: &[Done]) -> usize {
    done.iter().rev().filter(|d| !d.waits()).take_while(|d| !d.changed).count()
}

/// What was done twice just now and changed nothing, if it has no place on
/// screen: Enter in a field that ignores it. The fast route would go on with
/// it, so it is taken from what Cube can do for the next step.
fn useless<'a>(recent: &[Done<'a>]) -> Option<&'a str> {
    let [.., a, b] = recent else { return None };
    let kind = b.kept["plan"]["actions"][0]["kind"].as_str()?;
    let again = !a.changed && !b.changed && same(a.kept, b.kept);
    (again && ["key", "hotkey", "type", "scroll"].contains(&kind)).then_some(kind)
}

/// The request for `jpeg`, after `done`, oldest first, the last `new` of them
/// since the user last wrote. `extra`: their own fields, which come last.
/// None: the screenshot can't be read.
pub(crate) fn request(task: &str, done: &[Done], jpeg: &[u8], new: usize, session: &str, extra: &Map<String, Value>) -> Option<Value> {
    // The server lines them up with the last actions: none may be missing between.
    let mut frames: Vec<Value> = done.iter().rev().map_while(|d| frame(d.jpeg?)).take(FRAMES).collect();
    frames.reverse();
    // What led nowhere before the user wrote says nothing about what they want now.
    let recent = &done[done.len() - new..];
    let still = recent.iter().rev().take_while(|d| d.fast() && !d.changed).count();
    let fast: Vec<&Value> = recent.iter().rev().take_while(|d| d.fast()).map(|d| d.kept).collect();
    let again = fast.windows(2).take_while(|w| same(w[0], w[1])).count();
    let stalled = still.max(again).max(in_rounds(&fast).into());
    let history: Vec<Value> = done.iter().enumerate().map(|(i, d)| json!({
        "step": i, "accepted_route": d.kept["route"], "plan": d.kept["plan"], "native_response": d.kept["said"],
    })).collect();
    let mut body = json!({
        "version": 1,
        "mode": "skycua_fast",
        "domain": "desktop",
        "task": task,
        "episode_id": session,
        "step": done.len(),
        "observation": frame(jpeg)?,
        "history": history,
        "history_frames": frames,
        "context": {"slow_plan_handoff": true, "preserve_thinking": false, "screen_unchanged": done.last().is_some_and(|d| !d.changed)},
        "routing": {
            "escalations_used": done.iter().filter(|d| !d.fast()).count(),
            "stall_detected": stalled > 0, "stall_count": stalled, "same_frame_count": still, "repeat_action_count": again,
            // Checking the end takes as long as several actions. But one that
            // comes before anything was done may have missed what they wrote.
            "verify_before_finish": new == 0,
        },
        "capabilities": ABLE.iter().filter(|a| Some(**a) != useless(recent)).collect::<Vec<_>>(),
    });
    for (key, value) in extra {
        match (body.get_mut(key).and_then(Value::as_object_mut), value) {
            (Some(own), Value::Object(theirs)) => own.extend(theirs.clone()),
            _ => body[key] = value.clone(),
        }
    }
    Some(body)
}

/// A key by the name Cube has for it.
fn key(name: &str) -> String {
    let name = name.trim().to_lowercase();
    let name = name.strip_prefix("arrow").unwrap_or(&name);
    match name {
        "enter" | "kp_enter" | "return_" => "return",
        "control" | "ctrl_l" | "ctrl_r" | "control_l" | "control_r" => "ctrl",
        "shift_l" | "shift_r" => "shift",
        "option" | "alt_l" | "alt_r" => "alt",
        "cmd" | "command" | "win" | "windows" | "super" | "super_l" | "super_r" => "meta",
        "esc" => "escape",
        // Cube's `delete` is the one that deletes backwards.
        "delete" | "del" => "forwarddelete",
        "page_up" | "pgup" | "prior" => "pageup",
        "page_down" | "pgdn" | "next" => "pagedown",
        " " | "spacebar" => "space",
        other => other,
    }.into()
}

/// The steps of `computer` that do what `actions` say on a screenshot of
/// `size`. `pointer`: where it is, for those that name no place.
fn steps(actions: &[Value], size: (u64, u64), mut pointer: Pointer) -> Result<Vec<Value>, String> {
    let (w, h) = (size.0 as f64, size.1 as f64);
    let px = |(x, y): (f64, f64)| ((x * w).clamp(0.0, w - 1.0).round(), (y * h).clamp(0.0, h - 1.0).round());
    let press = |keys: String| json!({"action":"key","text":keys});
    let mut out = vec![];
    for a in actions {
        let kind = a["kind"].as_str().unwrap_or_default();
        let given = point(a, "point");
        let place = given.or(pointer.at);
        let on = |name: &str| {
            let (x, y) = px(place.ok_or_else(|| format!("a {name} without saying where"))?);
            Ok::<_, String>(json!({"action":name,"x":x,"y":y}))
        };
        match kind {
            "click" | "double_click" | "triple_click" | "right_click" | "hover" => out.push(on(kind)?),
            "mouse_down" => out.push(on("hover")?),
            "mouse_up" => {
                let (x, y) = px(pointer.held.ok_or("letting go of a button that isn't down")?);
                let to = px(place.ok_or("letting go without saying where")?);
                out.push(if to == (x, y) { on("click")? } else { json!({"action":"drag","x":x,"y":y,"x2":to.0,"y2":to.1}) });
            }
            "drag" => {
                let mut step = on(kind)?;
                let (x, y) = px(point(a, "end_point").ok_or("a drag without an end")?);
                (step["x2"], step["y2"]) = (x.into(), y.into());
                out.push(step);
            }
            "scroll" => {
                let notches = a["amount"].as_i64().unwrap_or(3).clamp(1, 50);
                let dy = match a["direction"].as_str() {
                    Some("down") => notches * NOTCH,
                    Some("up") => -notches * NOTCH,
                    other => return Err(format!("scrolling {}, which Cube can't do yet", other.unwrap_or("nowhere"))),
                };
                let (x, y) = px(place.unwrap_or((0.5, 0.5)));
                out.push(json!({"action":"scroll","x":x,"y":y,"dy":dy}));
            }
            "type" => {
                let text = a["text"].as_str().unwrap_or_default();
                if given.is_some() {
                    out.push(on("click")?);
                }
                if a["clear"] == true {
                    out.push(press(if cfg!(target_os = "macos") { "cmd+a" } else { "ctrl+a" }.into()));
                }
                if !text.is_empty() {
                    out.push(json!({"action":"type_text","text":text}));
                }
                if a["enter"] == true && !text.ends_with(['\n', '\r']) {
                    out.push(press("return".into()));
                }
            }
            "key" | "hotkey" => {
                let keys: Vec<String> = match a["keys"].as_array().filter(|k| !k.is_empty()) {
                    Some(keys) => keys.iter().filter_map(Value::as_str).map(key).collect(),
                    None => a["key"].as_str().into_iter().map(key).collect(),
                };
                if keys.is_empty() {
                    return Err("a key without saying which".into());
                }
                let times = a["repeat"].as_u64().unwrap_or(1).clamp(1, STEPS as u64);
                out.extend((0..times).map(|_| press(keys.join("+"))));
            }
            "wait" => out.push(json!({"action":"wait","seconds":a["duration_ms"].as_f64().map_or(1.0, |ms| (ms / 1000.0).clamp(0.2, 5.0))})),
            "screenshot" => {}
            other => return Err(format!("“{other}”, which Cube can't do")),
        }
        pointer.follow(a);
    }
    // What is left over shows on the next screenshot.
    out.truncate(STEPS);
    Ok(out)
}

/// The reply as a call to `computer`, or as words once the task is over.
pub(crate) fn reply(v: &Value, size: (u64, u64), pointer: Pointer) -> Result<ToolCall, String> {
    let plan = &v["plan"];
    if v["status"] != "ok" || !plan.is_object() {
        let why = [&v["error_message"], &v["failure_kind"]].into_iter().find_map(Value::as_str).unwrap_or("it didn't say why");
        return Err(format!("SkyCUA gave no action Cube can use: {why}"));
    }
    let route = if v["route"]["accepted"] == "native" { "native" } else { "fast" };
    let said = plan["raw_text"].as_str().filter(|_| route == "native");
    let thought = said.and_then(|t| t.split_once("</think>")).map_or("", |(t, _)| t.trim_start().trim_start_matches("<think>").trim());
    let mut plan = plan.clone();
    plan["raw_text"] = Value::Null;
    let actions = plan["actions"].as_array().cloned().unwrap_or_default();
    let usage = &v["usage"];
    let mut call = ToolCall {
        prompt_tokens: usage["prompt_tokens"].as_u64().unwrap_or(0),
        output_tokens: usage["decode_tokens"].as_u64().unwrap_or(0),
        reasoning: thought.into(),
        ..Default::default()
    };
    // An end after actions waits for what they do.
    if actions.is_empty() {
        let message = plan["terminal_message"].as_str().unwrap_or("").trim();
        let text = match plan["terminal"].as_str() {
            _ if !message.is_empty() => message,
            Some("finished") => "Done.",
            Some("needs_user") => "I need you for this. Do it on screen or tell me how, then write to go on.",
            Some(_) => "I don’t see a way to do this.",
            None => return Err("SkyCUA gave neither an action nor an end".into()),
        };
        call.text = text.into();
        call.message = json!({"role":"assistant","content":text});
        return Ok(call);
    }
    let steps = steps(&actions, size, pointer).map_err(|what| format!("SkyCUA asked for {what}"))?;
    let note = match (route, v["route"]["reason"].as_str()) {
        ("fast", _) if v["route"]["fallback"] == true => {
            let why = v["failure_kind"].as_str().unwrap_or("no reason given");
            format!("Fast step, as the slow one failed ({})", why.replace('_', " "))
        }
        ("fast", _) => "Fast step".into(),
        (_, Some(why)) => format!("Slow step ({})", why.replace('_', " ")),
        _ => "Slow step".into(),
    };
    call.name = "computer".into();
    call.args = json!({"note":note,"steps":steps});
    call.message = json!({"role":"assistant","content":""});
    call.message[KEPT] = json!({"route":route,"plan":plan,"said":said});
    Ok(call)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As much of a JPEG as `jpeg_size` reads, with `tag` to tell it apart.
    fn shot(tag: u8) -> Vec<u8> {
        vec![0xFF, 0xD8, 0xFF, 0xC0, 0, 11, 8, 0, 200, 1, 0x90, tag, 0, 0]
    }

    fn act(actions: Value) -> Value {
        json!({"status":"ok","route":{"accepted":"fast"},"plan":{"actions":actions,"terminal":null}})
    }

    fn done_by(actions: Value) -> Value {
        reply(&act(actions), (400, 200), Pointer::default()).unwrap().message[KEPT].clone()
    }

    fn steps_of(actions: Value) -> Value {
        reply(&act(actions), (400, 200), Pointer { at: Some((0.5, 0.25)), held: None }).unwrap().args["steps"].clone()
    }

    #[test]
    fn actions_become_steps() {
        assert_eq!(steps_of(json!([{"kind":"click","point":[0.25, 1.0]}])), json!([{"action":"click","x":100.0,"y":199.0}]));
        assert_eq!(steps_of(json!([{"kind":"drag","point":[0.0, 0.5],"end_point":[0.5, 0.5]}])), json!([{"action":"drag","x":0.0,"y":100.0,"x2":200.0,"y2":100.0}]));
        assert_eq!(steps_of(json!([{"kind":"hotkey","keys":["Control","Shift","t"]}])), json!([{"action":"key","text":"ctrl+shift+t"}]));
        assert_eq!(steps_of(json!([{"kind":"key","key":"ArrowDown","repeat":40}])).as_array().unwrap().len(), STEPS);
        assert_eq!(steps_of(json!([{"kind":"key","key":"Delete"}])), json!([{"action":"key","text":"forwarddelete"}]));
        // Without a place of its own it goes where the pointer is.
        assert_eq!(steps_of(json!([{"kind":"scroll","direction":"up","amount":2}])), json!([{"action":"scroll","x":200.0,"y":50.0,"dy":-200}]));
        let typed = steps_of(json!([{"kind":"type","text":"a","clear":true,"enter":true,"point":[0.5, 0.5]}]));
        let names: Vec<_> = typed.as_array().unwrap().iter().map(|s| s["action"].as_str().unwrap()).collect();
        assert_eq!(names, ["click", "key", "type_text", "key"]);
        // The line break at its end is the Enter.
        assert_eq!(steps_of(json!([{"kind":"type","text":"a\n","enter":true}])).as_array().unwrap().len(), 1);
        for cant in [json!([{"kind":"scroll","direction":"left"}]), json!([{"kind":"middle_click","point":[0.5, 0.5]}])] {
            assert!(reply(&act(cant), (400, 200), Pointer::default()).unwrap_err().contains("Cube can't do"));
        }
    }

    /// Pressing and letting go are a drag once both are known, also when they
    /// come in two replies.
    #[test]
    fn a_held_button_is_a_drag_once_let_go() {
        let (down, up) = (json!({"kind":"mouse_down","point":[0.0, 0.5]}), json!({"kind":"mouse_up","point":[0.5, 0.5]}));
        let drag = json!({"action":"drag","x":0.0,"y":100.0,"x2":200.0,"y2":100.0});
        assert_eq!(steps_of(json!([down, up])), json!([{"action":"hover","x":0.0,"y":100.0}, drag]));
        let a = shot(1);
        let before = done_by(json!([down]));
        let held = Pointer::after(&[Done { kept: &before, jpeg: Some(&a), changed: true }]);
        assert_eq!(reply(&act(json!([up])), (400, 200), held).unwrap().args["steps"], json!([drag]));
        // Let go where it was pressed.
        assert_eq!(reply(&act(json!([{"kind":"mouse_up"}])), (400, 200), held).unwrap().args["steps"][0]["action"], "click");
        assert!(reply(&act(json!([up])), (400, 200), Pointer::default()).is_err());
    }

    #[test]
    fn an_end_is_words() {
        let end = |terminal: &str, message: &str| {
            let v = json!({"status":"ok","route":{"accepted":"native"},"plan":{"actions":[],"terminal":terminal,"terminal_message":message,"raw_text":"<think>\nall there</think>x"}});
            let r = reply(&v, (400, 200), Pointer::default()).unwrap();
            assert!(r.is_words() && r.reasoning == "all there");
            r.text
        };
        assert_eq!(end("finished", ""), "Done.");
        assert_eq!(end("needs_user", "What is the code?"), "What is the code?");
        assert!(reply(&json!({"status":"error","failure_kind":"timeout","plan":{}}), (400, 200), Pointer::default()).unwrap_err().ends_with("timeout"));
        assert!(reply(&act(json!([])), (400, 200), Pointer::default()).is_err());
    }

    #[test]
    fn a_request_has_what_was_done_and_its_screens() {
        let (a, b, now) = (shot(1), shot(2), shot(3));
        let click = done_by(json!([{"kind":"click","point":[0.5, 0.5]}]));
        let typed = done_by(json!([{"kind":"type","text":"x"}]));
        // All that was done, but only the last screenshot.
        let done = [(&typed, None), (&click, Some(&a[..])), (&typed, Some(&b[..]))].map(|(kept, jpeg)| Done { kept, jpeg, changed: true });
        let r = request("t", &done, &now, 3, "s", &Map::new()).unwrap();
        assert_eq!((r["history"].as_array().unwrap().len(), r["history_frames"].as_array().unwrap().len()), (3, 1));
        assert!(["done", "fail"].iter().all(|end| r["capabilities"].as_array().unwrap().contains(&json!(end))));
        assert_eq!((&r["observation"]["width"], &r["observation"]["height"]), (&json!(400), &json!(200)));
        assert_eq!((&r["routing"]["stall_detected"], &r["routing"]["verify_before_finish"]), (&json!(false), &json!(false)));
        assert_eq!(Pointer::after(&done).at, Some((0.5, 0.5)));
        assert!(request("t", &done, b"not a picture", 3, "s", &Map::new()).is_none());
    }

    /// Enter in a field that ignores it: the third time isn't offered.
    #[test]
    fn what_does_nothing_is_not_offered_again() {
        let a = shot(1);
        let (enter, tab) = (done_by(json!([{"kind":"key","key":"Enter"}])), done_by(json!([{"kind":"key","key":"Tab"}])));
        let (click, wait) = (done_by(json!([{"kind":"click","point":[0.5, 0.5]}])), done_by(json!([{"kind":"wait"}])));
        let did = |kept, changed| Done { kept, jpeg: Some(&a[..]), changed };
        let offers = |done: &[Done], new: usize| {
            let r = request("t", done, &a, new, "s", &Map::new()).unwrap();
            assert!(r["capabilities"].as_array().unwrap().contains(&json!("click")));
            r["capabilities"].as_array().unwrap().contains(&json!("key"))
        };
        assert!(!offers(&[did(&enter, false), did(&enter, false)], 2));
        // Another key, one that did something, and from before the user wrote.
        assert!(offers(&[did(&tab, false), did(&enter, false)], 2) && offers(&[did(&enter, true), did(&enter, false)], 2));
        assert!(offers(&[did(&enter, false), did(&enter, false)], 1) && offers(&[did(&click, false), did(&click, false)], 2));
        assert_eq!(stuck(&[did(&click, true), did(&enter, false), did(&wait, false), did(&click, false)]), 2);
        assert_eq!(stuck(&[did(&enter, false), did(&click, true), did(&wait, false)]), 0);
    }

    #[test]
    fn going_nowhere_is_told() {
        let (a, now) = (shot(1), shot(3));
        let near = done_by(json!([{"kind":"click","point":[0.51, 0.5]}]));
        let click = done_by(json!([{"kind":"click","point":[0.5, 0.5]}]));
        let routing = |done: &[Done], jpeg: &[u8], new: usize| request("t", done, jpeg, new, "s", &Map::new()).unwrap()["routing"].clone();
        // The same click again, though the screen changed.
        let did = |kept, changed| Done { kept, jpeg: Some(&a[..]), changed };
        let r = routing(&[did(&near, true), did(&click, true)], &now, 2);
        assert_eq!((&r["repeat_action_count"], &r["same_frame_count"], &r["stall_count"]), (&json!(1), &json!(0), &json!(1)));
        // Nothing changed.
        let r = routing(&[did(&click, false)], &now, 1);
        assert_eq!((&r["same_frame_count"], &r["stall_detected"], &r["verify_before_finish"]), (&json!(1), &json!(true), &json!(false)));
        // The user wrote since.
        let r = routing(&[did(&click, false)], &now, 0);
        assert_eq!((&r["same_frame_count"], &r["stall_detected"], &r["verify_before_finish"]), (&json!(0), &json!(false), &json!(true)));
        // The same three steps over again, on screens that change.
        let round = [click.clone(), done_by(json!([{"kind":"type","text":"x"}])), done_by(json!([{"kind":"key","key":"Enter"}]))];
        let shots: Vec<_> = (10..16).map(shot).collect();
        let steps: Vec<_> = shots.iter().enumerate().map(|(i, s)| Done { kept: &round[i % 3], jpeg: Some(s), changed: true }).collect();
        assert_eq!((&routing(&steps[1..], &a, 5)["stall_count"], &routing(&steps, &a, 6)["stall_count"]), (&json!(0), &json!(1)));
        // Your own fields add to Cube's.
        let extra = json!({"mode":"skycua_dual","routing":{"verify_before_finish":true}});
        let r = request("t", &[], &a, 0, "s", extra.as_object().unwrap()).unwrap();
        assert_eq!((&r["mode"], &r["routing"]["verify_before_finish"], &r["routing"]["stall_count"]), (&json!("skycua_dual"), &json!(true), &json!(0)));
    }
}
