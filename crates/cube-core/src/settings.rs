//! Cube's own settings, for the model to read and change as the user asks, and
//! skills for it to write. The frontends keep the settings (`Keeper`), so a
//! change counts for all of them at once, as one made in the TUI does.
//!
//! Every change asks the user, in YOLO mode too, and shows what was and what
//! will be: it outlasts the session, and can change what else asks. Reading
//! asks nothing. The model never reads a key, only which endpoints have one.
//! One that the user pasted is a variable to it (`secrets`), and here stands
//! for the key.

use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::config::{Config, KEYS, TOOLS};
use crate::secrets;
use crate::security::{BUILTIN, REDACTED};
use crate::skills::{self, Library, Mode, Skill};
use crate::tools::visible;

/// The tool, also in `config::TOOLS`.
pub const NAME: &str = "settings";

/// What Cube notes for itself among the settings.
const INTERNAL: &str = "shipped_skills";

/// Who keeps the settings for every frontend (`cube_host::Settings`).
pub trait Keeper: Send + Sync {
    /// As they are now.
    fn now(&self) -> Result<Config, String>;
    /// Change them, from what they are by then, save them and have the engine
    /// take them. Some: why they couldn't be saved. They count until Cube quits.
    fn change(&self, to: &dyn Fn(&Config) -> Result<Config, String>) -> Result<Option<String>, String>;
}

/// How a call ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum How {
    Read,
    Changed,
    /// The user said no, or nothing.
    Declined,
    /// Nothing changed, and why is in the text.
    Failed,
}

/// What came of a call.
#[derive(Debug)]
pub(crate) struct Done {
    pub how: How,
    /// For the activity log.
    pub log: String,
    /// For the model.
    pub text: String,
}

impl Done {
    fn new(how: How, log: impl Into<String>, text: impl Into<String>) -> Self {
        Self { how, log: log.into(), text: text.into() }
    }

    fn declined(what: &str) -> Self {
        Self::new(How::Declined, format!("{what} → skipped"), "Not changed: the user declined. Don't ask for it again unless they bring it up.")
    }
}

pub(crate) fn schema() -> Value {
    json!({"type":"function","function":{"name":NAME,
        "description":"Read or change Cube's settings, or save a skill, when the user asks. Pass {} to read the settings and list skills. The user approves every change.",
        "parameters":{"type":"object","properties":{
            "change":{"type":"object","description":"Only what should change, with the names and nesting you read. null restores a default."},
            "skill":{"type":"object","required":["name"],"description":"Create or change a skill. Pass only its name to read it.","properties":{
                "name":{"type":"string","minLength":1},
                "description":{"type":"string","description":"When to use it. Be specific about the task."},
                "instructions":{"type":"string","description":"The whole instructions in Markdown."},
                "mode":{"type":"string","enum":["off","when_needed","always"],"description":"A new skill is when_needed unless you say otherwise."}}}}}}})
}

/// Do what the call says. `ask` puts a change to the user.
pub(crate) fn run(args: &Value, keeper: &dyn Keeper, library: &Library, ask: &dyn Fn(&str) -> bool) -> Done {
    let ran = match (object(&args["change"]), object(&args["skill"])) {
        (Ok(None), Ok(None)) => keeper.now().map(|cfg| Done::new(How::Read, "Read Cube’s settings", listed(&cfg, library))),
        (Ok(Some(change)), Ok(None)) => change_settings(&change, keeper, library, ask),
        (Ok(None), Ok(Some(skill))) => on_skill(&skill, keeper, library, ask),
        (Ok(_), Ok(_)) => Err("pass either change or skill, one in each call".into()),
        (Err(()), _) => Err("change must be an object".into()),
        (_, Err(())) => Err("skill must be an object".into()),
    };
    ran.unwrap_or_else(|why| Done::new(How::Failed, format!("Settings not changed: {why}"), format!("Not changed: {why}")))
}

/// An argument that is an object, also as models write one in a string. None:
/// it isn't there or empty.
fn object(v: &Value) -> Result<Option<Map<String, Value>>, ()> {
    match v {
        Value::Null => Ok(None),
        Value::Object(o) => Ok((!o.is_empty()).then(|| o.clone())),
        Value::String(s) if s.trim().is_empty() => Ok(None),
        Value::String(s) => match serde_json::from_str(s) {
            Ok(Value::Object(o)) => Ok((!o.is_empty()).then_some(o)),
            _ => Err(()),
        },
        _ => Err(()),
    }
}

/// The settings for the model: no key, and for each tool, rule and skill
/// what it is now, also where that is the default.
fn plain(cfg: &Config) -> Value {
    let mut all = cfg.without_keys();
    if let Value::Object(o) = &mut all {
        o.remove(INTERNAL);
    }
    all["tools"] = TOOLS.iter().map(|(name, _)| (name.to_string(), json!(cfg.tool_on(name)))).collect::<Map<_, _>>().into();
    all["security"] = BUILTIN.iter().map(|b| (b.id.to_string(), json!(cfg.security.get(b.id).copied().unwrap_or_default()))).collect::<Map<_, _>>().into();
    all
}

fn listed(cfg: &Config, library: &Library) -> String {
    let (skills, unusable) = library.read();
    let mut all = plain(cfg);
    all["skills"] = skills.iter().map(|s| (s.name.clone(), json!(cfg.skill_mode(&s.name)))).collect::<Map<_, _>>().into();
    let mut lines: Vec<String> = all.as_object().into_iter().flatten().map(|(name, v)| format!("{name}: {v}")).collect();
    let keys: Vec<&str> = cfg.api_keys.iter().filter(|(_, k)| !k.trim().is_empty()).map(|(e, _)| &**e).collect();
    lines.push(format!("\nIn use: {} at {}", cfg.model(), cfg.endpoint()));
    lines.push(format!("API keys saved for: {}", if keys.is_empty() { "none".into() } else { keys.join(", ") }));
    lines.extend(unusable.iter().map(|why| format!("Skill that can't be used: {why}")));
    lines.join("\n")
}

/// Put the keys in `value` that hidden secrets stand for, where a setting
/// holds `keys`. Err: it has a secret elsewhere, or what a rule left of a text.
fn fill(value: &mut Value, keys: bool) -> Result<(), String> {
    match value {
        Value::String(s) => {
            if keys && let Some(key) = secrets::value_of(s)? {
                *s = key;
                return Ok(());
            }
            whole(s)
        }
        Value::Array(all) => all.iter_mut().try_for_each(|v| fill(v, keys)),
        Value::Object(all) => all.iter_mut().try_for_each(|(name, v)| whole(name).and_then(|()| fill(v, keys))),
        _ => Ok(()),
    }
}

/// Whether a text is one to save: what the model has in place of another isn't.
fn whole(text: &str) -> Result<(), String> {
    if text.contains(REDACTED) {
        return Err(format!("it has {REDACTED} where a security rule hid text, which would be lost. The user can edit this in Settings"));
    }
    match secrets::named(text)?.first() {
        Some(s) => Err(format!("it has ${}, which only an API key setting can use. Leave it out", s.name)),
        None => Ok(()),
    }
}

/// The settings `now` with `change`, if Cube can go on with them.
fn changed(now: &Config, change: &Value, skills: &[Skill]) -> Result<Config, String> {
    let to = now.changed_by(change)?;
    if to.skills != now.skills && let Some(why) = skills::refused(now, &to, skills) {
        return Err(why);
    }
    match to.not_ready() {
        Some(why) if now.not_ready().is_none() => Err(format!("Cube couldn't go on with that. {why}")),
        _ => Ok(to),
    }
}

fn change_settings(change: &Map<String, Value>, keeper: &dyn Keeper, library: &Library, ask: &dyn Fn(&str) -> bool) -> Result<Done, String> {
    if change.contains_key(INTERNAL) {
        return Err(format!("there is no setting {INTERNAL:?}"));
    }
    let mut change = change.clone();
    for (name, v) in &mut change {
        whole(name)?;
        fill(v, KEYS.contains(&name.as_str())).map_err(|e| format!("{name}: {e}"))?;
    }
    let (change, skills) = (Value::Object(change), library.read().0);
    // With what any change tidies up, which isn't this one's doing.
    let now = keeper.now()?.changed_by(&json!({}))?;
    let to = changed(&now, &change, &skills)?;
    let lines = differences(&now, &to);
    if lines.is_empty() {
        return Ok(Done::new(How::Read, "Settings already as asked", "Nothing to change: the settings already say that."));
    }
    let mut question = format!("Change Cube’s settings?\n{}", lines.join("\n"));
    if to.yolo && !now.yolo {
        question += &format!("\n\nYOLO mode: {}", crate::os::YOLO_HELP);
    }
    if !ask(&question) {
        return Ok(Done::declined("Changing settings"));
    }
    // From what they are now: you may have changed others meanwhile.
    let unsaved = keeper.change(&|now| changed(now, &change, &skills))?;
    Ok(Done::new(How::Changed, format!("Changed settings: {}", lines.join("; ")), format!("Changed:\n{}{}", lines.join("\n"), not_kept(unsaved))))
}

fn not_kept(unsaved: Option<String>) -> String {
    unsaved.map(|e| format!("\nThis holds only until Cube quits, as the settings couldn't be saved: {e}")).unwrap_or_default()
}

/// Each setting that differs, on a line of its own: "speak: off → on".
fn differences(was: &Config, to: &Config) -> Vec<String> {
    let mut out = vec![];
    let all = |cfg: &Config| {
        let mut all = plain(cfg);
        // One that isn't there is off.
        all["skills"] = was.skills.keys().chain(to.skills.keys()).map(|name| (name.clone(), json!(cfg.skill_mode(name)))).collect::<Map<_, _>>().into();
        all
    };
    differ("", &all(was), &all(to), &mut out);
    let set = |key: Option<&String>| key.filter(|k| !k.trim().is_empty()).cloned();
    let mut key = |of: String, was: Option<String>, to: Option<String>| match (was, to) {
        (None, Some(_)) => out.push(format!("{of}: saved")),
        (Some(_), None) => out.push(format!("{of}: removed")),
        (Some(a), Some(b)) if a != b => out.push(format!("{of}: replaced")),
        _ => {}
    };
    let mut endpoints: Vec<&String> = was.api_keys.keys().chain(to.api_keys.keys()).collect();
    endpoints.sort();
    endpoints.dedup();
    for e in endpoints {
        key(format!("API key for {}", on_one_line(e)), set(was.api_keys.get(e)), set(to.api_keys.get(e)));
    }
    key("Speech API key".into(), set(Some(&was.speech_key)), set(Some(&to.speech_key)));
    out
}

fn differ(at: &str, was: &Value, to: &Value, out: &mut Vec<String>) {
    let none = Map::new();
    let sides = match (was, to) {
        (Value::Object(a), Value::Object(b)) => Some((a, b)),
        (Value::Object(a), Value::Null) => Some((a, &none)),
        (Value::Null, Value::Object(b)) => Some((&none, b)),
        _ => None,
    };
    if let Some((a, b)) = sides {
        let mut names: Vec<&String> = a.keys().chain(b.keys()).collect();
        names.sort();
        names.dedup();
        for name in names {
            let shown = on_one_line(name);
            let under = if at.is_empty() { shown } else { format!("{at} › {shown}") };
            differ(&under, a.get(name).unwrap_or(&Value::Null), b.get(name).unwrap_or(&Value::Null), out);
        }
    } else if let (Value::Array(a), Value::Array(b)) = (was, to) {
        let less = a.iter().filter(|v| !b.contains(v)).map(|v| format!("{at}: removed {}", said(v)));
        let more = b.iter().filter(|v| !a.contains(v)).map(|v| format!("{at}: added {}", said(v)));
        let before = out.len();
        out.extend(less.chain(more));
        // The same ones in another order, or another number of times.
        if a != b && out.len() == before {
            out.push(format!("{at}: {} → {}", said(was), said(to)));
        }
    } else if was != to {
        out.push(format!("{at}: {} → {}", said(was), said(to)));
    }
}

/// A value as the user reads it, on one line: nothing in it can pass for a
/// line of Cube's.
fn said(v: &Value) -> String {
    match v {
        Value::Null => "not set".into(),
        Value::Bool(on) => if *on { "on" } else { "off" }.into(),
        Value::String(s) if s.is_empty() => "empty".into(),
        Value::String(s) => on_one_line(s),
        other => on_one_line(&other.to_string()),
    }
}

fn on_one_line(s: &str) -> String {
    visible(s).replace('\n', "\\n")
}

/// Read a skill, or write one.
fn on_skill(args: &Map<String, Value>, keeper: &dyn Keeper, library: &Library, ask: &dyn Fn(&str) -> bool) -> Result<Done, String> {
    let text = |k: &str| args.get(k).and_then(Value::as_str).filter(|t| !t.trim().is_empty());
    let typed = text("name").ok_or("a skill needs a name")?.trim();
    let mode = match args.get("mode") {
        None | Some(Value::Null) => None,
        Some(m) => Some(Mode::deserialize(m).map_err(|_| "mode must be off, when_needed or always")?),
    };
    let (all, cfg) = (library.read().0, keeper.now()?);
    let as_saved = skills::plain_name(typed);
    let old = all.iter().find(|s| s.name == typed).or_else(|| all.iter().find(|s| Some(&s.name) == as_saved.as_ref()));
    let (description, instructions) = (text("description"), text("instructions"));
    if let (None, None, Some(s)) = (description, instructions, old) {
        return match mode {
            None => Ok(Done::new(How::Read, format!("Read skill {}", s.name), format!("name: {}\nmode: {}\ndescription: {}\ninstructions:\n{}", s.name, cfg.skill_mode(&s.name).label(), s.description, s.text))),
            Some(mode) => change_settings(&Map::from_iter([("skills".to_string(), json!({ (s.name.clone()): mode }))]), keeper, library, ask),
        };
    }
    if old.is_none() && (description.is_none() || instructions.is_none()) {
        return Err(format!("there is no skill {typed:?}. A new one needs a description and instructions"));
    }
    for t in [Some(typed), description, instructions].into_iter().flatten() {
        whole(t)?;
        if t.contains('\0') {
            return Err("a skill is plain text".into());
        }
    }
    let was = old.map(|s| cfg.skill_mode(&s.name));
    let mode = mode.or(was).unwrap_or(Mode::Needed);
    let instructions = instructions.unwrap_or_else(|| old.map_or("", |s| &s.text));
    if mode == Mode::Always && instructions.trim().len() > skills::MOST_ALWAYS {
        return Err(format!("instructions for mode always can have up to {} kB. Shorten them or use when_needed", skills::MOST_ALWAYS / 1024));
    }
    let draft = library.draft(old, old.map_or(typed, |s| &s.name), description.unwrap_or_else(|| old.map_or("", |s| &s.description)), instructions)?;
    let name = draft.name.clone();
    if draft.before.as_ref() == Some(&draft.after) && was == Some(mode) {
        return Ok(Done::new(How::Read, format!("Skill {name} already as asked"), "Nothing to change: the skill already says that."));
    }
    let head = if old.is_some() { "Change this skill?" } else { "Create this skill?" };
    let modes = match was {
        Some(was) if was != mode => format!("{} → {}", was.label(), mode.label()),
        _ => mode.label().into(),
    };
    let change = crate::edit::shown_change(&draft.file(), draft.before.as_ref().map(String::as_bytes), draft.after.as_bytes());
    if !ask(&format!("{head}\n{name} · {modes}\n{}\n\n{change}", mode.describe())) {
        return Ok(Done::declined(&format!("Saving skill {name}")));
    }
    draft.write(library)?;
    let set = keeper.change(&|now| {
        let mut to = now.clone();
        to.set_skill(&name, mode);
        Ok(to)
    });
    let kept = match set {
        Ok(unsaved) => format!(" Mode: {}.{}", mode.label(), not_kept(unsaved)),
        Err(e) => format!(" Its mode couldn't be set: {e}"),
    };
    Ok(Done::new(How::Changed, format!("Saved skill {name} ({})", mode.label()), format!("Saved the skill {name}.{kept}")))
}

#[cfg(test)]
pub(crate) mod tests {
    use std::cell::RefCell;
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::security::{Action, Rule};
    use crate::testing::Temp;

    /// Settings in memory, and each `Config` the engine would have got.
    #[derive(Clone, Default)]
    pub(crate) struct Kept(pub Arc<Mutex<Config>>, pub Arc<Mutex<Vec<Config>>>);

    impl Keeper for Kept {
        fn now(&self) -> Result<Config, String> {
            Ok(self.0.lock().unwrap().clone())
        }
        fn change(&self, to: &dyn Fn(&Config) -> Result<Config, String>) -> Result<Option<String>, String> {
            let mut now = self.0.lock().unwrap();
            let to = to(&now)?;
            if to != *now {
                self.1.lock().unwrap().push(to.clone());
            }
            *now = to;
            Ok(None)
        }
    }

    /// Ready to run, with nothing from this computer's environment.
    fn ready() -> Config {
        let mut c = Config { settings_only: true, endpoint: "http://127.0.0.1:9/v1".into(), ..Config::default() };
        c.set_model(crate::config::Role::Cube, "m");
        c
    }

    fn kept(cfg: Config) -> Kept {
        Kept(Arc::new(Mutex::new(cfg)), Arc::default())
    }

    fn library(name: &str) -> (Temp, Library) {
        let temp = Temp::made(&format!("cube-settings-{name}"));
        let library = Library::at(temp.join("skills"));
        (temp, library)
    }

    fn never(q: &str) -> bool {
        panic!("asked: {q}")
    }

    /// The call with a yes, and what was asked.
    fn yes(args: Value, k: &Kept, l: &Library) -> (Done, String) {
        let asked = RefCell::new(String::new());
        let done = run(&args, k, l, &|q| { asked.replace(q.into()); true });
        (done, asked.into_inner())
    }

    #[test]
    fn a_change_is_shown_and_waits_for_a_yes() {
        let (_t, l) = library("change");
        let k = kept(ready());
        let args = json!({"change": {"speak": true, "budget_per_hour": 2, "tools": {"shell": true}}});
        let no = run(&args, &k, &l, &|_| false);
        assert!(no.how == How::Declined && k.now().unwrap() == ready() && k.1.lock().unwrap().is_empty());
        let (done, asked) = yes(args.clone(), &k, &l);
        assert_eq!(asked, "Change Cube’s settings?\nbudget_per_hour: 0.5 → 2.0\nspeak: off → on\ntools › shell: off → on");
        let now = k.now().unwrap();
        assert!(done.how == How::Changed && now.speak && now.budget_per_hour == 2.0 && now.tool_on("shell") && now.tool_on("computer"));
        // Again, there is nothing to ask about.
        assert_eq!(run(&args, &k, &l, &never).how, How::Read);
        // As models write an object sometimes, and back to the default.
        let (done, _) = yes(json!({"change": "{\"speak\": null}", "skill": {}}), &k, &l);
        assert!(done.how == How::Changed && !k.now().unwrap().speak);
    }

    #[test]
    fn yolo_says_what_it_means_and_asks_when_on() {
        let (_t, l) = library("yolo");
        let k = kept(ready());
        let (_, asked) = yes(json!({"change": {"yolo": true}}), &k, &l);
        assert!(asked.contains("yolo: off → on") && asked.contains(crate::os::YOLO_HELP));
        assert!(k.now().unwrap().yolo);
        assert_eq!(run(&json!({"change": {"speak": true}}), &k, &l, &|_| false).how, How::Declined);
    }

    /// What the user changes while the question is open stays.
    #[test]
    fn changes_made_meanwhile_stay() {
        let (_t, l) = library("meanwhile");
        let k = kept(ready());
        let done = run(&json!({"change": {"speak": true}}), &k, &l, &|_| { k.0.lock().unwrap().notify = false; true });
        let now = k.now().unwrap();
        assert!(done.how == How::Changed && now.speak && !now.notify);
    }

    #[test]
    fn what_cube_cant_have_is_refused_unasked() {
        let (_t, l) = library("refused");
        let k = kept(ready());
        for (args, why) in [
            (json!({"change": {"colour": "red"}}), "there is no setting \"colour\""),
            (json!({"change": {"budget_per_hour": -1}}), "budget_per_hour must be from 0"),
            (json!({"change": {"shipped_skills": {}}}), "there is no setting \"shipped_skills\""),
            (json!({"change": {"skills": {"none": "always"}}}), "unknown skill \"none\""),
            (json!({"change": {"endpoint": cube_llm::route::KNOWN[0].url}}), "Cube couldn't go on with that. No API key"),
            (json!({"change": {"security_rules": [{"name": "x", "pattern": "[redacted]"}]}}), "a security rule hid text"),
            (json!({"change": [1]}), "change must be an object"),
            (json!({"change": {"speak": true}, "skill": {"name": "x"}}), "pass either change or skill"),
            (json!({"skill": {"name": "none"}}), "there is no skill \"none\""),
            (json!({"skill": {"name": "x", "description": "d", "instructions": "i", "mode": "now"}}), "mode must be off"),
        ] {
            let done = run(&args, &k, &l, &never);
            assert!(done.how == How::Failed && done.text.contains(why), "{args}: {}", done.text);
        }
        assert!(k.now().unwrap() == ready() && l.read().0.is_empty());
    }

    /// The model passes a key by the name it has for it, and reads none.
    #[test]
    fn keys_are_set_and_never_shown() {
        let (_t, l) = library("keys");
        let k = kept(ready());
        let key = "ghp_Zk3vQ9xLm2RtY8wBn5HcJ7dFs4GaPe6UoTi1";
        let hidden = crate::secrets::hide(&format!("use {key}")).0;
        let name = hidden.strip_prefix("use ").unwrap();
        assert!(!hidden.contains(key) && name.contains("CUBE_SECRET_"), "{hidden}");
        let url = "https://a.example/v1";
        let (done, asked) = yes(json!({"change": {"api_keys": {url: name}, "speech_key": name}}), &k, &l);
        assert_eq!(asked, "Change Cube’s settings?\nAPI key for https://a.example/v1: saved\nSpeech API key: saved");
        let now = k.now().unwrap();
        assert_eq!((&*now.api_keys[url], &*now.speech_key), (key, key));
        let read = run(&json!({}), &k, &l, &never);
        assert!(read.how == How::Read && read.text.contains("API keys saved for: https://a.example/v1"));
        for d in [&done, &read] {
            assert!(!d.text.contains(key) && !d.log.contains(key));
        }
        // Anywhere else it would stand for nothing once Cube quits.
        for args in [json!({"change": {"speech_url": name}}), json!({"skill": {"name": "x", "description": "d", "instructions": hidden}})] {
            assert!(run(&args, &k, &l, &never).text.contains("only an API key setting can use"));
        }
        let (_, asked) = yes(json!({"change": {"api_keys": {url: null}}}), &k, &l);
        assert!(asked.ends_with("API key for https://a.example/v1: removed") && k.now().unwrap().api_keys.is_empty());
    }

    #[test]
    fn a_question_cant_be_forged() {
        let (_t, l) = library("forged");
        let k = kept(ready());
        let (_, asked) = yes(json!({"change": {"speech_voice": "a\nspeak: off → on\u{202e}"}}), &k, &l);
        assert_eq!(asked, "Change Cube’s settings?\nspeech_voice: alloy → a\\nspeak: off → on\\u{202e}");
        let rule = Rule { name: "mine".into(), pattern: "abc".into(), action: Action::Hold, ..Rule::default() };
        k.0.lock().unwrap().security_rules = vec![rule];
        let (_, asked) = yes(json!({"change": {"security_rules": []}}), &k, &l);
        assert!(asked.contains("security_rules: removed {") && asked.contains("abc"), "{asked}");
    }

    #[test]
    fn a_skill_is_written_once_approved() {
        let (_t, l) = library("skill");
        let k = kept(ready());
        let new = json!({"skill": {"name": "Weekly Report", "description": "Write the weekly report.", "instructions": "1. Read the notes.\n2. Write."}});
        assert!(run(&new, &k, &l, &|_| false).how == How::Declined && l.read().0.is_empty());
        let (done, asked) = yes(new, &k, &l);
        assert!(asked.starts_with("Create this skill?\nweekly-report · When needed\n") && asked.contains("+1. Read the notes.") && asked.contains("+description: Write the weekly report."), "{asked}");
        assert!(done.how == How::Changed && k.now().unwrap().skill_mode("weekly-report") == Mode::Needed);
        // Read, then changed in part: the rest stays.
        let read = run(&json!({"skill": {"name": "weekly-report"}}), &k, &l, &never);
        assert!(read.text.contains("2. Write.") && read.text.contains("mode: When needed"));
        let (_, asked) = yes(json!({"skill": {"name": "weekly-report", "instructions": "1. Read the notes.\n2. Write less.", "mode": "always"}}), &k, &l);
        assert!(asked.starts_with("Change this skill?\nweekly-report · When needed → Always\n") && asked.contains("-2. Write.") && asked.contains("+2. Write less."), "{asked}");
        let all = l.read().0;
        assert_eq!((all.len(), &*all[0].description, &*all[0].text), (1, "Write the weekly report.", "1. Read the notes.\n2. Write less."));
        // Only its mode, which is a setting.
        let (_, asked) = yes(json!({"skill": {"name": "weekly-report", "mode": "off"}}), &k, &l);
        assert_eq!(asked, "Change Cube’s settings?\nskills › weekly-report: always → off");
        let long = json!({"skill": {"name": "weekly-report", "instructions": "x".repeat(skills::MOST_ALWAYS + 1), "mode": "always"}});
        assert!(run(&long, &k, &l, &never).text.contains("up to 8 kB"));
    }

    /// Changed by hand while the question was open, a skill isn't written over.
    #[test]
    fn a_skill_changed_meanwhile_stays() {
        let (_t, l) = library("skill-meanwhile");
        let k = kept(ready());
        l.save(None, "mine", "d", "Old.").unwrap();
        let done = run(&json!({"skill": {"name": "mine", "instructions": "New."}}), &k, &l, &|_| { l.save(l.read().0.first(), "mine", "d", "By hand.").unwrap(); true });
        assert!(done.how == How::Failed && done.text.contains("changed meanwhile"), "{}", done.text);
        assert_eq!(l.read().0[0].text, "By hand.");
    }

    /// The skill that explains the settings names each there is, and no other.
    #[test]
    fn the_skill_knows_every_setting() {
        let text = include_str!("../skills/cube-settings/SKILL.md");
        let list = text.split("## Settings").nth(1).unwrap().split("## Skills").next().unwrap();
        let named: Vec<&str> = list.split('`').skip(1).step_by(2).collect();
        let all = serde_json::to_value(Config::default()).unwrap();
        for name in all.as_object().unwrap().keys().filter(|n| *n != INTERNAL && *n != "skills") {
            assert!(named.contains(&&**name), "{name} is missing");
        }
        for name in list.lines().filter_map(|l| l.strip_prefix("- ")?.split(": ").next()).flat_map(|l| l.split('`').skip(1).step_by(2)) {
            assert!(all.get(name).is_some(), "there is no setting {name}");
        }
        for (tool, _) in TOOLS {
            assert!(named.contains(&tool), "{tool} is missing");
        }
    }
}
