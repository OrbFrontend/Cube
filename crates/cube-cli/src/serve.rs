//! Apps talk to Cube over a local socket: a desktop pet, a voice loop, a
//! script. JSON lines both ways; the protocol is in examples/README.md.
//!
//! Cube sends what it shows (`Shared`): a `status` line when anything in it
//! changes, and each new activity entry as a `log` line. A new client first
//! gets the status and the last `BACKLOG` entries. Clients send the same
//! commands the TUI does, and `hello` to say what they show the user. The
//! process at the other end counts as Cube's own from the moment it connects.
// Windows has no socket yet: only the tests use the shared parts there.
#![cfg_attr(not(unix), allow(dead_code))]

use std::path::PathBuf;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};

use cube_core::ambient::{self, Cmd, Entry, Frontend, Kind, Link, Pause, Shared, State};
use serde_json::{Value, json};

use crate::voice::Voice;

/// Where apps connect.
pub fn path() -> PathBuf {
    cube_core::config::dir().join("cube.sock")
}

/// Open the socket, and say in the activity log whether apps can connect.
/// Keep the result while Cube runs: dropping it removes the socket.
pub fn open(link: &Link, tx: Sender<Cmd>, voice: Voice) -> Option<Serving> {
    let reach = Reach { shared: link.shared.clone(), pause: link.pause.clone(), frontends: link.frontends.clone(), tx, voice };
    let (serving, text) = match imp::start(reach) {
        Ok(s) => (Some(s), format!("Apps can connect at {}", path().display())),
        Err(e) => (None, e),
    };
    link.shared.lock().unwrap().push_log(Entry { clock: ambient::clock(), kind: Kind::Info, text });
    serving
}

/// The socket, removed when this is dropped: the path, and the file's
/// inode, so a socket another Cube put there since stays.
pub struct Serving(PathBuf, u64);

#[cfg(unix)]
impl Drop for Serving {
    fn drop(&mut self) {
        use std::os::unix::fs::MetadataExt;
        if std::fs::metadata(&self.0).is_ok_and(|m| m.ino() == self.1) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
}

/// How many activity entries a new client gets.
const BACKLOG: usize = 100;

/// Everything in `Shared` but the log, as one line.
fn status(s: &Shared) -> Value {
    let (state, detail) = match s.shown_state() {
        State::Starting => ("starting", None),
        State::Unavailable(why) => ("unavailable", Some(why)),
        State::WaitingForApp(app) => ("waiting_for_app", Some(app)),
        State::Paused(how) => ("paused", Some(how)),
        State::Pausing => ("pausing", None),
        State::Resuming => ("resuming", None),
        State::Held(why) => ("held", Some(why)),
        State::Watching => ("watching", None),
        State::Yielding => ("yielding", None),
        State::Looking(view) => ("looking", Some(view.to_string())),
        State::Approval => ("approval", None),
        State::Question(q) => ("question", Some(q)),
        State::Acting => ("acting", None),
    };
    let approval = s.pending.as_ref().map(|a| {
        let scope = match a.scope {
            ambient::ApprovalScope::ActionBatch => "actions",
            ambient::ApprovalScope::ShellCommand => "shell",
        };
        let choices: Vec<Value> = a.scope.choices().iter().map(|(key, label)| json!({"key": key.to_string(), "label": label})).collect();
        json!({"id": a.id, "scope": scope, "question": a.question, "choices": choices})
    });
    let said: Vec<Value> = s.said.iter().chain(&s.sent).map(|(clock, text)| json!({"clock": clock, "text": text})).collect();
    json!({
        "type": "status",
        "state": state,
        "detail": detail,
        "front": s.front,
        "note": s.note,
        "model": s.model,
        "spent_hour": s.spent_hour,
        "spent_total": s.spent_total,
        "cost_unknown": s.cost_unknown,
        "looks": s.looks,
        "action_batches": s.action_batches,
        "approval": approval,
        "said": said,
        "unread": s.unread + s.sent.len(),
        "wake": s.wake.as_ref().map(|(at, check)| json!({"at": at, "check": check})),
        "voice": {"hearing": s.hearing.label(), "speaking": s.speaking},
    })
}

fn log_line(seq: u64, e: &Entry) -> Value {
    json!({"type": "log", "seq": seq, "clock": e.clock, "kind": e.kind.label(), "text": e.text})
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

/// What clients reach of the engine: the `Link` stays with the engine.
#[derive(Clone)]
struct Reach {
    shared: Arc<Mutex<Shared>>,
    pause: Arc<Pause>,
    frontends: Arc<Mutex<Vec<Frontend>>>,
    tx: Sender<Cmd>,
    voice: Voice,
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

/// Carry out one line from a client.
fn handle(line: &str, peer: &mut Peer, link: &Reach) -> Result<(), String> {
    let v: Value = serde_json::from_str(line).map_err(|e| format!("not a JSON object: {e}"))?;
    let text = || v["text"].as_str().ok_or_else(|| "needs \"text\"".to_string());
    let send = |cmd| link.tx.send(cmd).map_err(|_| "Cube has stopped".to_string());
    match v["type"].as_str().unwrap_or("") {
        "hello" => {
            let shows = v["shows"].as_array().map_or(Ok(vec![]), |a| a.iter().map(|n| notice(n.as_str().unwrap_or(""))).collect())?;
            let pid = v["pid"].as_i64().and_then(|p| i32::try_from(p).ok()).or(peer.pid);
            let name = v["name"].as_str().map(str::trim).filter(|n| !n.is_empty());
            peer.name = name.map_or(NO_NAME.into(), |n| n.chars().take(40).collect());
            let mut apps = link.frontends.lock().unwrap();
            apps.retain(|f| f.id != peer.id);
            apps.push(Frontend { id: peer.id, pid, shows });
        }
        "say" => {
            if let Some(cmd) = ambient::say(&link.shared, text()?) {
                send(cmd)?;
            }
        }
        "reply" => {
            // Only to an open question: a reply queued meanwhile would answer the next one.
            if !matches!(link.shared.lock().unwrap().state, State::Question(_)) {
                return Err("no question is open".into());
            }
            send(Cmd::Reply(text()?.to_string()))?;
        }
        "answer" => {
            let id = v["id"].as_u64().ok_or("needs the approval's \"id\"")?;
            // Only the open approval, with one of its keys: an answer can't
            // wait for the next approval, or stand for a choice it doesn't offer.
            let open = link.shared.lock().unwrap().pending.clone().filter(|a| a.id == id);
            let scope = open.ok_or_else(|| format!("approval {id} isn't open"))?.scope;
            let choice = v["choice"].as_str().unwrap_or("").trim().to_ascii_lowercase();
            let key = scope.choices().iter().map(|&(k, _)| k).find(|k| choice == k.to_string());
            let keys: Vec<String> = scope.choices().iter().map(|(k, _)| format!("{k:?}")).collect();
            send(Cmd::Answer(id, key.ok_or_else(|| format!("\"choice\" must be one of {}", keys.join(", ")))?))?;
        }
        "pause" => _ = link.pause.set(true, &peer.name),
        "resume" => _ = link.pause.set(false, &peer.name),
        "forget" => send(Cmd::Forget)?,
        "listen" => link.voice.listen(),
        "hush" => link.voice.hush(),
        "" => return Err("needs \"type\"".into()),
        other => return Err(format!("unknown type {other:?}")),
    }
    Ok(())
}

#[cfg(unix)]
mod imp {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use cube_core::ambient::Shared;

    use cube_core::ambient::Frontend;

    use super::{BACKLOG, NO_NAME, Peer, Reach, Serving, handle, log_line, path, status};

    /// How often `Shared` is read for news.
    const POLL: Duration = Duration::from_millis(50);
    /// A client that doesn't read for this long is dropped.
    const WRITE_TIMEOUT: Duration = Duration::from_secs(2);

    struct Client {
        id: u64,
        out: UnixStream,
        /// Has had the status and the backlog.
        greeted: bool,
    }

    type Clients = Arc<Mutex<Vec<Client>>>;

    pub fn start(reach: Reach) -> Result<Serving, String> {
        let path = path();
        if UnixStream::connect(&path).is_ok() {
            return Err(format!("Another Cube has the app socket {}: apps connect to it", path.display()));
        }
        let failed = |e: std::io::Error| format!("Apps can't connect: {} · {e}", path.display());
        // Only you: anything that connects can act as you. The folder is
        // closed first, so no one else reaches the socket before it is too.
        let dir = path.parent().expect("in Cube's folder");
        std::fs::create_dir_all(dir).map_err(failed)?;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).map_err(failed)?;
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).map_err(failed)?;
        let serving = Serving(path.clone(), std::fs::metadata(&path).map_err(failed)?.ino());
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).map_err(failed)?;
        let clients: Clients = Default::default();
        {
            let (shared, clients) = (reach.shared.clone(), clients.clone());
            std::thread::spawn(move || send_news(&shared, &clients));
        }
        std::thread::spawn(move || {
            let next = AtomicU64::new(1);
            for stream in listener.incoming().map_while(Result::ok) {
                let id = next.fetch_add(1, Ordering::SeqCst);
                let Ok(out) = stream.try_clone() else { continue };
                let _ = out.set_write_timeout(Some(WRITE_TIMEOUT));
                // Cube's own from now: before `hello`, or without one.
                let pid = peer_pid(&stream);
                reach.frontends.lock().unwrap().push(Frontend { id, pid, shows: vec![] });
                clients.lock().unwrap().push(Client { id, out, greeted: false });
                let (clients, reach) = (clients.clone(), reach.clone());
                std::thread::spawn(move || read(stream, Peer { id, pid, name: NO_NAME.into() }, &reach, &clients));
            }
        });
        Ok(serving)
    }

    /// Every `POLL`: what changed in `Shared`, to every client.
    fn send_news(shared: &Mutex<Shared>, clients: &Mutex<Vec<Client>>) {
        let mut seen = 0u64;
        let mut last = String::new();
        loop {
            std::thread::sleep(POLL);
            // No one to tell: a new client gets the status and backlog anyway.
            if clients.lock().unwrap().is_empty() {
                last.clear();
                continue;
            }
            let (now, news, backlog) = {
                let s = shared.lock().unwrap();
                let line = |(seq, e)| log_line(seq, e).to_string() + "\n";
                let news: String = s.entries_from(seen).map(line).collect();
                let backlog: String = s.entries_from(s.log_end().saturating_sub(BACKLOG as u64)).map(line).collect();
                seen = s.log_end();
                (status(&s).to_string() + "\n", news, backlog)
            };
            let changed = now != last;
            let mut cs = clients.lock().unwrap();
            cs.retain_mut(|c| {
                let out = if !c.greeted {
                    c.greeted = true;
                    format!("{now}{backlog}")
                } else if changed {
                    format!("{now}{news}")
                } else {
                    news.clone()
                };
                let ok = out.is_empty() || c.out.write_all(out.as_bytes()).is_ok();
                if !ok {
                    // Its reader ends too, and the app is no longer connected.
                    let _ = c.out.shutdown(std::net::Shutdown::Both);
                }
                ok
            });
            last = now;
        }
    }

    /// The process at the other end of the socket.
    fn peer_pid(s: &UnixStream) -> Option<i32> {
        use std::os::fd::AsRawFd;
        #[cfg(target_os = "macos")]
        {
            let mut pid: libc::pid_t = 0;
            let mut len = size_of::<libc::pid_t>() as libc::socklen_t;
            let r = unsafe { libc::getsockopt(s.as_raw_fd(), libc::SOL_LOCAL, libc::LOCAL_PEERPID, (&raw mut pid).cast(), &mut len) };
            (r == 0 && pid > 0).then_some(pid)
        }
        #[cfg(target_os = "linux")]
        {
            let mut cred = libc::ucred { pid: 0, uid: 0, gid: 0 };
            let mut len = size_of::<libc::ucred>() as libc::socklen_t;
            let r = unsafe { libc::getsockopt(s.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEERCRED, (&raw mut cred).cast(), &mut len) };
            (r == 0 && cred.pid > 0).then_some(cred.pid)
        }
    }

    /// One client's commands, until it goes.
    fn read(stream: UnixStream, mut peer: Peer, reach: &Reach, clients: &Mutex<Vec<Client>>) {
        let id = peer.id;
        for line in BufReader::new(stream).lines().map_while(Result::ok) {
            if line.trim().is_empty() {
                continue;
            }
            if let Err(e) = handle(&line, &mut peer, reach) {
                let reply = serde_json::json!({"type": "error", "text": e, "line": line}).to_string() + "\n";
                if let Some(c) = clients.lock().unwrap().iter_mut().find(|c| c.id == id) {
                    let _ = c.out.write_all(reply.as_bytes());
                }
            }
        }
        reach.frontends.lock().unwrap().retain(|f| f.id != id);
        clients.lock().unwrap().retain(|c| c.id != id);
    }

    #[cfg(test)]
    #[test]
    fn the_socket_names_the_process_at_the_other_end() {
        let (a, _b) = UnixStream::pair().unwrap();
        assert_eq!(peer_pid(&a), Some(std::process::id() as i32));
    }
}

#[cfg(not(unix))]
mod imp {
    use super::{Reach, Serving};

    pub fn start(_reach: Reach) -> Result<Serving, String> {
        Err("Apps can't connect to Cube on Windows yet".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reach() -> (Reach, std::sync::mpsc::Receiver<Cmd>) {
        let (tx, rx) = std::sync::mpsc::channel();
        let shared = Arc::new(Mutex::new(Shared::new()));
        let pause = shared.lock().unwrap().pause.clone();
        let voice = Voice::idle(shared.clone());
        (Reach { shared, pause, frontends: Default::default(), tx, voice }, rx)
    }

    #[test]
    fn hello_registers_the_app_once() {
        let (r, _rx) = reach();
        let mut peer = Peer { id: 3, pid: Some(41), name: "an app".into() };
        handle(r#"{"type":"hello","pid":42,"name":"Pet","shows":["reply","approval"]}"#, &mut peer, &r).unwrap();
        assert_eq!(peer.name, "Pet");
        handle(r#"{"type":"hello","pid":43,"shows":["question"]}"#, &mut peer, &r).unwrap();
        let apps = r.frontends.lock().unwrap();
        assert_eq!(apps.len(), 1, "a second hello replaces the first");
        assert_eq!((apps[0].id, apps[0].pid, apps[0].shows.clone()), (3, Some(43), vec![ambient::Notice::Question]));
        assert_eq!(peer.name, NO_NAME, "replaced too");
        drop(apps);
        handle(r#"{"type":"hello"}"#, &mut peer, &r).unwrap();
        assert_eq!(r.frontends.lock().unwrap()[0].pid, Some(41), "without a pid, the socket's");
    }

    #[test]
    fn commands_reach_the_engine() {
        let (r, rx) = reach();
        let mut peer = Peer { id: 1, pid: None, name: "Pet".into() };
        let answer = |id, choice: &str| handle(&json!({"type": "answer", "id": id, "choice": choice}).to_string(), &mut Peer { id: 1, pid: None, name: "Pet".into() }, &r);
        assert_eq!(answer(5, "y"), Err("approval 5 isn't open".into()), "none is open yet: never kept for the next");
        r.shared.lock().unwrap().pending = Some(ambient::Approval { id: 5, scope: ambient::ApprovalScope::ActionBatch, question: "Send?".into() });
        assert_eq!(answer(4, "y"), Err("approval 4 isn't open".into()));
        assert_eq!(answer(5, "stop"), Err("\"choice\" must be one of 'y', 'n'".into()));
        assert_eq!(answer(5, "s"), Err("\"choice\" must be one of 'y', 'n'".into()), "s is for shell commands only");
        answer(5, " Y ").unwrap();
        assert!(matches!(rx.try_recv(), Ok(Cmd::Answer(5, 'y'))));
        handle(r#"{"type":"say","text":"  hello  "}"#, &mut peer, &r).unwrap();
        assert!(matches!(rx.try_recv(), Ok(Cmd::Say(t, _)) if t == "hello"));
        handle(r#"{"type":"say","text":"   "}"#, &mut peer, &r).unwrap();
        assert!(rx.try_recv().is_err(), "blank says nothing");
        assert_eq!(handle(r#"{"type":"reply","text":"Notes"}"#, &mut peer, &r), Err("no question is open".into()));
        r.shared.lock().unwrap().state = State::Question("Which app?".into());
        handle(r#"{"type":"reply","text":"Notes"}"#, &mut peer, &r).unwrap();
        assert!(matches!(rx.try_recv(), Ok(Cmd::Reply(t)) if t == "Notes"));
        handle(r#"{"type":"pause"}"#, &mut peer, &r).unwrap();
        assert!(r.pause.is_on() && r.pause.how() == "Pet");
        assert_eq!(handle(r#"{"type":"answer","choice":"y"}"#, &mut peer, &r), Err("needs the approval's \"id\"".into()));
    }

    #[test]
    fn status_carries_the_open_approval() {
        let mut s = Shared::new();
        s.state = State::Approval;
        s.pending = Some(ambient::Approval { id: 9, scope: ambient::ApprovalScope::ShellCommand, question: "Run ls?".into() });
        let v = status(&s);
        assert_eq!(v["state"], "approval");
        assert_eq!(v["approval"]["id"], 9);
        assert_eq!(v["approval"]["scope"], "shell");
        assert_eq!(v["approval"]["choices"][1], json!({"key": "s", "label": "Allow shell for this session"}));
    }
}
