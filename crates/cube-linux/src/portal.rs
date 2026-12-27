//! xdg-desktop-portal request/response plumbing: a portal method returns a
//! Request object path at once, and the answer (after any consent dialog)
//! arrives later as that Request's `Response` signal.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

use zbus::{DynamicType, OwnedObjectPath, OwnedVariant, Variant};

use crate::bus;

pub(crate) const DEST: &str = "org.freedesktop.portal.Desktop";
pub(crate) const PATH: &str = "/org/freedesktop/portal/desktop";

pub(crate) type Results = HashMap<String, OwnedVariant>;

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
    let mut iter = bus::signals(conn, bus::signal_rule("org.freedesktop.portal.Request", "Response").path(req_path.as_str()), 4)?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        if let Some(Ok(msg)) = iter.next() {
            let _ = tx.send(msg.body().deserialize::<(u32, Results)>().map_err(|e| e.to_string()));
        }
    });
    let body = make(&tok);
    let _: OwnedObjectPath = bus::call(conn, DEST, PATH, &format!("org.freedesktop.portal.{iface}"), method, &body)?;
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
pub(crate) fn options(handle: &str) -> HashMap<&'static str, Variant<'static>> {
    HashMap::from([("handle_token", Variant::from(handle.to_string()))])
}

/// One value of a portal's results, if it is there and a `T`.
pub(crate) fn get<T: TryFrom<OwnedVariant>>(r: &Results, key: &str) -> Option<T> {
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
            o.insert("session_handle_token", Variant::from(tok));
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

/// The folder in the variable `var`, else `~/<or>`.
pub(crate) fn xdg_home(var: &str, or: &str) -> Option<PathBuf> {
    std::env::var_os(var).map(PathBuf::from).or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(or)))
}

/// `$XDG_CONFIG_HOME`, else `~/.config`.
pub(crate) fn config_home() -> Option<PathBuf> {
    xdg_home("XDG_CONFIG_HOME", ".config")
}

/// Where Cube keeps small state files (`$XDG_CONFIG_HOME/cube`).
pub(crate) fn state_dir() -> PathBuf {
    config_home().unwrap_or_else(std::env::temp_dir).join("cube")
}

/// Where Cube puts files only for this session (scripts for KWin, a
/// screenshot spectacle took): `$XDG_RUNTIME_DIR/cube`, which is in memory
/// and only yours, else the temporary folder.
pub(crate) fn runtime_dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR").filter(|d| !d.is_empty()).map(PathBuf::from).unwrap_or_else(std::env::temp_dir).join("cube")
}
