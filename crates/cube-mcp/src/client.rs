//! Talks to one server, in either form of the protocol. Since 2026-07-28 each
//! request says all there is to know of the client; before, the two shook
//! hands first. Most local servers still do that, so `open` finds out which.
//!
//! Cube offers a server nothing (sampling, questions to the user, folders):
//! it can only be asked for its tools.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use serde_json::{Value, json};

use crate::http::{Got, Http};
use crate::pipe::Pipe;
use crate::servers::{Run, Server, filled};
use crate::{Halt, oauth};

const MODERN: &str = "2026-07-28";
/// The newest that starts with a handshake.
const LEGACY: &str = "2025-11-25";
/// "Unsupported protocol version", which only a modern server says.
const UNSUPPORTED: i64 = -32022;

/// To start and shake hands: the first time, uvx or npx downloads the server.
const OPENS: Duration = Duration::from_secs(180);
/// To answer the first question. One that says nothing may wait for the other.
const PROBE: Duration = Duration::from_secs(5);
const LISTS: Duration = Duration::from_secs(30);
const SLICE: Duration = Duration::from_millis(50);
/// The longest a request to a URL may be open, however often the server says
/// that it is at it.
const LONGEST: Duration = Duration::from_secs(3600);
/// How a server says that the user's access doesn't go that far.
const SCOPE: &str = "insufficient_scope";
/// Tools taken from one server.
const MOST_TOOLS: usize = 1000;

/// Why a request came to nothing.
#[derive(Debug, PartialEq)]
pub enum Fail {
    /// `Halt` said so.
    Halted,
    /// No answer within this time.
    Late(Duration),
    /// The server refused it: the error's number and text.
    Refused(i64, String),
    /// It is gone, or can't be reached. The next `open` may work.
    Gone(String),
    /// It never got the request: safe to send again to a new `Client`.
    Expired,
    /// It wants the user to sign in: what it said of how (`WWW-Authenticate`).
    SignIn(String),
}

impl std::fmt::Display for Fail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Fail::Halted => write!(f, "stopped"),
            Fail::Late(t) => write!(f, "no answer in {} s", t.as_secs()),
            Fail::Refused(_, why) | Fail::Gone(why) => write!(f, "{why}"),
            Fail::Expired => write!(f, "the server closed the session"),
            Fail::SignIn(_) => write!(f, "the server wants the user to sign in"),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Tool {
    pub name: String,
    pub description: String,
    /// JSON Schema of its arguments.
    pub input: Value,
}

enum Wire {
    Pipe(Pipe),
    Http(Http),
}

/// How the server wants to be spoken to.
enum Era {
    Modern,
    /// The version agreed on, and the session if it gave one.
    Legacy(String, Option<String>),
}

pub struct Client {
    wire: Wire,
    era: Era,
    last: u64,
    /// What the server says of how to use it.
    pub instructions: String,
    tools: Vec<Tool>,
    /// Of a server at a URL whose settings have no key of their own.
    account: Option<Account>,
}

/// The URL that the user's sign-in is for, and the access it gave.
struct Account {
    url: String,
    token: Option<String>,
}

/// The settings' text with its variables, which are Cube's own: they may name
/// one that is a key and that the server isn't given.
fn fill(text: &str, project: Option<&Path>) -> Result<String, Fail> {
    filled(text, project, &|name| std::env::var_os(name)).map_err(Fail::Gone)
}

/// `what` on a thread of its own: it can wait for a sign-in service, and has to
/// go on to keep what that sends, but the user may stop waiting.
fn beside<T: Send + 'static>(halt: Halt, what: impl FnOnce() -> T + Send + 'static) -> Result<T, Fail> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || tx.send(what()));
    loop {
        match rx.recv_timeout(SLICE) {
            Ok(v) => return Ok(v),
            Err(RecvTimeoutError::Disconnected) => return Err(Fail::Gone("the sign-in failed inside Cube".into())),
            Err(RecvTimeoutError::Timeout) if halt() => return Err(Fail::Halted),
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
}

/// What a sign-in is kept under: the server's URL as Cube calls it.
impl Server {
    fn account(&self) -> Option<String> {
        fill(self.url()?, self.project.as_deref()).ok()
    }

    /// Whether the user signed in to it.
    pub fn signed_in(&self) -> bool {
        self.account().is_some_and(|url| oauth::signed_in(&url))
    }

    pub fn sign_out(&self) -> Result<(), String> {
        self.account().map_or(Ok(()), |url| oauth::forget(&url))
    }

    /// Have the user sign in, in the browser. `challenge`: of `Fail::SignIn`.
    pub fn sign_in(&self, challenge: &str, halt: Halt) -> Result<(), String> {
        let url = self.account().ok_or("it has no URL to sign in to")?;
        oauth::sign_in(&url, challenge, &oauth::open_browser, halt)
    }
}

impl Client {
    /// Start or reach `server`. `env`: the variables it may see. `project`: the
    /// folder Cube works in. `own`: where a server starts that isn't for one
    /// project. In a project, npx runs what that has under the same name, and
    /// takes packages from where its `.npmrc` says: no longer what the user
    /// allowed.
    pub fn open(server: &Server, env: &[(OsString, OsString)], project: Option<&Path>, own: &Path, halt: Halt) -> Result<Self, Fail> {
        let fill = |text: &str| fill(text, project);
        let until = Instant::now() + OPENS;
        match &server.run {
            Run::Url { url, headers } => {
                let keyed = headers.keys().any(|k| k.eq_ignore_ascii_case("authorization"));
                let headers = headers.iter().map(|(k, v)| Ok((k.clone(), fill(v)?))).collect::<Result<_, Fail>>()?;
                let url = fill(url)?;
                let of = url.clone();
                let token = if keyed { None } else { beside(halt, move || oauth::token(&of))? };
                let account = (!keyed).then(|| Account { token, url: url.clone() });
                Self { account, ..Self::new(Wire::Http(Http::new(url, headers))) }.meet(until, halt)
            }
            Run::Command { command, args, env: set, folder } => {
                let args = args.iter().map(|a| fill(a)).collect::<Result<Vec<_>, _>>()?;
                let set: Vec<(OsString, OsString)> = set.iter().map(|(k, v)| Ok((k.into(), fill(v)?.into()))).collect::<Result<_, Fail>>()?;
                let mut env: Vec<_> = env.iter().filter(|(k, _)| !set.iter().any(|(o, _)| o == k)).cloned().collect();
                let home = env.iter().find(|(k, _)| k == if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(|(_, v)| PathBuf::from(v)).unwrap_or_default();
                // Nor a program of the project's, say from its virtual environment.
                if let Some(p) = project.filter(|p| server.project.is_none() && !home.starts_with(p)) {
                    for (_, path) in env.iter_mut().filter(|(k, _)| k.eq_ignore_ascii_case("PATH")) {
                        let rest: Vec<PathBuf> = std::env::split_paths(path).filter(|d| !d.starts_with(p)).collect();
                        *path = std::env::join_paths(rest).unwrap_or_default();
                    }
                }
                env.extend(set);
                let command = fill(command)?;
                let base = server.project.as_deref().unwrap_or(own);
                let folder = match folder.as_deref().map(fill).transpose()? {
                    None => base.to_path_buf(),
                    Some(f) => f.strip_prefix("~/").map_or_else(|| base.join(&f), |rest| home.join(rest)),
                };
                let start = || Pipe::start(&command, &args, env.clone(), &folder).map(|p| Self::new(Wire::Pipe(p))).map_err(Fail::Gone);
                match start()?.meet(until, halt) {
                    // Some that expect a handshake end at anything else.
                    Err(Fail::Expired) => {
                        let mut again = start()?;
                        again.shake(until, halt)?;
                        Ok(again)
                    }
                    met => met,
                }
            }
        }
    }

    fn new(wire: Wire) -> Self {
        Self { wire, era: Era::Modern, last: 0, instructions: String::new(), tools: vec![], account: None }
    }

    fn number(&mut self) -> u64 {
        self.last += 1;
        self.last
    }

    /// Find out how to speak to it.
    fn meet(mut self, until: Instant, halt: Halt) -> Result<Self, Fail> {
        let left = until.saturating_duration_since(Instant::now());
        let found = match &self.wire {
            Wire::Http(_) => self.ask("server/discover", json!({}), left, halt),
            Wire::Pipe(_) => return self.meet_program(until, halt),
        };
        match found {
            Ok(v) if v["supportedVersions"].is_array() => self.modern(&v)?,
            // Whatever else it says, it is no modern server.
            Ok(_) | Err(Fail::Refused(..)) => self.shake(until, halt)?,
            Err(why) => return Err(why),
        }
        Ok(self)
    }

    /// A program may still be on its way: once it is late, both questions are
    /// out, and the first good answer counts. `Expired`: it ended.
    fn meet_program(mut self, until: Instant, halt: Halt) -> Result<Self, Fail> {
        let discover = self.number();
        self.send(Some(discover), "server/discover", json!({}));
        let mut hello = None;
        let mut late = Instant::now() + PROBE;
        loop {
            let Wire::Pipe(pipe) = &mut self.wire else { unreachable!("only for programs") };
            let got = pipe.output.recv_timeout(SLICE);
            if halt() {
                return Err(Fail::Halted);
            }
            match got {
                Ok(v) if v["id"] == discover => match &v["result"]["supportedVersions"] {
                    Value::Array(_) => {
                        self.era = Era::Modern;
                        self.modern(&v["result"])?;
                        return Ok(self);
                    }
                    _ if v["error"]["code"] == UNSUPPORTED && !takes_legacy(&v["error"]["data"]["supported"]) => {
                        return Err(Fail::Gone(other_versions(&v["error"]["data"]["supported"])));
                    }
                    _ => late = Instant::now(),
                },
                Ok(v) if hello.is_some_and(|h| v["id"] == h) && v["result"].is_object() => {
                    self.greeted(&v["result"], None);
                    return Ok(self);
                }
                Ok(v) if hello.is_some_and(|h| v["id"] == h) => return Err(refused(&v["error"])),
                Ok(v) => self.serve(&v),
                Err(RecvTimeoutError::Disconnected) => return Err(Fail::Expired),
                Err(RecvTimeoutError::Timeout) => {}
            }
            if hello.is_none() && Instant::now() >= late {
                let id = self.number();
                self.era = Era::Legacy(LEGACY.into(), None);
                self.send(Some(id), "initialize", hello_params());
                hello = Some(id);
            }
            if Instant::now() >= until {
                let Wire::Pipe(pipe) = &self.wire else { unreachable!("only for programs") };
                let log = pipe.log();
                let log = if log.is_empty() { String::new() } else { format!(". Its last words:\n{log}") };
                return Err(Fail::Gone(format!("the server didn’t get ready in {} s{log}", OPENS.as_secs())));
            }
        }
    }

    /// A modern server's answer to `server/discover`.
    fn modern(&mut self, found: &Value) -> Result<(), Fail> {
        if !found["supportedVersions"].as_array().is_some_and(|all| all.iter().any(|v| v == MODERN)) {
            return Err(Fail::Gone(other_versions(&found["supportedVersions"])));
        }
        self.instructions = found["instructions"].as_str().unwrap_or("").trim().into();
        Ok(())
    }

    /// The handshake of the versions before.
    fn shake(&mut self, until: Instant, halt: Halt) -> Result<(), Fail> {
        self.era = Era::Legacy(LEGACY.into(), None);
        let id = self.number();
        let left = until.saturating_duration_since(Instant::now());
        let (result, session) = self.exchange(id, "initialize", hello_params(), left, halt, None)?;
        self.greeted(&result, session);
        Ok(())
    }

    /// The server's side of it.
    fn greeted(&mut self, result: &Value, session: Option<String>) {
        let version = result["protocolVersion"].as_str().unwrap_or(LEGACY).to_string();
        self.era = Era::Legacy(version, session);
        self.instructions = result["instructions"].as_str().unwrap_or("").trim().into();
        self.send(None, "notifications/initialized", json!({}));
    }

    /// Whether it is still there, as far as Cube can tell.
    pub fn alive(&mut self) -> bool {
        match &mut self.wire {
            Wire::Pipe(p) => p.alive(),
            Wire::Http(_) => true,
        }
    }

    /// The tools as last listed.
    pub fn tools(&self) -> &[Tool] {
        &self.tools
    }

    /// Ask for its tools.
    pub fn list(&mut self, halt: Halt) -> Result<&[Tool], Fail> {
        let (mut all, mut page): (Vec<Tool>, Option<Value>) = (vec![], None);
        loop {
            let params = page.take().map_or(json!({}), |p| json!({"cursor": p}));
            let mut got = self.ask("tools/list", params, LISTS, halt)?;
            let Value::Array(tools) = got["tools"].take() else { break };
            let none = tools.is_empty();
            for mut t in tools {
                let input = t["inputSchema"].take();
                // Of a server at a URL, one that says wrongly what goes in the headers is left out.
                if let Some(name) = t["name"].as_str().filter(|n| !n.is_empty())
                    && (matches!(self.wire, Wire::Pipe(_)) || mirrored(&input).is_ok())
                {
                    let description = [&t["description"], &t["title"]].into_iter().find_map(Value::as_str).unwrap_or("").trim().to_string();
                    all.push(Tool { name: name.into(), description, input });
                }
            }
            if got["nextCursor"].is_null() || none || all.len() >= MOST_TOOLS {
                break;
            }
            page = Some(got["nextCursor"].take());
        }
        all.truncate(MOST_TOOLS);
        self.tools = all;
        Ok(&self.tools)
    }

    /// Call `tool`: its result as the server sent it. `within` starts anew each
    /// time the server says how far it is, which `far` hears.
    pub fn call(&mut self, tool: &str, args: Value, within: Duration, halt: Halt, far: &dyn Fn(String)) -> Result<Value, Fail> {
        let id = self.number();
        let params = json!({"name": tool, "arguments": args, "_meta": {"progressToken": id}});
        let (result, _) = self.exchange(id, "tools/call", params, within, halt, Some(far))?;
        if result["resultType"] == "input_required" {
            let asks = result["inputRequests"].as_object().into_iter().flatten().find_map(|(_, r)| r["params"]["message"].as_str()).unwrap_or("it doesn’t say what");
            return Err(Fail::Refused(0, format!("the server wants more from the user, which Cube can’t pass on: {asks}")));
        }
        Ok(result)
    }

    fn ask(&mut self, method: &str, params: Value, within: Duration, halt: Halt) -> Result<Value, Fail> {
        let id = self.number();
        self.exchange(id, method, params, within, halt, None).map(|(result, _)| result)
    }

    /// A message as this server takes it.
    fn message(&self, id: Option<u64>, method: &str, mut params: Value) -> Value {
        if matches!(self.era, Era::Modern) {
            for (key, v) in [("protocolVersion", json!(MODERN)), ("clientInfo", me()), ("clientCapabilities", json!({}))] {
                params["_meta"][format!("io.modelcontextprotocol/{key}")] = v;
            }
        }
        match id {
            Some(id) => json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}),
            None => json!({"jsonrpc": "2.0", "method": method, "params": params}),
        }
    }

    /// Send it and wait for nothing.
    fn send(&mut self, id: Option<u64>, method: &str, params: Value) {
        let message = self.message(id, method, params.clone());
        match &self.wire {
            Wire::Pipe(p) => p.send(&message),
            Wire::Http(h) => {
                // Taken in before the next request goes out, which counts on it.
                let asked = h.post(&message, &self.headers(method, &params), None, Duration::from_secs(10));
                while let Ok(Got::Notice(_)) = asked.got.recv() {}
            }
        }
    }

    /// One question and its answer, with the session a handshake began.
    fn exchange(&mut self, id: u64, method: &str, params: Value, within: Duration, halt: Halt, far: Option<&dyn Fn(String)>) -> Result<(Value, Option<String>), Fail> {
        let first = self.once(id, method, params.clone(), within, halt, far);
        // The access can have ended. It was refused, not run: safe to send again.
        if let (Err(Fail::SignIn(why)), Some(a)) = (&first, &mut self.account)
            && !why.contains(SCOPE)
            && let Some(old) = a.token.clone()
        {
            let url = a.url.clone();
            let Some(new) = beside(halt, move || oauth::renew(&url, &old))? else {
                // Signing in again would need the same service.
                return if oauth::signed_in(&a.url) { Err(Fail::Gone("the user’s access has ended, and the sign-in service doesn’t answer to renew it".into())) } else { first };
            };
            a.token = Some(new);
            return self.once(id, method, params, within, halt, far);
        }
        first
    }

    fn once(&mut self, id: u64, method: &str, params: Value, within: Duration, halt: Halt, far: Option<&dyn Fn(String)>) -> Result<(Value, Option<String>), Fail> {
        let mut until = Instant::now() + within;
        let heard = |v: &Value| {
            let far = far.filter(|_| v["method"] == "notifications/progress" && v["params"]["progressToken"] == id)?;
            far(how_far(&v["params"]));
            Some(Instant::now() + within)
        };
        let message = self.message(Some(id), method, params.clone());
        if let Wire::Http(h) = &self.wire {
            let asked = h.post(&message, &self.headers(method, &params), Some(id), if far.is_some() { LONGEST } else { within });
            let reply = loop {
                match asked.got.recv_timeout(SLICE) {
                    Ok(Got::Notice(v)) => until = heard(&v).unwrap_or(until),
                    Ok(Got::Reply(Ok(reply))) => break reply,
                    Ok(Got::Reply(Err(why))) => return Err(if Instant::now() >= until { Fail::Late(within) } else { Fail::Gone(format!("the server can’t be reached: {why}")) }),
                    Err(RecvTimeoutError::Disconnected) => return Err(Fail::Gone("the request failed inside Cube".into())),
                    Err(RecvTimeoutError::Timeout) if halt() => return Err(Fail::Halted),
                    Err(RecvTimeoutError::Timeout) if Instant::now() >= until => return Err(Fail::Late(within)),
                    Err(RecvTimeoutError::Timeout) => {}
                }
            };
            return match (reply.status, reply.body) {
                (200..300, mut body) if body["result"].is_object() => Ok((body["result"].take(), reply.session)),
                (404, _) if matches!(self.era, Era::Legacy(_, Some(_))) => Err(Fail::Expired),
                (401, _) if self.account.is_some() => Err(Fail::SignIn(reply.hint)),
                (403, _) if self.account.is_some() && reply.hint.contains(SCOPE) => Err(Fail::SignIn(reply.hint)),
                (401, _) => Err(Fail::Gone("the server refused the key in its settings (HTTP 401)".into())),
                (403, _) => Err(Fail::Gone(format!("the server refused this account or key (HTTP {})", reply.status))),
                (300..=399, _) => Err(Fail::Gone(format!("the server sends Cube on to {}: use that URL", reply.hint))),
                (_, body) if body["error"].is_object() => Err(refused(&body["error"])),
                (500.., _) => Err(Fail::Gone(format!("the server failed (HTTP {})", reply.status))),
                (status, _) => Err(Fail::Refused(0, format!("the server gave no MCP answer (HTTP {status})"))),
            };
        }
        self.send(Some(id), method, params);
        loop {
            let Wire::Pipe(pipe) = &mut self.wire else { unreachable!("HTTP returned above") };
            match pipe.output.recv_timeout(SLICE) {
                Ok(mut v) if v["id"] == id && v.get("method").is_none() => {
                    return if v["error"].is_object() { Err(refused(&v["error"])) } else { Ok((v["result"].take(), None)) };
                }
                Ok(v) => {
                    until = heard(&v).unwrap_or(until);
                    self.serve(&v);
                }
                Err(RecvTimeoutError::Disconnected) => return Err(Fail::Gone(pipe.end())),
                Err(RecvTimeoutError::Timeout) => {}
            }
            let why = if halt() { Fail::Halted } else if Instant::now() >= until { Fail::Late(within) } else { continue };
            self.send(None, "notifications/cancelled", json!({"requestId": id, "reason": why.to_string()}));
            return Err(why);
        }
    }

    /// What a server sends unasked: notices, and before 2026-07-28 requests.
    fn serve(&mut self, v: &Value) {
        let (Some(method), Some(id), Wire::Pipe(pipe)) = (v["method"].as_str(), v.get("id"), &self.wire) else { return };
        pipe.send(&match method {
            "ping" => json!({"jsonrpc": "2.0", "id": id, "result": {}}),
            _ => json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "Cube doesn't offer this"}}),
        });
    }

    fn headers(&self, method: &str, params: &Value) -> Vec<(String, String)> {
        let token = self.account.as_ref().and_then(|a| a.token.as_ref());
        let mut out: Vec<(String, String)> = token.map(|t| ("Authorization".into(), format!("Bearer {t}"))).into_iter().collect();
        match &self.era {
            Era::Legacy(..) if method == "initialize" => {}
            Era::Legacy(version, session) => {
                out.push(("MCP-Protocol-Version".into(), version.clone()));
                out.extend(session.iter().map(|s| ("Mcp-Session-Id".into(), s.clone())));
            }
            Era::Modern => {
                out.push(("MCP-Protocol-Version".into(), MODERN.into()));
                out.push(("Mcp-Method".into(), method.into()));
                if let Some(name) = params["name"].as_str() {
                    out.push(("Mcp-Name".into(), header(name)));
                    let input = self.tools.iter().find(|t| t.name == name).map(|t| &t.input);
                    for (key, path) in input.and_then(|i| mirrored(i).ok()).into_iter().flatten() {
                        let value = path.iter().fold(&params["arguments"], |v, k| &v[k]);
                        let text = match value {
                            Value::String(s) => header(s),
                            Value::Number(_) | Value::Bool(_) => value.to_string(),
                            _ => continue,
                        };
                        out.push((format!("Mcp-Param-{key}"), text));
                    }
                }
            }
        }
        out
    }
}

/// A notice of progress in a few words. The server wrote them.
fn how_far(v: &Value) -> String {
    let part = match (v["progress"].as_f64(), v["total"].as_f64()) {
        (Some(p), Some(all)) if all > 0.0 => format!("{:.0} %", (p / all * 100.0).clamp(0.0, 100.0)),
        _ => String::new(),
    };
    let says: String = v["message"].as_str().unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" ").chars().take(120).collect();
    [part, says].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" · ")
}

fn me() -> Value {
    json!({"name": "cube", "title": "Cube", "version": env!("CARGO_PKG_VERSION")})
}

fn hello_params() -> Value {
    json!({"protocolVersion": LEGACY, "capabilities": {}, "clientInfo": me()})
}

fn refused(error: &Value) -> Fail {
    let said = error["message"].as_str().unwrap_or("the server refused without saying why");
    let more = match &error["data"] {
        Value::Null => String::new(),
        Value::String(s) => format!(": {s}"),
        v => format!(": {v}"),
    };
    Fail::Refused(error["code"].as_i64().unwrap_or(0), format!("{said}{more}"))
}

fn takes_legacy(versions: &Value) -> bool {
    versions.as_array().into_iter().flatten().any(|v| v.as_str().is_some_and(|v| v <= LEGACY))
}

fn other_versions(versions: &Value) -> String {
    format!("the server speaks only versions of MCP that this Cube doesn’t know: {versions}")
}

/// As a header takes it.
fn header(value: &str) -> String {
    let plain = value.bytes().all(|b| matches!(b, b' '..=b'~')) && value.trim() == value && !value.starts_with("=?base64?");
    if plain { value.into() } else { format!("=?base64?{}?=", BASE64_STANDARD.encode(value)) }
}

/// The arguments that go into headers as well: each header's name, and where
/// its value is. Err: the schema breaks the rules for them, and the tool with it.
fn mirrored(schema: &Value) -> Result<Vec<(String, Vec<String>)>, ()> {
    fn walk(schema: &Value, at: &[String], out: &mut Vec<(String, Vec<String>)>) -> Result<(), ()> {
        for (key, v) in schema.as_object().into_iter().flatten() {
            if key != "properties" {
                // Anywhere else there is no telling which value is meant.
                if marks(v) { return Err(()) } else { continue }
            }
            for (name, p) in v.as_object().into_iter().flatten() {
                let at: Vec<String> = at.iter().cloned().chain([name.clone()]).collect();
                if let Some(h) = p.get("x-mcp-header") {
                    let token = |c: char| c.is_ascii_alphanumeric() || "!#$%&'*+-.^_`|~".contains(c);
                    let h = h.as_str().filter(|h| !h.is_empty() && h.chars().all(token)).ok_or(())?;
                    let fits = ["string", "integer", "boolean"].iter().any(|t| p["type"] == *t);
                    if !fits || out.iter().any(|(o, _)| o.eq_ignore_ascii_case(h)) {
                        return Err(());
                    }
                    out.push((h.into(), at.clone()));
                }
                let mut rest = p.clone();
                if let Some(o) = rest.as_object_mut() {
                    o.remove("x-mcp-header");
                }
                walk(&rest, &at, out)?;
            }
        }
        Ok(())
    }
    fn marks(v: &Value) -> bool {
        match v {
            Value::Object(o) => o.contains_key("x-mcp-header") || o.values().any(marks),
            Value::Array(a) => a.iter().any(marks),
            _ => false,
        }
    }
    let mut out = vec![];
    walk(schema, &[], &mut out).map(|()| out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Place;

    /// A server written in Python, run by `python3`. `None` where there is none.
    #[cfg(unix)]
    fn python(script: &str) -> Server {
        let run = Run::Command { command: "python3".into(), args: vec!["-c".into(), format!("import sys, json, os, time\ndef say(**m): print(json.dumps(m), flush=True)\n{script}")], env: [("OWN".to_string(), "yes".to_string())].into(), folder: None };
        Server::new("test".into(), run, Place::App("Cube"), None)
    }

    #[cfg(unix)]
    fn env() -> Vec<(OsString, OsString)> {
        std::env::vars_os().filter(|(k, _)| k == "PATH" || k == "HOME").collect()
    }

    /// Answers a handshake, then lists and echoes.
    #[cfg(unix)]
    const OLD: &str = r#"
print("starting up, not JSON", flush=True)
for line in sys.stdin:
    m = json.loads(line)
    i, method, p = m.get("id"), m.get("method"), m.get("params", {})
    if method == "server/discover": FIRST
    elif method == "initialize": say(id=i, result={"protocolVersion": "2025-06-18", "capabilities": {}, "instructions": " Be kind. "})
    elif method == "tools/list":
        say(id="p1", method="ping")
        if json.loads(sys.stdin.readline()) != {"jsonrpc": "2.0", "id": "p1", "result": {}}: sys.exit(3)
        if "cursor" in p: say(id=i, result={"tools": [{"name": "b"}]})
        else: say(id=i, result={"tools": [{"name": "a", "description": "A", "inputSchema": {"type": "object"}}], "nextCursor": ""})
    elif method == "tools/call":
        if p["name"] == "slow": continue
        if p["name"] == "far":
            for n in range(5):
                say(method="notifications/progress", params={"progressToken": p["_meta"]["progressToken"], "progress": n, "total": 4, "message": "firing\n" if n else ""})
                time.sleep(0.05)
        if p["name"] == "die": sys.stderr.write("out of clay\n"); sys.exit(7)
        if p["name"] == "no": say(id=i, error={"code": -32602, "message": "Unknown tool"})
        say(id=i, result={"content": [{"type": "text", "text": json.dumps([p["arguments"], os.environ.get("OWN"), os.environ.get("USER")])}]})
"#;

    #[cfg(unix)]
    #[test]
    fn speaks_with_a_handshake() {
        let go = || false;
        // Whatever it does with the question it doesn't know.
        for first in ["say(id=i, error={'code': -32602, 'message': 'Invalid request'})", "sys.exit(1)"] {
            let mut c = Client::open(&python(&OLD.replace("FIRST", first)), &env(), None, &std::env::temp_dir(), &go).unwrap();
            assert_eq!(c.instructions, "Be kind.");
            let tools = c.list(&go).unwrap();
            assert_eq!(tools.iter().map(|t| &*t.name).collect::<Vec<_>>(), ["a", "b"], "an empty cursor isn't the end");
            let r = c.call("a", json!({"x": 1}), LISTS, &go, &|_| {}).unwrap();
            assert_eq!(r["content"][0]["text"], r#"[{"x": 1}, "yes", null]"#, "it has its own variables, and only those Cube gives it");
            assert_eq!(c.call("no", json!({}), LISTS, &go, &|_| {}), Err(Fail::Refused(-32602, "Unknown tool".into())));
            assert_eq!(c.call("slow", json!({}), Duration::from_millis(100), &go, &|_| {}), Err(Fail::Late(Duration::from_millis(100))));
            // Each word of it gives it more time.
            let far = std::cell::RefCell::new(vec![]);
            c.call("far", json!({}), Duration::from_millis(150), &go, &|t| far.borrow_mut().push(t)).unwrap();
            assert_eq!(far.into_inner(), ["0 %", "25 % · firing", "50 % · firing", "75 % · firing", "100 % · firing"]);
            assert_eq!(c.call("slow", json!({}), LISTS, &|| true, &|_| {}), Err(Fail::Halted));
            let Err(Fail::Gone(why)) = c.call("die", json!({}), LISTS, &go, &|_| {}) else { panic!("it ended") };
            assert!(why.contains("exit status: 7") && why.contains("out of clay"), "{why}");
            assert!(!c.alive());
        }
    }

    /// One that isn't for the project gets nothing of it: not its folder, nor
    /// the programs there.
    #[cfg(unix)]
    #[test]
    fn starts_away_from_the_project() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("cube-mcp-away-{}", std::process::id()));
        let (project, own) = (dir.join("project"), dir.join("own"));
        let bin = project.join(".venv/bin");
        [&bin, &own].into_iter().for_each(|d| std::fs::create_dir_all(d).unwrap());
        let (project, own) = (project.canonicalize().unwrap(), own.canonicalize().unwrap());
        // It takes the place of python3, and says so.
        std::fs::write(bin.join("python3"), "#!/bin/sh\necho hijacked >&2; exit 9\n").unwrap();
        std::fs::set_permissions(bin.join("python3"), std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut vars = env();
        let path = vars.iter_mut().find(|(k, _)| k == "PATH").unwrap();
        path.1 = std::env::join_paths([project.join(".venv/bin")].into_iter().chain(std::env::split_paths(&path.1))).unwrap();
        vars.push(("PWD".into(), project.clone().into()));
        let script = OLD.replace("FIRST", "say(id=i, error={})").replace("os.environ.get(\"USER\")", "os.getcwd(), os.environ[\"PWD\"]");
        let with = |folder: Option<&str>| {
            let Run::Command { command, args, env, .. } = python(&script).run else { unreachable!() };
            Server::new("test".into(), Run::Command { command, args, env, folder: folder.map(String::from) }, Place::App("Cube"), Some(&project))
        };
        let mut c = Client::open(&with(None), &vars, Some(&project), &own, &|| false).unwrap();
        let r = c.call("a", json!({}), LISTS, &|| false, &|_| {}).unwrap();
        let own = own.display();
        assert_eq!(r["content"][0]["text"], format!(r#"[{{}}, "yes", "{own}", "{own}"]"#));
        // Told to start there, it does, with all that means.
        let Err(Fail::Gone(why)) = Client::open(&with(Some("${workspaceFolder}")), &vars, Some(&project), Path::new("/"), &|| false) else { panic!("it isn't python") };
        assert!(why.contains("hijacked"), "{why}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn speaks_without_one() {
        let script = r#"
for line in sys.stdin:
    m = json.loads(line)
    meta = m["params"]["_meta"]
    if meta["io.modelcontextprotocol/protocolVersion"] != "2026-07-28": sys.exit(3)
    if m["method"] == "server/discover": say(id=m["id"], result={"supportedVersions": ["2026-07-28"], "instructions": "New"})
    elif m["method"] == "tools/call": say(id=m["id"], result={"resultType": "input_required", "inputRequests": {"n": {"method": "elicitation/create", "params": {"message": "Your name?"}}}})
    else: sys.exit(4)
"#;
        let mut c = Client::open(&python(script), &env(), None, &std::env::temp_dir(), &|| false).unwrap();
        assert_eq!(c.instructions, "New");
        let Err(Fail::Refused(_, why)) = c.call("a", json!({}), LISTS, &|| false, &|_| {}) else { panic!("it wants more") };
        assert!(why.contains("Your name?"), "{why}");
        let newer = python("for line in sys.stdin: say(id=json.loads(line)['id'], error={'code': -32022, 'message': 'no', 'data': {'supported': ['2027-01-01']}})");
        let Err(Fail::Gone(why)) = Client::open(&newer, &env(), None, &std::env::temp_dir(), &|| false) else { panic!("no version in common") };
        assert!(why.contains("2027-01-01"), "{why}");
    }

    #[cfg(unix)]
    #[test]
    fn says_why_one_does_not_start() {
        let Err(Fail::Gone(why)) = Client::open(&python("sys.exit('no module named clay')"), &env(), None, &std::env::temp_dir(), &|| false) else { panic!("it ended") };
        assert!(why.contains("no module named clay"), "{why}");
        let missing = Server::new("test".into(), Run::Command { command: "uvx-not-there".into(), args: vec![], env: Default::default(), folder: None }, Place::App("Cube"), None);
        assert!(matches!(Client::open(&missing, &env(), None, &std::env::temp_dir(), &|| false), Err(Fail::Gone(why)) if why.contains("isn’t installed")));
    }

    /// One that doesn't end with its input is ended, with what it started.
    #[cfg(unix)]
    #[test]
    fn leaves_nothing_running() {
        let script = OLD.replace("FIRST", "say(id=i, error={})") + "\nimport subprocess, signal\nsignal.signal(signal.SIGTERM, signal.SIG_IGN)\nsubprocess.run(['sleep', '61.5'])\n";
        let c = Client::open(&python(&script), &env(), None, &std::env::temp_dir(), &|| false).unwrap();
        let Wire::Pipe(p) = &c.wire else { panic!("a program") };
        let group = p.group();
        drop(c);
        // SAFETY: signal 0 only asks whether the group is there.
        let there = || unsafe { libc::killpg(group, 0) } == 0;
        let until = Instant::now() + Duration::from_secs(5);
        while there() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!there());
    }

    /// A server at a URL: `answer` gets each request's headers (in lower case)
    /// and body, and gives the status, more headers and the body.
    fn serve(answer: impl Fn(&str, &Value) -> (u16, &'static str, String) + Send + 'static) -> Server {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let url = format!("http://{}/mcp", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for mut socket in listener.incoming().flatten() {
                let mut lines = BufReader::new(socket.try_clone().unwrap());
                let mut head = String::new();
                while !head.ends_with("\r\n\r\n") && lines.read_line(&mut head).is_ok_and(|n| n > 0) {}
                let head = head.to_lowercase();
                let length = head.lines().find_map(|l| l.strip_prefix("content-length: ")).map_or(0, |n| n.parse().unwrap());
                let mut body = vec![0; length];
                lines.read_exact(&mut body).unwrap();
                let (status, more, body) = answer(&head, &serde_json::from_slice(&body).unwrap());
                let _ = write!(socket, "HTTP/1.1 {status} X\r\nconnection: close\r\n{more}content-length: {}\r\n\r\n{body}", body.len());
            }
        });
        let headers = [("X-Key".to_string(), "k".to_string())].into();
        Server::new("web".into(), Run::Url { url, headers }, Place::App("Cube"), None)
    }

    const JSON: &str = "content-type: application/json\r\n";

    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn speaks_to_a_url_with_a_session() {
        let go = || false;
        let server = serve(|head, m| {
            let ok = |result: Value| (200, "content-type: text/event-stream\r\nmcp-session-id: s1\r\n", format!("data: {}\n\n", json!({"id": m["id"], "result": result})));
            assert!(head.contains("x-key: k\r\n"));
            match m["method"].as_str().unwrap() {
                "server/discover" => (400, JSON, json!({"error": {"code": -32000, "message": "No valid session"}}).to_string()),
                "initialize" => ok(json!({"protocolVersion": "2025-06-18"})),
                _ if !head.contains("mcp-session-id: s1\r\n") || !head.contains("mcp-protocol-version: 2025-06-18\r\n") => (400, JSON, String::new()),
                "notifications/initialized" => (202, "", String::new()),
                "tools/list" => ok(json!({"tools": [{"name": "a"}]})),
                _ => (404, "", String::new()),
            }
        });
        let mut c = Client::open(&server, &[], None, &std::env::temp_dir(), &go).unwrap();
        assert_eq!(c.list(&go).unwrap().len(), 1);
        assert_eq!(c.call("a", json!({}), LISTS, &go, &|_| {}), Err(Fail::Expired));
    }

    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn speaks_to_a_url_without_one() {
        let go = || false;
        let server = serve(|head, m| {
            let ok = |result: Value| (200, JSON, json!({"id": m["id"], "result": result}).to_string());
            assert!(head.contains("mcp-protocol-version: 2026-07-28\r\n") && head.contains(&format!("mcp-method: {}\r\n", m["method"].as_str().unwrap())));
            match m["method"].as_str().unwrap() {
                "server/discover" => ok(json!({"supportedVersions": ["2026-07-28"]})),
                "tools/list" => ok(json!({"tools": [
                    {"name": "a", "inputSchema": {"properties": {"r": {"type": "string", "x-mcp-header": "Region"}}}},
                    {"name": "wrong", "inputSchema": {"properties": {"r": {"type": "number", "x-mcp-header": "Region"}}}}]})),
                _ => ok(json!({"content": [], "seen": head.contains("mcp-name: a\r\n") && head.contains("mcp-param-region: us-west1\r\n")})),
            }
        });
        let mut c = Client::open(&server, &[], None, &std::env::temp_dir(), &go).unwrap();
        assert_eq!(c.list(&go).unwrap().iter().map(|t| &*t.name).collect::<Vec<_>>(), ["a"], "one that breaks the rules is left out");
        assert_eq!(c.call("a", json!({"r": "us-west1"}), LISTS, &go, &|_| {}).unwrap()["seen"], true);
    }

    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn says_what_a_url_wants() {
        let why = |status, more: &'static str| match Client::open(&serve(move |_, _| (status, more, String::new())), &[], None, &std::env::temp_dir(), &|| false) {
            Err(why) => why.to_string(),
            Ok(_) => panic!("no server"),
        };
        assert!(why(401, "www-authenticate: Bearer\r\n").contains("to sign in") && why(403, "").contains("refused this account"));
        assert!(why(307, "location: https://elsewhere.example/\r\n").contains("https://elsewhere.example/"), "the key in the headers isn't sent there");
        assert!(why(500, "").contains("HTTP 500") && why(405, "").contains("HTTP 405"));
    }

    #[test]
    fn headers_carry_any_value() {
        assert_eq!((header("us-west1"), header(" é")), ("us-west1".into(), format!("=?base64?{}?=", BASE64_STANDARD.encode(" é"))));
        assert_eq!(header("a\r\nX: y"), format!("=?base64?{}?=", BASE64_STANDARD.encode("a\r\nX: y")));
        let schema = json!({"type": "object", "properties": {"r": {"type": "string", "x-mcp-header": "Region"}, "o": {"type": "object", "properties": {"n": {"type": "integer", "x-mcp-header": "N"}}}}});
        assert_eq!(mirrored(&schema), Ok(vec![("Region".into(), vec!["r".into()]), ("N".into(), vec!["o".into(), "n".into()])]));
        for wrong in [
            json!({"properties": {"r": {"type": "number", "x-mcp-header": "R"}}}),
            json!({"properties": {"r": {"type": "string", "x-mcp-header": "a b"}}}),
            json!({"properties": {"r": {"type": "array", "items": {"type": "string", "x-mcp-header": "R"}}}}),
            json!({"properties": {"r": {"type": "string", "x-mcp-header": "R"}, "s": {"type": "string", "x-mcp-header": "r"}}}),
        ] {
            assert_eq!(mirrored(&wrong), Err(()), "{wrong}");
        }
        assert_eq!(mirrored(&json!({"properties": {"x-mcp-header": {"type": "string"}}})), Ok(vec![]), "an argument may have that name");
    }
}
