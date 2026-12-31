//! A server that is reached at a URL: each message is a POST, answered with
//! JSON or a stream of events that ends in the answer.
//!
//! A request runs on a thread of its own, so pausing Cube needn't wait for it.

use std::io::{BufRead, BufReader, Read};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use serde_json::Value;

pub(crate) struct Http {
    url: String,
    /// Those of its settings, with every request.
    headers: Vec<(String, String)>,
    agent: ureq::Agent,
}

/// What came back. `body` is Null when it wasn't JSON.
pub(crate) struct Reply {
    pub status: u16,
    pub session: Option<String>,
    pub body: Value,
    /// Where it asks for a sign-in, or sends requests on to.
    pub hint: String,
}

pub(crate) enum Got {
    /// On the way, such as how far it is.
    Notice(Value),
    /// The end.
    Reply(Result<Reply, String>),
}

/// Dropped, the request is given up: the server takes that as a cancellation.
pub(crate) struct Asked {
    pub got: Receiver<Got>,
    over: Arc<AtomicBool>,
}

impl Drop for Asked {
    fn drop(&mut self) {
        self.over.store(true, Ordering::Relaxed);
    }
}

impl Http {
    pub fn new(url: String, headers: Vec<(String, String)>) -> Self {
        // Not followed elsewhere: the headers can hold a key.
        let agent = cube_http::to(&url).http_status_as_error(false).max_redirects(0).timeout_connect(Some(Duration::from_secs(15))).build().new_agent();
        Self { url, headers, agent }
    }

    /// Send `message`, whose answer has the number `id`, if one comes.
    pub fn post(&self, message: &Value, headers: &[(String, String)], id: Option<u64>, within: Duration) -> Asked {
        let (tx, got) = channel();
        let over = Arc::new(AtomicBool::new(false));
        let mut req = self.agent.post(&self.url).config().timeout_global(Some(within)).build().header("Content-Type", "application/json").header("Accept", "application/json, text/event-stream");
        for (k, v) in self.headers.iter().chain(headers) {
            req = req.header(k, v);
        }
        let (body, stop) = (message.to_string(), over.clone());
        std::thread::spawn(move || {
            let notice = |v| _ = tx.send(Got::Notice(v));
            let reply = req.send(body.as_bytes()).map_err(|e| e.to_string()).and_then(|resp| read(resp, id, &stop, &notice));
            let _ = tx.send(Got::Reply(reply));
        });
        Asked { got, over }
    }
}

fn read(mut resp: ureq::http::Response<ureq::Body>, id: Option<u64>, over: &AtomicBool, notice: &dyn Fn(Value)) -> Result<Reply, String> {
    let header = |name: &str| resp.headers().get(name).and_then(|v| v.to_str().ok()).map(String::from);
    let (status, session) = (resp.status().as_u16(), header("mcp-session-id"));
    let events = header("content-type").is_some_and(|t| t.trim_start().to_ascii_lowercase().starts_with("text/event-stream"));
    // It can say more than one way to sign in, each in a header of its own.
    let hint = if status < 400 { "location" } else { "www-authenticate" };
    let hint = resp.headers().get_all(hint).iter().filter_map(|v| v.to_str().ok()).collect::<Vec<_>>().join(", ");
    let reader = resp.body_mut().as_reader().take(super::LARGEST);
    let body = if events { answer(BufReader::new(reader), id, over, notice)? } else { serde_json::from_reader(reader).unwrap_or(Value::Null) };
    Ok(Reply { status, session, body, hint })
}

/// The answer to `id` among the events. The rest are notices.
fn answer(mut lines: impl BufRead, id: Option<u64>, over: &AtomicBool, notice: &dyn Fn(Value)) -> Result<Value, String> {
    let (mut data, mut line) = (String::new(), vec![]);
    loop {
        line.clear();
        let n = lines.read_until(b'\n', &mut line).map_err(|e| e.to_string())?;
        if over.load(Ordering::Relaxed) {
            return Err("Request canceled".into());
        }
        let text = String::from_utf8_lossy(&line);
        let text = text.trim_end_matches(['\r', '\n']);
        if let Some(more) = text.strip_prefix("data:") {
            if !data.is_empty() {
                data.push('\n');
            }
            data.push_str(more.strip_prefix(' ').unwrap_or(more));
        } else if text.is_empty() {
            // An event ends with an empty line, or with the stream.
            match serde_json::from_str::<Value>(&data) {
                Ok(v) if v.get("method").is_some() => notice(v),
                Ok(v) if v["id"].is_null() || v["id"].as_u64() == id => return Ok(v),
                _ => {}
            }
            data.clear();
        }
        if n == 0 {
            return Err("Response stream ended early".into());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_answer_among_the_events() {
        let notices = std::cell::Cell::new(0);
        let read = |s: &str| answer(s.as_bytes(), Some(2), &AtomicBool::new(false), &|_| notices.set(notices.get() + 1));
        let ok = r#"{"id":2,"result":{}}"#;
        assert_eq!(read(&format!(": hi\r\n\r\ndata: {{\"method\":\"notifications/progress\"}}\r\n\r\nevent: message\r\ndata: {{\"id\":1}}\r\n\r\ndata: {ok}\r\n\r\n")).unwrap()["id"], 2);
        assert_eq!(notices.get(), 1);
        assert_eq!(read("data: {\"id\":2,\ndata: \"result\":1}\n").unwrap()["result"], 1, "the stream may end right after it");
        assert!(read("data: {\"id\":1}\n\n").is_err());
        assert!(answer(ok.as_bytes(), Some(2), &AtomicBool::new(true), &|_| {}).is_err());
    }
}
