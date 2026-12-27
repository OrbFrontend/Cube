//! Cube's messages as one `View`: all a page needs to draw a pet. The
//! protocol is in Cube's `examples/README.md`.

use serde::Serialize;
use serde_json::{Value, json};

/// The protocol this pet was written for.
pub const PROTOCOL: u64 = 1;

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct View {
    /// What to draw: offline, resting, watching, thinking, acting or asking.
    pub pose: &'static str,
    /// Why, when Cube says: "Excluded app in front", the open question.
    pub detail: Option<String>,
    /// What the pet says. Text, never HTML: the model wrote it.
    pub bubble: Option<String>,
    /// The last thing Cube said to the user since the pet connected, a
    /// question included. It stays when the bubble goes.
    pub reply: Option<Reply>,
    pub buttons: Vec<Button>,
    /// What typed text is sent as: "say", or "reply" to an open question.
    pub typing: &'static str,
    /// Paused by the user, until they resume.
    pub paused: bool,
    /// Cube is clicking: the whole window lets clicks through.
    pub click_through: bool,
    /// Cube's last `status`, whole, for what isn't above (the voice, the spend).
    pub status: Value,
}

/// Something Cube said. A new `seq` is something new to say aloud, even if
/// the text is the same.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Reply {
    pub seq: u64,
    pub text: String,
    /// The words of `text`, which can be Markdown, for a voice to say. Empty
    /// if there are none.
    pub spoken: String,
    /// One of the pet's expressions, if the model picked one.
    pub expression: Option<String>,
}

/// A button, and the line it sends to Cube.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Button {
    pub label: String,
    pub send: Value,
}

impl Default for View {
    fn default() -> Self {
        View { pose: "offline", detail: None, bubble: None, reply: None, buttons: vec![], typing: "say", paused: false, click_through: false, status: Value::Null }
    }
}

#[derive(Default)]
pub struct Fold {
    pub view: View,
    /// `welcome` came: log entries from here on are news. The ones before it
    /// are the last 100, sent to every new app.
    greeted: bool,
    /// Cube's last message, until it is dismissed or something is asked.
    said: Option<String>,
}

impl Fold {
    pub fn connected(&self) -> bool {
        !self.view.status.is_null()
    }

    /// The connection ended, for this reason if it is worth saying.
    pub fn offline(&mut self, why: Option<String>) {
        *self = Fold { view: View { bubble: why, ..View::default() }, ..Fold::default() };
    }

    pub fn dismiss(&mut self) {
        self.said = None;
        self.draw();
    }

    /// Take one line from Cube. Err: this pet can't talk to it.
    pub fn take(&mut self, v: &Value) -> Result<(), String> {
        if let Some(p) = v["protocol"].as_u64().filter(|p| *p != PROTOCOL) {
            return Err(format!("Cube speaks protocol {p} and this pet speaks {PROTOCOL}: one of them needs an update"));
        }
        let text = v["text"].as_str();
        if v["type"] == "log" && v["kind"] == "reply" && self.greeted {
            self.view.reply = Some(Reply {
                seq: v["seq"].as_u64().unwrap_or_default(),
                text: text.unwrap_or_default().into(),
                // An older Cube sends only the text.
                spoken: v["spoken"].as_str().or(text).unwrap_or_default().into(),
                expression: v["expression"].as_str().map(String::from),
            });
        }
        match v["type"].as_str().unwrap_or_default() {
            "status" => self.view.status = v.clone(),
            "welcome" => self.greeted = true,
            // A question is logged as a reply too: it has its own bubble.
            "log" if self.greeted && matches!(v["kind"].as_str(), Some("reply" | "error")) => {
                if self.question() != text {
                    self.said = text.map(String::from);
                }
            }
            // Cube couldn't use a line this pet sent.
            "error" => self.said = text.map(String::from),
            _ => return Ok(()),
        }
        self.draw();
        Ok(())
    }

    fn question(&self) -> Option<&str> {
        let s = &self.view.status;
        if s["state"] == "question" { s["detail"].as_str() } else { None }
    }

    fn draw(&mut self) {
        let s = &self.view.status;
        if s.is_null() {
            self.view.bubble = None;
            return;
        }
        let state = s["state"].as_str().unwrap_or_default();
        let pose = match state {
            "starting" | "unavailable" => "offline",
            "paused" | "pausing" | "held" | "yielding" | "waiting_for_app" | "ready" | "ended" => "resting",
            "looking" | "thinking" => "thinking",
            "acting" | "running" => "acting",
            "approval" | "question" => "asking",
            // "watching", "resuming", and any state newer than this pet.
            _ => "watching",
        };
        let detail = s["detail"].as_str().map(String::from);
        let approval = &s["approval"];
        let (asked, buttons) = if let Some(choices) = approval["choices"].as_array() {
            let button = |c: &Value| Button {
                label: c["label"].as_str().unwrap_or_default().into(),
                send: json!({"type": "answer", "id": approval["id"], "choice": c["key"]}),
            };
            (approval["question"].as_str().map(String::from), choices.iter().map(button).collect())
        } else if state == "question" {
            (detail.clone(), vec![Button { label: "Dismiss".into(), send: json!({"type": "reply", "text": ""}) }])
        } else {
            (None, vec![])
        };
        if asked.is_some() {
            // Not again once the question has closed.
            self.said = None;
        }
        self.view = View {
            pose,
            bubble: asked.or_else(|| self.said.clone()).or_else(|| detail.clone().filter(|_| state == "unavailable")),
            reply: self.view.reply.take(),
            detail,
            buttons,
            typing: if state == "question" { "reply" } else { "say" },
            paused: matches!(state, "paused" | "pausing"),
            click_through: state == "acting",
            status: self.view.status.take(),
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(state: &str, detail: Value, approval: Value) -> Value {
        json!({"type": "status", "protocol": 1, "state": state, "detail": detail, "approval": approval})
    }

    fn log(kind: &str, text: &str) -> Value {
        json!({"type": "log", "seq": 1, "kind": kind, "text": text})
    }

    fn after(lines: &[Value]) -> Fold {
        let mut f = Fold::default();
        lines.iter().for_each(|l| f.take(l).unwrap());
        f
    }

    #[test]
    fn old_replies_stay_quiet_and_new_ones_speak() {
        let watching = status("watching", Value::Null, Value::Null);
        let mut f = after(&[watching.clone(), log("reply", "old"), json!({"type": "welcome", "protocol": 1, "id": 1})]);
        assert_eq!((f.view.pose, f.view.bubble.as_deref()), ("watching", None));
        f.take(&status("ready", "Cube doesn’t have the screen".into(), Value::Null)).unwrap();
        assert_eq!(f.view.pose, "resting", "it doesn't see the screen");
        f.take(&log("look", "not for the bubble")).unwrap();
        f.take(&log("reply", "new")).unwrap();
        f.take(&watching).unwrap();
        assert_eq!(f.view.bubble.as_deref(), Some("new"), "a status leaves it");
        f.dismiss();
        assert_eq!(f.view.bubble, None);
    }

    /// What a voice says: each reply since the pet connected, once, whatever
    /// the bubble shows.
    #[test]
    fn each_reply_is_new_to_a_voice() {
        let line = |seq: u64, kind: &str, text: &str| json!({"type": "log", "seq": seq, "kind": kind, "text": text});
        let watching = status("watching", Value::Null, Value::Null);
        let mut f = after(&[watching.clone(), line(1, "reply", "old"), json!({"type": "welcome", "protocol": 1, "id": 1})]);
        assert_eq!(f.view.reply, None, "said before the pet came");
        let mut happy = line(2, "reply", "**Done.**");
        happy["expression"] = json!("happy");
        happy["spoken"] = json!("Done.");
        f.take(&happy).unwrap();
        assert_eq!(f.view.reply, Some(Reply { seq: 2, text: "**Done.**".into(), spoken: "Done.".into(), expression: Some("happy".into()) }));
        f.dismiss();
        f.take(&watching).unwrap();
        f.take(&line(3, "error", "no")).unwrap();
        assert_eq!(f.view.reply.as_ref().map(|r| r.seq), Some(2), "not said again, and an error isn't Cube talking");
        f.take(&line(4, "reply", "Done.")).unwrap();
        assert_eq!(f.view.reply.as_ref().map(|r| (r.seq, r.expression.clone())), Some((4, None)), "the same words are said again");
        assert_eq!(f.view.reply.as_ref().map(|r| r.spoken.as_str()), Some("Done."), "from a Cube that sends no words to say");
        f.take(&status("question", json!("Which app?"), Value::Null)).unwrap();
        f.take(&line(5, "reply", "Which app?")).unwrap();
        assert_eq!(f.view.reply.as_ref().map(|r| r.text.as_str()), Some("Which app?"), "questions too");
        f.offline(None);
        assert_eq!(f.view.reply, None);
    }

    #[test]
    fn an_approval_has_a_button_for_each_choice() {
        let approval = json!({"id": 4, "scope": "shell", "question": "Run ls?", "choices": [{"key": "y", "label": "Allow once"}, {"key": "n", "label": "Decline"}]});
        let f = after(&[status("approval", Value::Null, approval)]);
        assert_eq!((f.view.pose, f.view.bubble.as_deref(), f.view.click_through), ("asking", Some("Run ls?"), false));
        assert_eq!(f.view.buttons[1], Button { label: "Decline".into(), send: json!({"type": "answer", "id": 4, "choice": "n"}) });
    }

    #[test]
    fn a_question_is_shown_once_and_takes_typed_text() {
        let welcome = json!({"type": "welcome", "protocol": 1, "id": 1});
        let mut f = after(&[
            status("watching", Value::Null, Value::Null),
            welcome,
            log("reply", "before"),
            status("question", json!("Which app?"), Value::Null),
            log("reply", "Which app?"),
        ]);
        assert_eq!((f.view.bubble.as_deref(), f.view.typing), (Some("Which app?"), "reply"));
        f.take(&status("acting", Value::Null, Value::Null)).unwrap();
        assert_eq!((f.view.bubble.as_deref(), f.view.typing), (None, "say"), "neither it nor the reply before it comes back");
        assert!(f.view.click_through);
    }

    /// Only desktop actions click: during a shell command the pet still can be.
    #[test]
    fn a_shell_command_leaves_the_pet_clickable() {
        let f = after(&[status("running", json!("cargo test"), Value::Null)]);
        assert_eq!((f.view.pose, f.view.click_through), ("acting", false));
    }

    #[test]
    fn unknown_states_and_protocols() {
        let mut f = after(&[status("dreaming", Value::Null, Value::Null)]);
        assert_eq!(f.view.pose, "watching");
        assert!(f.take(&json!({"type": "status", "protocol": 2, "state": "watching"})).is_err());
        f.offline(Some("why".into()));
        assert_eq!((f.view.pose, f.view.bubble.as_deref(), f.connected()), ("offline", Some("why"), false));
    }
}
