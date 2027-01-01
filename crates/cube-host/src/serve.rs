//! Apps talk to Cube over a local socket: a desktop pet, a voice loop, a
//! script. JSON lines both ways; the protocol is in examples/README.md.
//!
//! Cube sends what it shows (`Shared`): a `status` line when anything in it
//! changes, and each new activity entry as a `log` line. A new client first
//! gets the status and the last `BACKLOG` entries. Clients send the same
//! commands the TUI does, through the same `Handle`, and `hello` to say what
//! they show the user. The process at the other end counts as Cube's own
//! from the moment it connects.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{SyncSender, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cube_core::ambient::{self, Board, Character, Entry, Frontend, Handle, IfBusy, Kind, Shared, State};
use cube_core::clock;
use cube_core::config::{Config, KeySource, Role};
use cube_core::diff::{self, FileDiff};
use cube_core::folders;
use cube_core::reach::Reach as Permissions;
use cube_core::sessions;
use cube_core::skills;
use cube_core::subagent::{Doing, Status};
use cube_core::tools;
use serde_json::{Value, json};

use crate::settings::Settings;
use crate::sock::{self, BindError, Stream};
use crate::voice::Voice;

/// The protocol's version, in every `status` and `welcome`: it counts up
/// when a change would break an app written for the last one.
pub const PROTOCOL: u32 = 1;

/// The longest line a client may send; a longer one ends its connection.
const MAX_LINE: u64 = 64 << 10;

/// Where apps connect.
pub fn path() -> PathBuf {
    cube_dirs::socket()
}

/// Open the socket, and say in the activity log whether apps can connect.
/// Keep the result while Cube runs: dropping it removes the socket.
pub fn open(cube: Handle, voice: Voice, settings: Settings) -> Result<Serving, String> {
    open_at(&path(), Reach { cube, voice, settings })
}

fn open_at(path: &Path, reach: Reach) -> Result<Serving, String> {
    let shared = reach.cube.shared.clone();
    let serving = start(path, reach);
    let text = serving.as_ref().map_or_else(Clone::clone, |_| format!("Apps can connect at {}", path.display()));
    shared.lock().push_log(Entry::status(ambient::clock(), Kind::Info, text));
    serving
}

/// The socket for as long as Cube runs: once another Cube that has it ends,
/// this one takes it, so apps find a Cube again.
pub struct Door {
    serving: Arc<Mutex<Option<Serving>>>,
    closed: Arc<AtomicBool>,
    refused: Option<String>,
}

impl Door {
    /// Why the socket couldn't be opened at first.
    pub fn refused(&self) -> Option<&str> {
        self.refused.as_deref()
    }
}

impl Drop for Door {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::SeqCst);
        drop(self.serving.lock().unwrap().take());
    }
}

/// How often a Cube without the socket looks whether it is free.
const RETRY: Duration = Duration::from_secs(1);

/// `open`, now or once no other Cube has the socket.
pub fn keep_open(cube: Handle, voice: Voice, settings: Settings) -> Door {
    keep_open_at(path(), Reach { cube, voice, settings })
}

fn keep_open_at(path: PathBuf, reach: Reach) -> Door {
    let (first, refused) = match open_at(&path, reach.clone()) {
        Ok(s) => (Some(s), None),
        Err(e) => (None, Some(e)),
    };
    let door = Door { serving: Arc::new(Mutex::new(first)), closed: Arc::default(), refused };
    if door.refused.is_some() {
        let (serving, closed) = (door.serving.clone(), door.closed.clone());
        std::thread::spawn(move || {
            for tries in 1u32.. {
                std::thread::sleep(RETRY);
                // A Cube that ends removes its file. One that was killed can't:
                // finding that out means connecting, so not every time.
                if cfg!(unix) && path.exists() && !tries.is_multiple_of(15) {
                    continue;
                }
                let mut serving = serving.lock().unwrap();
                if closed.load(Ordering::SeqCst) {
                    return;
                }
                if let Ok(s) = start(&path, reach.clone()) {
                    *serving = Some(s);
                    reach.cube.shared.lock().push_log(Entry::status(ambient::clock(), Kind::Info, format!("Apps can connect at {}", path.display())));
                    return;
                }
            }
        });
    }
    door
}

/// How many activity entries a new client gets.
const BACKLOG: usize = 100;

/// What a state waits for, and when it goes on if nothing else happens.
fn waits(st: &State) -> Value {
    // To the second: the same moment reads the same at each look.
    let ms = |at: &Instant| clock::ms_at(*at).div_ceil(1000) * 1000;
    match st {
        State::HeldUntil { until, .. } => json!({"for": "other", "text": until}),
        State::Spacing(at) => json!({"for": "next_look", "at": ms(at)}),
        State::Yielding(IfBusy::Waits) => json!({"for": "quiet"}),
        State::Yielding(IfBusy::ChecksAt(at)) => json!({"for": "quiet", "at": ms(at)}),
        State::Yielding(IfBusy::LooksOnChange) => json!({"for": "change"}),
        State::Yielding(IfBusy::DropsSteps) => json!({"for": "quiet_to_act"}),
        _ => Value::Null,
    }
}

/// Tokens a conversation takes, and how many it may.
fn context(c: Option<(u64, u64)>) -> Value {
    c.map_or(Value::Null, |(used, most)| json!({"used": used, "most": most}))
}

/// Everything in `Shared` but the log and the reasoning, as one line; and the
/// version of the settings.
fn status(s: &Shared, settings: u64) -> Value {
    let (state, detail) = match s.shown_state() {
        State::Starting => ("starting", None),
        State::Unavailable(why) => ("unavailable", Some(why)),
        State::WaitingForApp(app) | State::Switching(app) => ("waiting_for_app", Some(app)),
        State::Paused(how) => ("paused", Some(how)),
        State::Pausing => ("pausing", None),
        State::Resuming => ("resuming", None),
        State::Held(why) | State::HeldUntil { why, .. } => ("held", Some(why)),
        State::Ready(why) => ("ready", Some(why)),
        State::Ended(why) => ("ended", Some(why)),
        State::Watching | State::Spacing(_) => ("watching", None),
        State::Yielding(_) => ("yielding", None),
        State::Looking(view) => ("looking", Some(view.to_string())),
        State::Thinking => ("thinking", None),
        State::Approval => ("approval", None),
        State::Question(q) => ("question", Some(q)),
        State::Acting => ("acting", None),
        State::Running(what) | State::Calling(what) => ("running", Some(what)),
    };
    let approval = s.pending.as_ref().map(|a| {
        let scope = match a.scope {
            ambient::ApprovalScope::ShellCommand => "shell",
            ambient::ApprovalScope::Access => "access",
            ambient::ApprovalScope::Network => "network",
            ambient::ApprovalScope::Secret => "secret",
            ambient::ApprovalScope::Settings => "settings",
            ambient::ApprovalScope::McpStart | ambient::ApprovalScope::McpCall | ambient::ApprovalScope::McpSignIn => "mcp",
        };
        let choices: Vec<Value> = a.scope.choices().iter().map(|(key, label)| json!({"key": key.to_string(), "label": label})).collect();
        json!({"id": a.id, "scope": scope, "question": a.question, "choices": choices, "agent": a.agent})
    });
    let agents: Vec<Value> = s.agents.iter().map(|a| {
        let (state, detail) = match &a.doing {
            Doing::Thinking => ("thinking", None),
            Doing::Running(cmd) => ("running", Some(cmd)),
            Doing::Waiting(what) => ("waiting", Some(what)),
            Doing::Approval => ("approval", None),
            Doing::Acting => ("acting", None),
            Doing::Held(why, _) => ("held", Some(why)),
            Doing::Paused => ("paused", None),
            Doing::Ended(Status::Finished) => ("finished", None),
            Doing::Ended(Status::Failed) => ("failed", None),
            Doing::Ended(_) => ("stopped", None),
        };
        json!({"name": a.name, "task": a.task, "state": state, "detail": detail, "since": clock::time(a.since), "turns": a.turns, "cost": a.cost, "context": context(a.context)})
    }).collect();
    let computer = s.computer.as_ref().map(|c| json!({"agent": c.agent, "why": c.why, "since": c.since, "waiting": c.waiting}));
    // One from another day has its date first; `clock` is the time alone.
    let time = |clock: &str| clock.rsplit(' ').next().unwrap_or(clock).to_string();
    let said: Vec<Value> = s.said.iter().chain(&s.sent).map(|(clock, text)| json!({"clock": time(clock), "text": text})).collect();
    let (id, title) = s.session();
    json!({
        "type": "status",
        "protocol": PROTOCOL,
        "session": {"id": id, "title": title, "new": s.is_new()},
        "settings": settings,
        "state": state,
        "detail": detail,
        "waits": waits(&s.shown_state()),
        "folder": s.folder,
        "context": context(s.context),
        "front": s.front,
        "target": s.target,
        "note": s.note,
        "model": s.model,
        "spent_hour": s.spent_hour,
        "spent_total": s.spent_total,
        "cost_unknown": s.cost_unknown,
        "spent_partial": s.spent_partial,
        "looks": s.looks,
        "commands": s.commands,
        "background": s.background,
        "calls": s.calls,
        "agents": agents,
        "computer": computer,
        "action_batches": s.action_batches,
        "approval": approval,
        "said": said,
        "unread": s.unread + s.sent.len(),
        "wake": s.wake.as_ref().map(|(at, check)| json!({"at": at, "check": check})),
        "voice": {"hearing": s.hearing.label(), "speaking": s.speaking},
        "character": s.character,
    })
}

/// Entries of a session opened again are no news: apps would say them, or
/// act them out, as if they had just happened. Their numbers are skipped.
/// Reasoning is only for those that ask for it.
fn news((_, e): &(u64, &Entry)) -> bool {
    !e.restored && e.kind != Kind::Thought
}

/// Whether the app `id` asked for the model's reasoning.
fn reasons(cube: &Handle, id: u64) -> bool {
    cube.frontends.lock().unwrap().iter().any(|f| f.id == id && f.reasoning)
}

fn log_line(seq: u64, e: &Entry) -> Value {
    let mut line = json!({"type": "log", "seq": seq, "clock": e.clock, "kind": e.kind.label(), "text": e.text});
    if let Some(face) = &e.expression {
        line["expression"] = json!(face);
    }
    if let Some(agent) = &e.agent {
        line["agent"] = json!(agent);
    }
    if e.kind == Kind::Tell {
        // For an app with a voice of its own.
        line["spoken"] = json!(cube_voice::spoken::words(&e.text));
    }
    if e.more.is_some() || e.diff.is_some() {
        // They can be long: `entry` asks for them.
        line["details"] = json!(true);
    }
    line
}

/// A change of a file, its lines as `diff -u` has them.
fn file_line(d: &FileDiff) -> Value {
    let lines = d.lines.map(|(added, removed)| json!({"added": added, "removed": removed}));
    json!({"path": d.path, "what": d.what.label(), "lines": lines, "text": d.text, "cut": d.cut, "why": d.why})
}

/// An entry with all there is to it.
fn whole_line(seq: u64, e: &Entry) -> Value {
    let mut line = log_line(seq, e);
    line["at"] = json!(e.at);
    line["more"] = json!(e.more);
    line["files"] = json!(e.diff.as_ref().map(|d| d.files.iter().map(file_line).collect::<Vec<_>>()));
    line["unlisted"] = json!(e.diff.as_ref().map_or(0, |d| d.more));
    line
}

/// What was changed in this session, by file: `/diff` in the TUI.
fn changes(cube: &Handle) -> Value {
    let (edits, _) = cube.edits();
    let unlisted: usize = edits.iter().filter_map(|e| e.diff.as_ref()).map(|d| d.more).sum();
    let made = |e: &Entry| (e.at, e.clock.clone(), e.agent.clone());
    let all = edits.iter().flat_map(|e| e.diff.iter().flat_map(|d| &d.files).map(move |d| (made(e), d.clone())));
    let files = diff::by_file(all).into_iter().map(|f| {
        let changes = f.changes.iter().map(|((at, clock, agent), d)| {
            let mut one = file_line(d);
            (one["at"], one["clock"], one["agent"]) = (json!(at), json!(clock), json!(agent));
            one
        });
        json!({"path": f.path, "what": f.what().label(), "changes": changes.collect::<Vec<_>>()})
    });
    json!({"type": "changes", "session": cube.session().0, "files": files.collect::<Vec<_>>(), "unlisted": unlisted})
}

/// What a background agent did, less what the app had: `of` and `next` are
/// from the last answer.
fn agent_log(v: &Value, cube: &Handle, reasoning: bool) -> Result<Value, String> {
    let name = v["name"].as_str().ok_or("needs the agent's \"name\"")?;
    let (of, next) = (v["of"].as_u64().unwrap_or(0), v["next"].as_u64().unwrap_or(0));
    let log = cube.agent_log(name, (of, next));
    if log.of == 0 {
        return Err(format!("there is no agent {name:?} in this session"));
    }
    let from = if of == log.of { next.max(log.start) } else { log.start };
    let shown = (from..).zip(&log.new).filter(|(_, e)| reasoning || e.kind != Kind::Thought);
    let entries: Vec<Value> = shown.map(|(n, e)| whole_line(n, e)).collect();
    let thinking = log.thinking.filter(|_| reasoning).map(|e| e.text);
    Ok(json!({"type": "agent_log", "name": name, "of": log.of, "entries": entries, "next": from + log.new.len() as u64, "thinking": thinking}))
}

/// The models at the endpoint in use, Cube's or the agents'. The endpoint may
/// take long to say, so `read` has this on a thread of its own.
fn models(v: &Value, settings: &Settings) -> Result<Option<Value>, String> {
    let agents = v["agents"].as_bool() == Some(true);
    let role = if agents { Role::Agents } else { Role::Cube };
    let cfg = settings.now().0;
    let key = cfg.key_of(role).0;
    // An endpoint may say the key back, and apps never hear one.
    let hidden = |e: String| if key.trim().is_empty() { e } else { e.replace(key.trim(), "…") };
    let models = cfg.client_of(role).list_models().map_err(hidden)?;
    Ok(Some(json!({"type": "models", "agents": agents, "endpoint": cfg.endpoint_of(role), "models": models})))
}

/// The longest persona, in characters: the model reads it again at every look.
const PERSONA: usize = 8_000;
/// The longest name or expression, and how many expressions.
const NAME: usize = 40;
const EXPRESSIONS: usize = 40;

/// The character a `hello` brings, if it brings one.
fn character(v: &Value) -> Result<Option<Character>, String> {
    if v.is_null() {
        return Ok(None);
    }
    let text = |key: &str, most: usize| match v[key].as_str().map(str::trim).filter(|t| !t.is_empty()) {
        Some(t) if t.chars().count() <= most => Ok(t.to_string()),
        Some(_) => Err(format!("the character's {key} is longer than {most} characters")),
        None => Err(format!("a character needs a {key}")),
    };
    let mut expressions: Vec<String> = vec![];
    if !v["expressions"].is_null() {
        for e in v["expressions"].as_array().ok_or("the character's expressions must be a list of names")? {
            let name = e.as_str().map(str::trim).filter(|e| !e.is_empty() && e.chars().count() <= NAME);
            let name = name.ok_or_else(|| format!("{e} can't be an expression: it must be a name of at most {NAME} characters"))?;
            if !expressions.iter().any(|x| x == name) {
                expressions.push(name.into());
            }
        }
    }
    if expressions.len() > EXPRESSIONS {
        return Err(format!("a character has at most {EXPRESSIONS} expressions"));
    }
    Ok(Some(Character { name: text("name", NAME)?, persona: text("persona", PERSONA)?, expressions }))
}

/// The notices a `hello` names.
fn notice(name: &str) -> Result<ambient::Notice, String> {
    match name {
        "reply" => Ok(ambient::Notice::Reply),
        "question" => Ok(ambient::Notice::Question),
        "approval" => Ok(ambient::Notice::Approval),
        other => Err(format!("unknown notice {other:?} in shows: expected reply, question or approval")),
    }
}

/// What clients reach: the engine through its `Handle`, the voice and the settings.
#[derive(Clone)]
struct Reach {
    cube: Handle,
    voice: Voice,
    settings: Settings,
}

/// The settings for an app: never a key, only where there is one.
fn settings_line(cfg: &Config, version: u64) -> Value {
    let set = |k: &str| !k.trim().is_empty();
    let key = match cfg.api_key().1 {
        KeySource::Settings => "settings",
        KeySource::Env(_) => "environment",
        KeySource::NotNeeded => "not_needed",
        KeySource::Missing => "missing",
    };
    json!({
        "type": "settings",
        "version": version,
        "settings": cfg.without_keys(),
        "keys": cfg.api_keys.iter().filter(|(_, k)| set(k)).map(|(e, _)| e).collect::<Vec<_>>(),
        "speech_key": set(&cfg.speech_key),
        "in_use": {"endpoint": cfg.endpoint(), "model": cfg.model(), "key": key},
        "missing": cfg.not_ready(),
        "endpoints": cfg.endpoints(),
    })
}

/// How long an app waits for what the desktop allows: on Linux other programs
/// answer that, and its own messages wait meanwhile.
const DESKTOP_ANSWERS: Duration = Duration::from_secs(3);

fn permissions() -> Result<Value, String> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || tx.send(Permissions::check()));
    let p = rx.recv_timeout(DESKTOP_ANSWERS).map_err(|_| "the desktop doesn't answer")?;
    Ok(json!({"type": "permissions", "ready": p.ready(), "accessibility": p.ax, "screen": p.screen, "input": p.input, "fix": p.capture_fix}))
}

/// The open session's log as far as Cube has it, what came before it was
/// opened here included.
fn history(s: &Shared, reasoning: bool) -> Value {
    let entries = s.entries_from(0).filter(|(_, e)| reasoning || e.kind != Kind::Thought).map(|(n, e)| {
        let mut line = log_line(n, e);
        line["at"] = json!(e.at);
        line
    });
    json!({"type": "history", "session": s.session().0, "entries": entries.collect::<Vec<_>>(), "next": s.log_end()})
}

/// How pausing from an app that gave no name is described.
const NO_NAME: &str = "an app";

/// What a connection has said about itself.
struct Peer {
    id: u64,
    /// The process at the other end, as the socket says.
    pid: Option<i32>,
    /// How pausing from it is described: "paused (NAME)".
    name: String,
}

/// Carry out one line from a client; `Some` is a line to send it back.
fn handle(line: &str, peer: &mut Peer, reach: &Reach) -> Result<Option<Value>, String> {
    let v: Value = serde_json::from_str(line).map_err(|e| format!("not a JSON object: {e}"))?;
    let text = || v["text"].as_str().ok_or_else(|| "needs \"text\"".to_string());
    let cube = &reach.cube;
    match v["type"].as_str().unwrap_or("") {
        "hello" => {
            let shows = v["shows"].as_array().map_or(Ok(vec![]), |a| a.iter().map(|n| notice(n.as_str().unwrap_or(""))).collect())?;
            let (character, speaks) = (character(&v["character"])?, v["speaks"].as_bool() == Some(true));
            let pid = v["pid"].as_i64().and_then(|p| i32::try_from(p).ok()).or(peer.pid);
            let name = v["name"].as_str().map(str::trim).filter(|n| !n.is_empty());
            peer.name = name.map_or(NO_NAME.into(), |n| n.chars().take(NAME).collect());
            let mut apps = cube.frontends.lock().unwrap();
            apps.retain(|f| f.id != peer.id);
            let reasoning = v["reasoning"].as_bool() == Some(true);
            apps.push(Frontend { id: peer.id, pid, shows, character, speaks, reasoning });
            if reasoning {
                // What the model thinks now goes out at once.
                cube.shared.touch();
            }
            return Ok(Some(json!({"type": "welcome", "protocol": PROTOCOL, "id": peer.id})));
        }
        "say" if v["run"].as_bool() == Some(true) => {
            if !cube.run(text()?)? {
                return Err("nothing to run yet: say what Cube should do".into());
            }
        }
        "say" => _ = cube.say(text()?)?,
        "reply" => cube.reply(text()?)?,
        "answer" => {
            let id = v["id"].as_u64().ok_or("needs the approval's \"id\"")?;
            // One character, a key the approval offers; anything else is
            // turned down by `Handle::answer`, which names the keys.
            let choice = v["choice"].as_str().unwrap_or("").trim().parse().unwrap_or('\0');
            cube.answer(id, choice)?;
        }
        "pause" => _ = cube.pause.set(true, &peer.name),
        "resume" => _ = cube.pause.set(false, &peer.name),
        "forget" => cube.new_session()?,
        "history" => {
            let reasoning = reasons(cube, peer.id);
            return Ok(Some(history(&cube.shared.lock(), reasoning)));
        }
        "entry" => {
            let seq = v["seq"].as_u64().ok_or("needs the entry's \"seq\"")?;
            let reasoning = reasons(cube, peer.id);
            let s = cube.shared.lock();
            let found = s.entries_from(seq).next().filter(|(n, e)| *n == seq && (reasoning || e.kind != Kind::Thought));
            let (n, e) = found.ok_or_else(|| format!("entry {seq} isn't in the log any more"))?;
            let mut line = whole_line(n, e);
            line["type"] = json!("entry");
            return Ok(Some(line));
        }
        "changes" => return Ok(Some(changes(cube))),
        "agent_log" => return agent_log(&v, cube, reasons(cube, peer.id)).map(Some),
        "compact" if cube.pause.is_on() => return Err("Cube is paused: resume it first".into()),
        "compact" => cube.compact(v["focus"].as_str().map(str::trim).filter(|f| !f.is_empty()))?,
        "folder" => {
            let typed = v["path"].as_str().map(str::trim).filter(|p| !p.is_empty()).ok_or("needs the folder's \"path\"")?;
            if !cube.shared.lock().is_new() {
                return Err("the folder can only change in a new session: send \"forget\" first".into());
            }
            cube.work_in(&folders::resolve(typed, &tools::launched().unwrap_or_default())?)?;
        }
        "rewind" if v["look"].is_null() => {
            let points: Vec<Value> = cube.shared.lock().rewind_points.iter().map(|p| json!({"look": p.look, "clock": p.clock, "texts": p.texts})).collect();
            return Ok(Some(json!({"type": "rewind", "points": points})));
        }
        "rewind" => {
            let look = v["look"].as_u64().filter(|l| cube.shared.lock().rewind_points.iter().any(|p| p.look == *l));
            cube.rewind(look.ok_or("the conversation can't go back there: ask for the points again")?)?;
        }
        "sessions" => {
            let open = cube.session().0;
            let all: Vec<Value> = cube.sessions().into_iter().map(|s| {
                let here = s.id == open;
                json!({"id": s.id, "title": s.title, "used": s.used, "bytes": s.bytes, "files": s.files, "open": here, "elsewhere": s.held && !here, "runs": cube.runs_elsewhere(&s.id)})
            }).collect();
            return Ok(Some(json!({"type": "sessions", "sessions": all})));
        }
        "open" => cube.open_session(&saved(&v, cube)?.id)?,
        "rename" => {
            cube.rename_session(&saved(&v, cube)?.id, v["title"].as_str().ok_or("needs the new \"title\"")?)?;
            // The title isn't in `Shared`, which is what is watched.
            cube.shared.touch();
        }
        "delete" => {
            let s = saved(&v, cube)?;
            let kept = cube.delete_session(&s.id, s.files > 0 && v["keep"].as_bool() == Some(true))?;
            return Ok(Some(json!({"type": "deleted", "id": s.id, "kept": kept})));
        }
        "settings" if v["settings"].is_null() => {
            let (cfg, version) = reach.settings.now();
            return Ok(Some(settings_line(&cfg, version)));
        }
        "settings" => {
            let was = reach.settings.version();
            let c = reach.settings.change(|now| {
                let to = now.changed_by(&v["settings"])?;
                // On disk: an app may have put one there just now.
                let refused = if to.skills == now.skills { None } else { skills::refused(now, &to, &skills::Library::own().read().0) };
                refused.map_or(Ok(to), Err)
            })?;
            if c.version != was {
                let what: Vec<&str> = v["settings"].as_object().into_iter().flatten().map(|(k, _)| k.as_str()).collect();
                cube.shared.lock().push_log(Entry::status(ambient::clock(), Kind::Info, format!("Settings changed ({}): {}", peer.name, what.join(", "))));
                reach.settings.send()?;
            }
            if let Some(e) = c.unsaved {
                return Err(format!("the settings hold until Cube quits, but couldn't be saved: {e}"));
            }
            return Ok(Some(settings_line(&c.cfg, c.version)));
        }
        "permissions" => return permissions().map(Some),
        "stop_agent" => cube.stop_agent(v["name"].as_str().ok_or("needs the agent's \"name\"")?)?,
        "listen" => {
            // The first time, listening downloads TinyASR (about 40 MB): only when
            // the app says so. Missing files are turned down here; damaged
            // ones, which only reading them shows, by the voice, and so is the
            // pack of another language, which only listening shows.
            let download = v["download"].as_bool() == Some(true);
            if !download && !reach.voice.downloaded() {
                return Err("TinyASR isn't downloaded yet (about 40 MB, once): send \"download\": true to get it now".into());
            }
            reach.voice.listen(download);
        }
        "hush" => reach.voice.hush(),
        "" => return Err("needs \"type\"".into()),
        other => return Err(format!("unknown type {other:?}")),
    }
    Ok(None)
}

/// The saved session a message names.
fn saved(v: &Value, cube: &Handle) -> Result<sessions::Listed, String> {
    let id = v["id"].as_str().ok_or("needs the session's \"id\"")?;
    cube.sessions().into_iter().find(|s| s.id == id).ok_or_else(|| format!("there is no saved session {id:?}"))
}

/// What to tell an app about a line Cube couldn't use. One that may hold a key
/// isn't said back: apps log what they get.
fn refusal(line: &str, why: String) -> Value {
    let mut e = json!({"type": "error", "text": why});
    if !line.contains("settings") {
        e["line"] = json!(line);
    }
    e
}

/// What a client hears of `line`, if anything: what came of it, with the
/// `request` it gave, so that it can tell its answers apart. A line with one
/// always gets an answer.
fn answered(line: &str, request: &Value, came: Result<Option<Value>, String>) -> Option<Value> {
    let request = Some(request).filter(|r| r.is_string() || r.is_number());
    let mut answer = match came {
        Ok(Some(v)) => v,
        Ok(None) => request.map(|_| json!({"type": "done"}))?,
        Err(why) => refusal(line, why),
    };
    if let Some(r) = request {
        answer["request"] = r.clone();
    }
    Some(answer)
}

/// How often `Shared` is checked for news.
const POLL: Duration = Duration::from_millis(50);
/// How many messages may wait for a client that reads slowly; past
/// that it is dropped, without holding up the others.
const QUEUED: usize = 256;

/// The open socket. Dropping it closes the socket and ends every
/// connection and the threads that serve them.
pub struct Serving {
    _bound: sock::Bound,
    stop: Arc<AtomicBool>,
    clients: Clients,
    accepting: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Serving {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Under the lock `accept` registers with: no client slips in after.
        for c in self.clients.lock().unwrap().drain(..) {
            sock::close(&c.stream);
        }
        // On Windows the name is free only once this lets go of the pipe: a
        // Cube restarting after an update takes it next.
        if let Some(t) = self.accepting.take() {
            let _ = t.join();
        }
    }
}

struct Client {
    id: u64,
    /// To end the connection; its writer thread does the writing.
    stream: Stream,
    out: SyncSender<String>,
    /// Log entries before this number have been sent.
    seen: u64,
    /// The last status it was sent.
    status: String,
    /// When the reasoning it is being sent began, and how many bytes it has.
    thought: (u64, usize),
}

impl Client {
    /// Queue `text` for the client; false if it can't take more, or is gone.
    fn send(&self, text: String) -> bool {
        let sent = self.out.try_send(text).is_ok();
        if !sent {
            // Its reader ends too, and the app is no longer connected.
            sock::close(&self.stream);
        }
        sent
    }

    /// What the model thought since the last time, as a line.
    fn thinking(&mut self, now: Option<&Entry>) -> String {
        let Some(e) = now else {
            self.thought = (0, 0);
            return String::new();
        };
        let had = Some(self.thought).filter(|(at, had)| *at == e.at && *had > 0).and_then(|(_, had)| e.text.get(had..));
        self.thought = (e.at, e.text.len());
        let (text, new) = had.map_or((e.text.as_str(), true), |t| (t, false));
        if text.is_empty() { String::new() } else { json!({"type": "thinking", "new": new, "text": text}).to_string() + "\n" }
    }
}

type Clients = Arc<Mutex<Vec<Client>>>;

fn start(path: &Path, reach: Reach) -> Result<Serving, String> {
    let (listener, bound) = sock::bind(path).map_err(|e| match e {
        BindError::Taken => format!("Another Cube has the app socket {}: apps connect to it", path.display()),
        BindError::Io(e) => format!("Apps can’t connect at {}: {e}", path.display()),
    })?;
    let (clients, stop): (Clients, Arc<AtomicBool>) = Default::default();
    {
        let (reach, clients, stop) = (reach.clone(), clients.clone(), stop.clone());
        std::thread::spawn(move || send_news(&reach.cube, &reach.settings, &clients, &stop));
    }
    let accepting = {
        let (clients, stop) = (clients.clone(), stop.clone());
        std::thread::spawn(move || accept(listener, &reach, &clients, &stop))
    };
    Ok(Serving { _bound: bound, stop, clients, accepting: Some(accepting) })
}

/// Take connections until Cube stops serving.
fn accept(mut listener: sock::Listener, reach: &Reach, clients: &Clients, stop: &AtomicBool) {
    let next = AtomicU64::new(1);
    let mut failing = String::new();
    while !stop.load(Ordering::SeqCst) {
        // Out of file descriptors, say: the next connection may get
        // through. Said in the log once, not for every try.
        let stream = match listener.accept() {
            Ok(Some(s)) => s,
            Ok(None) => continue,
            Err(e) => {
                if e.to_string() != failing {
                    failing = e.to_string();
                    let text = format!("An app couldn’t connect: {e}");
                    reach.cube.shared.lock().push_log(Entry::new(ambient::clock(), Kind::Error, text));
                }
                std::thread::sleep(Duration::from_millis(100));
                continue;
            }
        };
        failing.clear();
        let id = next.fetch_add(1, Ordering::SeqCst);
        let (Ok(writer), Ok(handle)) = (stream.try_clone(), stream.try_clone()) else { continue };
        let (out, queued) = sync_channel::<String>(QUEUED);
        std::thread::spawn(move || write(writer, queued));
        let pid = sock::peer_pid(&stream);
        {
            // The status and the backlog first, before anything the
            // client's own lines bring back; `send_news` goes on from here.
            let mut cs = clients.lock().unwrap();
            if stop.load(Ordering::SeqCst) {
                return;
            }
            // Cube's own from now: before `hello`, or without one.
            reach.cube.frontends.lock().unwrap().push(Frontend { id, pid, ..Default::default() });
            let s = reach.cube.shared.lock();
            let backlog: String = s.entries_from(s.log_end().saturating_sub(BACKLOG as u64)).filter(news).map(|(n, e)| log_line(n, e).to_string() + "\n").collect();
            let now = status(&s, reach.settings.version()).to_string() + "\n";
            let c = Client { id, stream: handle, out, seen: s.log_end(), status: now.clone(), thought: (0, 0) };
            if c.send(now + &backlog) {
                cs.push(c);
            }
        }
        let (clients, reach) = (clients.clone(), reach.clone());
        std::thread::spawn(move || read(stream, Peer { id, pid, name: NO_NAME.into() }, &reach, clients));
    }
}

/// One client's writes, in order, until it stops reading.
fn write(mut stream: Stream, queued: std::sync::mpsc::Receiver<String>) {
    for text in queued {
        if stream.write_all(text.as_bytes()).is_err() {
            sock::close(&stream);
            return;
        }
    }
}

/// Every `POLL`: what changed in `Shared`, to every client, until Cube
/// stops serving.
fn send_news(cube: &Handle, settings: &Settings, clients: &Mutex<Vec<Client>>, stop: &AtomicBool) {
    let shared: &Board = &cube.shared;
    let mut version = 0u64;
    while !stop.load(Ordering::SeqCst) {
        std::thread::sleep(POLL);
        // Held throughout, so a client can't come in between what it was
        // greeted with and the news after it.
        let mut cs = clients.lock().unwrap();
        if cs.is_empty() || shared.version() == version {
            continue;
        }
        let reasoning: Vec<u64> = cube.frontends.lock().unwrap().iter().filter(|f| f.reasoning).map(|f| f.id).collect();
        let s = shared.lock();
        version = shared.version();
        let now = status(&s, settings.version()).to_string() + "\n";
        let from = cs.iter().map(|c| c.seen).min().unwrap_or(0);
        let thoughts = !reasoning.is_empty();
        let fresh = s.entries_from(from).filter(|(_, e)| !e.restored && (thoughts || e.kind != Kind::Thought));
        let lines: Vec<(u64, bool, String)> = fresh.map(|(n, e)| (n, e.kind == Kind::Thought, log_line(n, e).to_string() + "\n")).collect();
        let thinking = s.thinking.entry().filter(|_| thoughts).cloned();
        let end = s.log_end();
        drop(s);
        cs.retain_mut(|c| {
            let reasons = reasoning.contains(&c.id);
            let mut news: String = lines.iter().filter(|(n, thought, _)| *n >= c.seen && (reasons || !thought)).map(|(.., l)| l.as_str()).collect();
            if reasons {
                // After the log: what it thought before is there in whole.
                news += &c.thinking(thinking.as_ref());
            }
            c.seen = end;
            let out = if now != c.status { format!("{now}{news}") } else { news };
            c.status.clone_from(&now);
            out.is_empty() || c.send(out)
        });
    }
}

/// The next line, without its newline; None at the end, or for a line
/// longer than `MAX_LINE`.
fn next_line(r: &mut impl BufRead) -> Option<Result<String, String>> {
    let mut buf = Vec::new();
    match r.take(MAX_LINE + 1).read_until(b'\n', &mut buf) {
        Ok(0) | Err(_) => None,
        Ok(_) if buf.last() != Some(&b'\n') && buf.len() as u64 > MAX_LINE => Some(Err(format!("a line is longer than {} KiB", MAX_LINE >> 10))),
        Ok(_) => Some(Ok(String::from_utf8_lossy(&buf).trim_end_matches(['\n', '\r']).to_string())),
    }
}

/// One client's commands, until it goes.
fn read(stream: Stream, mut peer: Peer, reach: &Reach, clients: Clients) {
    let id = peer.id;
    let answer = move |clients: &Mutex<Vec<Client>>, v: Value| {
        if let Some(c) = clients.lock().unwrap().iter().find(|c| c.id == id) {
            c.send(v.to_string() + "\n");
        }
    };
    let mut r = BufReader::new(stream);
    while let Some(line) = next_line(&mut r) {
        let line = match line {
            Ok(l) => l,
            Err(e) => {
                answer(&clients, json!({"type": "error", "text": e}));
                break;
            }
        };
        if line.trim().is_empty() {
            continue;
        }
        let v: Value = serde_json::from_str(&line).unwrap_or_default();
        if v["type"] == "models" {
            // What the app sends meanwhile, a pause say, doesn't wait for it.
            let (settings, clients) = (reach.settings.clone(), clients.clone());
            std::thread::spawn(move || answered(&line, &v["request"], models(&v, &settings)).into_iter().for_each(|a| answer(&clients, a)));
            continue;
        }
        let came = handle(&line, &mut peer, reach);
        answered(&line, &v["request"], came).into_iter().for_each(|a| answer(&clients, a));
    }
    reach.cube.frontends.lock().unwrap().retain(|f| f.id != id);
    // Dropping it ends its writer once the queue is written.
    clients.lock().unwrap().retain(|c| c.id != id);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reach() -> (Reach, std::sync::mpsc::Receiver<ambient::Cmd>) {
        let (cube, rx) = ambient::channel();
        let voice = Voice::idle(cube.clone());
        let settings = Settings::in_memory(cube.clone(), voice.clone(), &Config::default());
        (Reach { cube, voice, settings }, rx)
    }

    #[test]
    fn hello_registers_the_app_once() {
        let (r, _rx) = reach();
        let mut peer = Peer { id: 3, pid: Some(41), name: "an app".into() };
        let welcome = handle(r#"{"type":"hello","pid":42,"name":"Pet","shows":["reply","approval"]}"#, &mut peer, &r).unwrap();
        assert_eq!(welcome, Some(json!({"type": "welcome", "protocol": PROTOCOL, "id": 3})));
        assert_eq!(peer.name, "Pet");
        handle(r#"{"type":"hello","pid":43,"shows":["question"]}"#, &mut peer, &r).unwrap();
        let apps = r.cube.frontends.lock().unwrap();
        assert_eq!(apps.len(), 1, "a second hello replaces the first");
        assert_eq!((apps[0].id, apps[0].pid, apps[0].shows.clone()), (3, Some(43), vec![ambient::Notice::Question]));
        assert_eq!(peer.name, NO_NAME, "replaced too");
        drop(apps);
        handle(r#"{"type":"hello"}"#, &mut peer, &r).unwrap();
        assert_eq!(r.cube.frontends.lock().unwrap()[0].pid, Some(41), "without a pid, the socket's");
    }

    #[test]
    fn commands_reach_the_engine() {
        use ambient::Cmd;
        let (r, rx) = reach();
        let mut peer = Peer { id: 1, pid: None, name: "Pet".into() };
        let answer = |id, choice: &str| handle(&json!({"type": "answer", "id": id, "choice": choice}).to_string(), &mut Peer { id: 1, pid: None, name: "Pet".into() }, &r);
        assert_eq!(answer(5, "y"), Err("approval 5 isn't open".into()), "none is open yet: never kept for the next");
        r.cube.shared.lock().pending = Some(ambient::Approval { id: 5, scope: ambient::ApprovalScope::ShellCommand, question: "Run ls?".into(), agent: None });
        assert_eq!(answer(4, "y"), Err("approval 4 isn't open".into()));
        assert_eq!(answer(5, "stop"), Err("the choice must be one of 'y', 's', 'n'".into()));
        answer(5, " Y ").unwrap();
        assert!(matches!(rx.try_recv(), Ok(Cmd::Answer(5, 'y'))));
        handle(r#"{"type":"say","text":"  hello  "}"#, &mut peer, &r).unwrap();
        assert!(matches!(rx.try_recv(), Ok(Cmd::Say(t, ..)) if t == "hello"));
        handle(r#"{"type":"say","text":"   "}"#, &mut peer, &r).unwrap();
        assert!(rx.try_recv().is_err(), "blank says nothing");
        handle(r#"{"type":"say","text":" open mail ","run":true}"#, &mut peer, &r).unwrap();
        assert!(matches!(rx.try_recv(), Ok(Cmd::Run(Some(t), ..)) if t == "open mail"));
        handle(r#"{"type":"say","text":"","run":true}"#, &mut peer, &r).unwrap();
        assert!(matches!(rx.try_recv(), Ok(Cmd::Run(None, ..))), "blank runs what was said before");
        assert_eq!(handle(r#"{"type":"reply","text":"Notes"}"#, &mut peer, &r), Err("no question is open".into()));
        r.cube.shared.lock().state = State::Question("Which app?".into());
        handle(r#"{"type":"reply","text":"Notes"}"#, &mut peer, &r).unwrap();
        assert!(matches!(rx.try_recv(), Ok(Cmd::Reply(t, _)) if t == "Notes"));
        handle(r#"{"type":"pause"}"#, &mut peer, &r).unwrap();
        assert!(r.cube.pause.is_on() && r.cube.pause.how() == "Pet");
        assert_eq!(handle(r#"{"type":"answer","choice":"y"}"#, &mut peer, &r), Err("needs the approval's \"id\"".into()));
    }

    /// An app changes settings beside the TUI, and never hears a key.
    #[test]
    fn settings_change_without_showing_keys() {
        use ambient::Cmd;
        let (r, rx) = reach();
        let mut peer = Peer { id: 1, pid: None, name: "Chat".into() };
        let was = r.settings.version();
        let line = r#"{"type":"settings","settings":{"speak":true,"endpoint":"https://a.example/v1","api_keys":{"https://a.example/v1":"sk-secret"}}}"#;
        let now = handle(line, &mut peer, &r).unwrap().unwrap();
        assert_eq!((&now["settings"]["speak"], &now["keys"], &now["in_use"]["key"]), (&json!(true), &json!(["https://a.example/v1"]), &json!("settings")));
        assert!(!now.to_string().contains("secret"), "{now}");
        assert!(matches!(rx.try_recv(), Ok(Cmd::Config(c)) if c.speak && c.api_key().0 == "sk-secret"));
        assert!(r.settings.version() > was);
        assert_eq!(status(&r.cube.shared.lock(), r.settings.version())["settings"], json!(r.settings.version()));
        assert_eq!(r.cube.shared.lock().log().back().unwrap().text, "Settings changed (Chat): speak, endpoint, api_keys");
        assert_eq!(handle(r#"{"type":"settings"}"#, &mut peer, &r).unwrap().unwrap(), now, "asking gives the same");
        assert!(rx.try_recv().is_err(), "and changes nothing");
        let bad = r#"{"type":"settings","settings":{"api_keys":"sk-secret"}}"#;
        let no = refusal(bad, handle(bad, &mut peer, &r).unwrap_err());
        assert!(!no.to_string().contains("secret"), "{no}");
        // A skill there isn't, and one that is off anyway.
        let was = r.settings.version();
        let no = handle(r#"{"type":"settings","settings":{"skills":{"no-such-skill":"always"}}}"#, &mut peer, &r).unwrap_err();
        assert_eq!(no, "skills: unknown skill \"no-such-skill\"");
        let now = handle(r#"{"type":"settings","settings":{"skills":{"no-such-skill":"off"}}}"#, &mut peer, &r).unwrap().unwrap();
        assert!(now["settings"]["skills"] == json!({}) && r.settings.version() == was);
        assert_eq!(refusal("{\"type\":\"dance\"}", "unknown".into())["line"], "{\"type\":\"dance\"}");
    }

    /// What was said before the session was opened here is no news, but an app
    /// can ask for it.
    #[test]
    fn history_has_what_the_backlog_leaves_out() {
        let (r, _rx) = reach();
        {
            let mut s = r.cube.shared.lock();
            s.push_log(Entry { restored: true, ..Entry::new("12-01 10:00:00", Kind::User, "from before") });
            s.push_log(Entry::new(ambient::clock(), Kind::Thought, "reasoning is for the TUI"));
            s.push_log(Entry::new(ambient::clock(), Kind::Tell, "**Hi**"));
        }
        let h = handle(r#"{"type":"history"}"#, &mut Peer { id: 1, pid: None, name: "Chat".into() }, &r).unwrap().unwrap();
        let texts: Vec<_> = h["entries"].as_array().unwrap().iter().map(|e| (e["seq"].as_u64().unwrap(), e["text"].as_str().unwrap())).collect();
        assert_eq!(texts, [(0, "from before"), (2, "**Hi**")]);
        assert!(h["entries"][0]["at"].as_u64().unwrap() > 0 && h["next"] == 3 && h["session"].is_string());
    }

    /// What an app needs in the TUI's place. Only what can be done is sent on:
    /// asking the engine for more would leave the session first.
    #[test]
    fn an_app_goes_back_compacts_and_moves() {
        use ambient::Cmd;
        let (r, rx) = reach();
        let mut peer = Peer { id: 1, pid: None, name: "Chat".into() };
        let mut send = |v: Value| {
            let line = v.to_string();
            answered(&line, &v["request"], handle(&line, &mut peer, &r))
        };
        r.cube.shared.lock().rewind_points = vec![ambient::RewindPoint { look: 7, clock: "14:02:11".into(), texts: vec!["hi".into()] }];
        assert_eq!(send(json!({"type": "rewind"})).unwrap()["points"], json!([{"look": 7, "clock": "14:02:11", "texts": ["hi"]}]));
        let no = send(json!({"type": "rewind", "look": 8, "request": "a"})).unwrap();
        assert!(no["type"] == "error" && no["request"] == "a" && rx.try_recv().is_err(), "{no}");
        assert_eq!(send(json!({"type": "rewind", "look": 7, "request": 2})), Some(json!({"type": "done", "request": 2})));
        assert!(matches!(rx.try_recv(), Ok(Cmd::Rewind { look: 7, .. })));
        assert_eq!(send(json!({"type": "compact", "focus": "the plan"})), None, "nobody asked for an answer");
        assert!(matches!(rx.try_recv(), Ok(Cmd::Compact(Some(f))) if f == "the plan"));
        r.cube.pause.set(true, "test");
        assert_eq!(send(json!({"type": "compact"})).unwrap()["type"], "error");
        let here = std::env::temp_dir().canonicalize().unwrap();
        assert_eq!(send(json!({"type": "folder", "path": here.join("cube-no-such-folder")})).unwrap()["type"], "error");
        assert!(rx.try_recv().is_err());
        assert_eq!(send(json!({"type": "folder", "path": here})), None);
        assert!(matches!(rx.try_recv(), Ok(Cmd::WorkIn(_))));
        r.cube.shared.lock().said.push(("14:02:11".into(), "hi".into()));
        assert_eq!(send(json!({"type": "folder", "path": here})).unwrap()["type"], "error", "the model was told where it works");
        assert!(rx.try_recv().is_err());
    }

    /// Reasoning goes, as it comes, to the app that asks for it and to no
    /// other; what an entry leaves out can be asked for.
    #[test]
    fn reasoning_and_details_are_for_those_who_ask() {
        let path = a_path("reasoning");
        let (r, _rx) = reach();
        let serving = start(&path, r.clone()).unwrap();
        let (mut gui, pet) = (sock::connect(&path).unwrap(), sock::connect(&path).unwrap());
        let (mut to_gui, mut to_pet) = (lines(&gui), lines(&pet));
        assert_eq!(to_pet().unwrap()["type"], "status");
        gui.write_all(b"{\"type\":\"hello\",\"reasoning\":true}\n").unwrap();
        while to_gui().unwrap()["type"] != "welcome" {}
        let mut hear = |kind: &str| std::iter::repeat_with(|| to_gui().unwrap()).find(|v| v["type"] == kind).unwrap();
        r.cube.shared.lock().thinking.add("First ");
        assert_eq!(hear("thinking"), json!({"type": "thinking", "new": true, "text": "First "}));
        r.cube.shared.lock().thinking.add("this.");
        assert_eq!(hear("thinking"), json!({"type": "thinking", "new": false, "text": "this."}));
        let edits = json!({"files": [{"path": "src/a.rs", "what": "changed", "lines": [1, 0], "text": "@@ -1 +1,2 @@\n+new"}]});
        {
            let mut s = r.cube.shared.lock();
            s.push_log(Entry::new(ambient::clock(), Kind::Thought, "First this."));
            s.push_log(Entry { diff: Some(Arc::new(serde_json::from_value(edits).unwrap())), ..Entry::new(ambient::clock(), Kind::Edit, "changed src/a.rs +1") });
        }
        assert_eq!(hear("log")["kind"], "thought");
        let edit = hear("log");
        assert!(edit["details"] == true && !edit.to_string().contains("@@"), "{edit}");
        gui.write_all(format!("{}\n", json!({"type": "entry", "seq": edit["seq"], "request": 1})).as_bytes()).unwrap();
        let whole = hear("entry");
        assert!(whole["request"] == 1 && whole["files"][0]["text"].as_str().unwrap().ends_with("+new"), "{whole}");
        gui.write_all(b"{\"type\":\"changes\"}\n").unwrap();
        let all = hear("changes");
        assert_eq!((&all["files"][0]["path"], &all["files"][0]["changes"][0]["lines"]), (&json!("src/a.rs"), &json!({"added": 1, "removed": 0})));
        let heard = std::iter::repeat_with(|| to_pet().unwrap()).find(|v| v["type"] != "status").unwrap();
        assert_eq!(heard["kind"], "edits", "the first the pet hears of any of it");
        drop(serving);
        #[cfg(unix)]
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_line_too_long_ends_the_connection() {
        let long = "x".repeat(MAX_LINE as usize + 10);
        let input = format!("{{\"type\":\"pause\"}}\r\n{long}\nnever read\n");
        let mut r = BufReader::new(input.as_bytes());
        assert_eq!(next_line(&mut r), Some(Ok("{\"type\":\"pause\"}".into())));
        assert!(matches!(next_line(&mut r), Some(Err(e)) if e.contains("64 KiB")));
        let mut r = BufReader::new("last line, no newline".as_bytes());
        assert_eq!(next_line(&mut r), Some(Ok("last line, no newline".into())));
        assert_eq!(next_line(&mut r), None);
    }

    /// Somewhere to listen that no other test, or Cube, uses.
    fn a_path(test: &str) -> PathBuf {
        let name = format!("cube-serve-{test}-{}", std::process::id());
        if cfg!(windows) { PathBuf::from(format!(r"\\.\pipe\{name}")) } else { std::env::temp_dir().join(name).join("cube.sock") }
    }

    /// What a client hears, read on a thread of its own so that a test can't
    /// hang: an error after five seconds of nothing, or at the end.
    fn lines(c: &Stream) -> impl FnMut() -> Result<Value, std::sync::mpsc::RecvTimeoutError> + use<> {
        let (tx, rx) = std::sync::mpsc::channel();
        let c = BufReader::new(c.try_clone().unwrap());
        std::thread::spawn(move || c.lines().map_while(Result::ok).try_for_each(|l| tx.send(serde_json::from_str(&l).unwrap())));
        move || rx.recv_timeout(Duration::from_secs(5))
    }

    #[test]
    fn the_next_cube_takes_the_socket() {
        let path = a_path("next");
        let ((one, _rx), (two, _rx2)) = (reach(), reach());
        let first = keep_open_at(path.clone(), one);
        let second = keep_open_at(path.clone(), two);
        assert!(first.serving.lock().unwrap().is_some() && second.serving.lock().unwrap().is_none());
        assert!(first.refused().is_none() && second.refused().is_some_and(|e| e.starts_with("Another Cube")));
        drop(first);
        let t = std::time::Instant::now();
        while second.serving.lock().unwrap().is_none() {
            assert!(t.elapsed() < Duration::from_secs(5), "the socket stays free");
            std::thread::sleep(Duration::from_millis(20));
        }
        let c = sock::connect(&path).unwrap();
        assert_eq!(lines(&c)().unwrap()["type"], "status");
        drop(second);
        if let Some(dir) = path.parent().filter(|_| cfg!(unix)) {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    /// A new client gets the status and the backlog before anything else,
    /// though it speaks first; closing the socket ends its connection.
    #[test]
    fn greeted_first_and_closed_with_cube() {
        let path = a_path("greeted");
        let (r, _rx) = reach();
        r.cube.shared.lock().push_log(Entry::new(ambient::clock(), Kind::Thought, "reasoning is for the TUI"));
        r.cube.shared.lock().push_log(Entry::new(ambient::clock(), Kind::Info, "before"));
        let serving = start(&path, r.clone()).unwrap();
        assert!(start(&path, r.clone()).is_err_and(|e| e.starts_with("Another Cube")));
        let mut c = sock::connect(&path).unwrap();
        c.write_all(b"{\"type\":\"hello\",\"name\":\"t\"}\n").unwrap();
        let mut next = lines(&c);
        assert_eq!(next().unwrap()["type"], "status");
        assert_eq!(next().unwrap()["text"], "before");
        assert_eq!(next().unwrap()["type"], "welcome");
        assert_eq!(r.cube.frontends.lock().unwrap()[0].pid, Some(std::process::id() as i32), "the socket names the process at the other end");
        drop(serving);
        assert_eq!(next(), Err(std::sync::mpsc::RecvTimeoutError::Disconnected), "the connection ends with the socket");
        assert!(sock::connect(&path).is_err() || cfg!(windows), "the socket's file is gone");
        #[cfg(unix)]
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// A client that stops reading is dropped, and the others still get theirs.
    #[test]
    fn a_stuck_client_does_not_hold_up_the_rest() {
        let path = a_path("stuck");
        let (mut listener, _bound) = sock::bind(&path).unwrap_or_else(|_| panic!("nobody has it"));
        let _peer = sock::connect(&path).unwrap();
        let stuck = (0..100).find_map(|_| listener.accept().unwrap()).unwrap();
        let mut writer = stuck.try_clone().unwrap();
        let (out, _queued) = sync_channel::<String>(1);
        let c = Client { id: 1, stream: stuck, out, seen: 0, status: String::new(), thought: (0, 0) };
        assert!(c.send("one\n".into()));
        // What the system holds for it fills up, and the write gives up.
        let late = std::time::Instant::now();
        assert!(writer.write_all(&vec![b'x'; 8 << 20]).is_err());
        assert!(late.elapsed() < Duration::from_secs(10));
        assert!(!c.send("two\n".into()), "its queue is full: dropped at once");
        assert!(writer.write_all(b"x").is_err(), "and its connection has ended");
    }
}
