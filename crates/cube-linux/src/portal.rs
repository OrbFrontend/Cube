//! xdg-desktop-portal request/response plumbing: a portal method returns a
//! Request object path at once, and the answer (after any consent dialog)
//! arrives later as that Request's `Response` signal.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

use zbus::zvariant::{DynamicType, OwnedObjectPath, OwnedValue, Value};

use crate::bus;

pub(crate) const DEST: &str = "org.freedesktop.portal.Desktop";
pub(crate) const PATH: &str = "/org/freedesktop/portal/desktop";

pub(crate) type Results = HashMap<String, OwnedValue>;

static SEQ: AtomicU64 = AtomicU64::new(0);

/// Set once Cube is quitting: no wait for an answer outlasts it.
static CANCEL: AtomicBool = AtomicBool::new(false);

/// End every wait for a portal answer, now and from now on: Cube is quitting.
/// A consent dialog can stay up for minutes; quitting mustn't wait for it.
pub(crate) fn cancel_waits() {
    CANCEL.store(true, Ordering::SeqCst);
}

/// How often a wait looks at `CANCEL`.
const SLICE: Duration = Duration::from_millis(100);

/// A fresh handle token (portals want [A-Za-z0-9_]).
pub(crate) fn token() -> String {
    format!("cube{}_{}", std::process::id(), SEQ.fetch_add(1, Ordering::Relaxed))
}

/// Call `iface.method` with the body `make(handle_token)` builds, then wait up
/// to `timeout` for the Response. Returns the results on response code 0.
pub(crate) fn request<B, F>(iface: &str, method: &str, make: F, timeout: Duration) -> Result<Results, String>
where
    B: serde::Serialize + DynamicType,
    F: FnOnce(&str) -> B,
{
    if CANCEL.load(Ordering::SeqCst) {
        return Err(format!("{iface}.{method}: Cube is quitting"));
    }
    let conn = bus::session()?;
    let tok = token();
    let sender = conn.unique_name().ok_or("no unique name")?.trim_start_matches(':').replace('.', "_");
    let req_path = format!("{PATH}/request/{sender}/{tok}");
    let rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .interface("org.freedesktop.portal.Request")
        .and_then(|b| b.member("Response"))
        .and_then(|b| b.path(req_path.clone()))
        .map_err(|e| e.to_string())?
        .build();
    let iter = zbus::blocking::MessageIterator::for_match_rule(rule, conn, Some(4)).map_err(|e| format!("subscribe: {e}"))?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        if let Some(Ok(msg)) = iter.into_iter().next() {
            let _ = tx.send(msg.body().deserialize::<(u32, Results)>().map_err(|e| e.to_string()));
        }
    });
    let body = make(&tok);
    let _: zbus::zvariant::OwnedObjectPath = bus::call(conn, DEST, PATH, &format!("org.freedesktop.portal.{iface}"), method, &body)?;
    let deadline = Instant::now() + timeout;
    let answer = loop {
        if CANCEL.load(Ordering::SeqCst) {
            break Err("Cube is quitting".to_string());
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break Err(format!("no answer within {}s", timeout.as_secs()));
        }
        match rx.recv_timeout(left.min(SLICE)) {
            Ok(r) => break Ok(r),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break Err("the portal stopped answering".to_string()),
        }
    };
    match answer {
        Ok(Ok((0, results))) => Ok(results),
        Ok(Ok((1, _))) => Err(format!("{iface}.{method}: you declined")),
        Ok(Ok((code, _))) => Err(format!("{iface}.{method}: the portal answered {code}")),
        Ok(Err(e)) => Err(format!("{iface}.{method} response: {e}")),
        Err(e) => {
            // Take the dialog down with the wait.
            let _: Result<(), String> = bus::call(conn, DEST, &req_path, "org.freedesktop.portal.Request", "Close", &());
            Err(format!("{iface}.{method}: {e}"))
        }
    }
}

/// A request's options, with its `handle_token`.
pub(crate) fn options(handle: &str) -> HashMap<&'static str, Value<'static>> {
    HashMap::from([("handle_token", Value::from(handle.to_string()))])
}

/// One value of a portal's results, if it is there and a `T`.
pub(crate) fn get<T: TryFrom<OwnedValue>>(r: &Results, key: &str) -> Option<T> {
    r.get(key).and_then(|v| T::try_from(v.clone()).ok())
}

/// `iface.CreateSession`: the new session's path.
pub(crate) fn create_session(iface: &str) -> Result<OwnedObjectPath, String> {
    let tok = token();
    let created = request(
        iface,
        "CreateSession",
        move |h| {
            let mut o = options(h);
            o.insert("session_handle_token", Value::from(tok));
            (o,)
        },
        Duration::from_secs(10),
    )?;
    let session: String = get(&created, "session_handle").ok_or("no session handle")?;
    OwnedObjectPath::try_from(session).map_err(|e| e.to_string())
}

/// Close a portal session.
pub(crate) fn close_session(path: &str) {
    if let Ok(conn) = bus::session() {
        let _: Result<(), String> = bus::call(conn, DEST, path, "org.freedesktop.portal.Session", "Close", &());
    }
}

/// `$XDG_CONFIG_HOME`, else `~/.config`.
pub(crate) fn config_home() -> Option<std::path::PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME").map(std::path::PathBuf::from).or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".config")))
}

/// Where Cube keeps small state files (`$XDG_CONFIG_HOME/cube`).
pub(crate) fn state_dir() -> std::path::PathBuf {
    config_home().unwrap_or_else(std::env::temp_dir).join("cube")
}
