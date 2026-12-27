//! A model provider for tests: a server on this machine that answers each
//! request with what a closure makes of it. The tests that use it are
//! ignored, as they need leave to open a loopback socket.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::config::Config;

pub(crate) enum Answer {
    /// A call to this tool, which cost a cent.
    Call(&'static str, Value),
    /// An answer without a call, as a summary is.
    Words(&'static str),
    Refused(u16),
    /// Reasoning that says the same without end.
    Rambling,
    /// Nothing, for as long as the caller waits.
    Silence,
}

pub(crate) struct Fake {
    pub(crate) url: String,
    asked: Arc<Mutex<Vec<Value>>>,
}

impl Fake {
    pub(crate) fn new(answer: impl Fn(&Value) -> Answer + Send + Sync + 'static) -> Self {
        let server = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let url = format!("http://{}/v1", server.local_addr().unwrap());
        let (asked, answer) = (Arc::new(Mutex::new(vec![])), Arc::new(answer));
        let seen = asked.clone();
        std::thread::spawn(move || {
            for socket in server.incoming().flatten() {
                let (seen, answer) = (seen.clone(), answer.clone());
                std::thread::spawn(move || serve(socket, &seen, &*answer));
            }
        });
        Self { url, asked }
    }

    /// Settings that use it, with this model.
    pub(crate) fn config(&self, model: &str) -> Config {
        let mut c = Config { settings_only: true, endpoint: self.url.clone(), notify: false, ..Config::default() };
        c.set_model(crate::config::Role::Cube, model);
        if cfg!(windows) {
            // Or its commands would add to the permissions of your own files.
            crate::access::Privilege::ALL.into_iter().for_each(|p| c.shell_access.set(p, crate::access::Level::Allow));
        }
        c
    }

    /// The same with a shell that asks nobody, agents, and no budget.
    pub(crate) fn with_agents(&self) -> Config {
        let mut c = Config { ask_commands: false, budget_per_hour: 0.0, ..self.config("m") };
        c.set_tool(crate::tools::NAME, true);
        c.set_tool(crate::subagent::TOOL, true);
        c
    }

    /// The requests so far, oldest first.
    pub(crate) fn asked(&self) -> Vec<Value> {
        self.asked.lock().unwrap().clone()
    }
}

/// A folder for a test's sessions, in one of the test's own that goes with
/// this: declare it before what uses it.
pub(crate) struct Temp(PathBuf, #[allow(dead_code)] crate::testing::Temp);

impl Temp {
    pub(crate) fn new(name: &str) -> Self {
        let dir = crate::testing::Temp::new(&format!("cube-{name}"));
        Self(dir.join("sessions"), dir)
    }
}

impl std::ops::Deref for Temp {
    type Target = PathBuf;
    fn deref(&self) -> &PathBuf {
        &self.0
    }
}

/// The turn of a request, from 0: the replies it has.
pub(crate) fn turn(request: &Value) -> usize {
    request["messages"].as_array().unwrap().iter().filter(|m| m["role"] == "assistant").count()
}

/// Everything the model was told in a request, as one text.
pub(crate) fn told(request: &Value) -> String {
    let mut out = String::new();
    for m in request["messages"].as_array().into_iter().flatten() {
        match &m["content"] {
            Value::String(s) => out += s,
            Value::Array(parts) => parts.iter().filter_map(|p| p["text"].as_str()).for_each(|t| out += t),
            _ => {}
        }
        out.push('\n');
    }
    out
}

/// Wait up to 10 s for `done`.
pub(crate) fn until(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(10), "never happened: {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn serve(socket: TcpStream, seen: &Mutex<Vec<Value>>, answer: &dyn Fn(&Value) -> Answer) {
    let mut r = BufReader::new(socket);
    let (mut first, mut length) = (String::new(), 0);
    if r.read_line(&mut first).is_err() {
        return;
    }
    loop {
        let mut line = String::new();
        if !matches!(r.read_line(&mut line), Ok(n) if n > 0) || line.trim().is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse().unwrap_or(0);
        }
    }
    let mut body = vec![0; length];
    if r.read_exact(&mut body).is_err() {
        return;
    }
    let mut socket = r.into_inner();
    let mut send = |status: u16, v: Value| {
        let v = v.to_string();
        let _ = write!(socket, "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{v}", v.len());
    };
    if first.starts_with("GET") {
        return send(200, json!({"data": [{"id": "m"}]}));
    }
    let request: Value = serde_json::from_slice(&body).unwrap_or_default();
    seen.lock().unwrap().push(request.clone());
    let message = |m: Value, why: &str| json!({"choices": [{"message": m, "finish_reason": why}], "usage": {"prompt_tokens": 10, "completion_tokens": 1, "cost": 0.01}});
    match answer(&request) {
        Answer::Call(name, args) => {
            let call = json!({"id": "c1", "type": "function", "function": {"name": name, "arguments": args.to_string()}});
            send(200, message(json!({"role": "assistant", "tool_calls": [call]}), "tool_calls"));
        }
        Answer::Words(text) => send(200, message(json!({"role": "assistant", "content": text}), "stop")),
        Answer::Rambling => {
            let event = json!({"choices": [{"delta": {"reasoning_content": "Wait, let me check the button again. "}}]});
            let _ = write!(socket, "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n");
            while write!(socket, "data: {event}\n\n").is_ok() {}
        }
        Answer::Refused(status) => send(status, json!({"error": {"message": "refused for a test"}})),
        // Until the caller hangs up.
        Answer::Silence => _ = socket.read(&mut [0; 1]),
    }
}
