//! The Hyprland desktop route (Hyprland, Omarchy): Hyprland's IPC socket says
//! which windows are where, which has focus and where the pointer is, and
//! focuses a window on request. Capture is `wlcopy` (wlr-screencopy), input
//! `vinput` (virtual pointer and keyboard): no portal, no dialog.
//!
//! The socket is `$XDG_RUNTIME_DIR/hypr/$HYPRLAND_INSTANCE_SIGNATURE/.socket.sock`
//! (`/tmp/hypr/…` before Hyprland 0.40). One request per connection: write
//! the command (`j/clients`: JSON), read until the socket closes. A round trip
//! takes about a millisecond.
//!
//! Hyprland doesn't publish its stacking order. Cube orders windows as they
//! are drawn: the special workspace over the regular one, fullscreen, then
//! floating and pinned windows over tiled ones, and within each, most recently
//! focused first. Tiled windows don't overlap, so this only matters for
//! floating ones.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

use serde::Deserialize;

use crate::ax::Rect;
use crate::desk::{Desk, Win};

fn socket() -> Option<PathBuf> {
    let sig = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").ok().filter(|s| !s.is_empty())?;
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
    [runtime.map(|r| r.join("hypr")), Some(PathBuf::from("/tmp/hypr"))]
        .into_iter()
        .flatten()
        .map(|d| d.join(&sig).join(".socket.sock"))
        .find(|p| p.exists())
}

/// Send one IPC command; Hyprland's answer.
pub(crate) fn request(cmd: &str) -> Result<String, String> {
    let path = socket().ok_or("no Hyprland socket (HYPRLAND_INSTANCE_SIGNATURE unset or stale)")?;
    let mut s = UnixStream::connect(&path).map_err(|e| format!("Hyprland socket: {e}"))?;
    s.set_read_timeout(Some(Duration::from_secs(2))).ok();
    s.set_write_timeout(Some(Duration::from_secs(2))).ok();
    s.write_all(cmd.as_bytes()).map_err(|e| format!("Hyprland socket: {e}"))?;
    let mut out = String::new();
    s.read_to_string(&mut out).map_err(|e| format!("Hyprland socket: {e}"))?;
    Ok(out)
}

fn json<T: for<'de> Deserialize<'de>>(cmd: &str) -> Result<T, String> {
    let text = request(cmd)?;
    serde_json::from_str(&text).map_err(|e| format!("Hyprland {cmd}: {e} in {:?}", text.chars().take(120).collect::<String>()))
}

/// Is Hyprland answering?
pub(crate) fn available() -> bool {
    request("j/version").is_ok_and(|v| v.trim_start().starts_with('{'))
}

/// Does this Hyprland speak Lua? From 0.55, with a Lua config (Omarchy's),
/// `dispatch` evaluates its argument as Lua, `keyword` is gone and `eval`
/// runs Lua; the old dispatchers are a Lua syntax error (lab note 27).
/// Asked once per Hyprland instance: `hl.dsp.no_op()` is "ok" only there.
pub(crate) fn lua() -> bool {
    static SEEN: std::sync::Mutex<Option<(String, bool)>> = std::sync::Mutex::new(None);
    let sig = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").unwrap_or_default();
    let mut seen = SEEN.lock().unwrap();
    if let Some((s, lua)) = seen.as_ref()
        && *s == sig
    {
        return *lua;
    }
    let Ok(answer) = request("dispatch hl.dsp.no_op()") else { return false };
    let lua = answer.trim() == "ok";
    *seen = Some((sig, lua));
    lua
}

#[derive(Deserialize, Debug, Clone, Default)]
#[serde(default)]
struct WorkspaceRef {
    id: i64,
}

#[derive(Deserialize, Debug, Clone)]
struct Client {
    address: String,
    #[serde(default = "yes")]
    mapped: bool,
    #[serde(default)]
    hidden: bool,
    at: (f64, f64),
    size: (f64, f64),
    #[serde(default)]
    workspace: WorkspaceRef,
    #[serde(default)]
    floating: bool,
    #[serde(default)]
    pinned: bool,
    /// An int (fullscreen mode) since Hyprland 0.42, a bool before.
    #[serde(default)]
    fullscreen: serde_json::Value,
    #[serde(default)]
    class: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    pid: i32,
    /// 0 = focused now, 1 = before that, …
    #[serde(default = "far", rename = "focusHistoryID")]
    focus_history: i64,
}

fn yes() -> bool {
    true
}
fn far() -> i64 {
    i64::MAX
}

impl Client {
    fn fullscreen(&self) -> bool {
        self.fullscreen.as_bool().unwrap_or(false) || self.fullscreen.as_i64().unwrap_or(0) > 0
    }
}

#[derive(Deserialize, Debug, Clone)]
struct Monitor {
    #[serde(default, rename = "activeWorkspace")]
    active: WorkspaceRef,
    #[serde(default, rename = "specialWorkspace")]
    special: WorkspaceRef,
}

#[derive(Deserialize, Debug, Default)]
struct Active {
    address: Option<String>,
    pid: Option<i32>,
    #[serde(default)]
    xwayland: bool,
}

#[derive(Deserialize, Debug)]
struct CursorPos {
    x: f64,
    y: f64,
}

/// Visible windows, front to back (see the module comment for the order).
fn visible(clients: Vec<Client>, monitors: &[Monitor]) -> Vec<Client> {
    let special: Vec<i64> = monitors.iter().map(|m| m.special.id).filter(|id| *id != 0).collect();
    let on_special = |c: &Client| special.contains(&c.workspace.id);
    let shown = |c: &Client| monitors.iter().any(|m| m.active.id == c.workspace.id) || on_special(c);
    let mut out: Vec<Client> = clients.into_iter().filter(|c| c.mapped && !c.hidden && c.size.0 >= 1.0 && c.size.1 >= 1.0 && shown(c)).collect();
    out.sort_by_key(|c| (!on_special(c), !c.fullscreen(), !(c.floating || c.pinned), c.focus_history));
    out
}

pub(crate) fn active_window() -> Option<(i32, String)> {
    let a: Active = json("j/activewindow").ok()?;
    Some((a.pid.filter(|p| *p > 0)?, a.address?))
}

/// Is the window with focus an X11 app, running through XWayland?
pub(crate) fn active_is_xwayland() -> bool {
    json::<Active>("j/activewindow").is_ok_and(|a| a.xwayland)
}

pub(crate) fn desk() -> Result<Desk, String> {
    let clients: Vec<Client> = json("j/clients")?;
    let monitors: Vec<Monitor> = json("j/monitors")?;
    let active: Active = json("j/activewindow").unwrap_or_default();
    let cursor = cursor();
    let windows = visible(clients, &monitors)
        .into_iter()
        .map(|c| Win {
            active: active.address.as_deref() == Some(c.address.as_str()),
            key: c.address,
            pid: c.pid,
            desktop: c.class.clone(),
            class: c.class,
            caption: c.title,
            x: c.at.0,
            y: c.at.1,
            w: c.size.0,
            h: c.size.1,
            exact: true,
            boxes: vec![],
        })
        .collect();
    Ok(Desk { windows, cursor, active_pid: active.pid.filter(|p| *p > 0) })
}

/// Focus `pid`'s front-most window (or its window with client area `bounds`).
/// Hyprland switches to the window's workspace if needed.
pub(crate) fn activate(pid: i32, bounds: Option<Rect>) -> bool {
    let Ok(clients) = json::<Vec<Client>>("j/clients") else { return false };
    let mut mine: Vec<&Client> = clients
        .iter()
        .filter(|c| c.pid == pid && c.mapped)
        .filter(|c| bounds.is_none_or(|b| Rect { x: c.at.0, y: c.at.1, w: c.size.0, h: c.size.1 }.approx_eq(&b, 2.0)))
        .collect();
    mine.sort_by_key(|c| c.focus_history);
    let Some(c) = mine.first() else { return false };
    if !c.address.starts_with("0x") || !c.address[2..].chars().all(|ch| ch.is_ascii_hexdigit()) {
        return false;
    }
    // Focusing also moves the pointer to the window unless cursor:no_warps is
    // on: switch it on for this one focus, so your pointer stays put.
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct Opt {
        int: Option<i64>,
        #[serde(rename = "bool")]
        on: Option<bool>,
    }
    let warps = json::<Opt>("j/getoption cursor:no_warps").map(|o| o.on.map(|on| !on).or(o.int.map(|i| i == 0)).unwrap_or(false)).unwrap_or(false);
    let cmd = if lua() {
        let focus = format!("hl.dsp.focus({{ window = \"address:{}\" }})", c.address);
        if warps {
            format!("eval hl.config({{ cursor = {{ no_warps = true }} }}); hl.dispatch({focus}); hl.config({{ cursor = {{ no_warps = false }} }})")
        } else {
            format!("dispatch {focus}")
        }
    } else {
        let focus = format!("dispatch focuswindow address:{}", c.address);
        if warps { format!("[[BATCH]]keyword cursor:no_warps 1;{focus};keyword cursor:no_warps 0") } else { focus }
    };
    // A Lua call that fails answers "warning: …" or "error: …", not "ok".
    request(&cmd).is_ok_and(|r| all_ok(&r))
}

/// Hyprland's answer is `ok` for each command of a batch.
fn all_ok(answer: &str) -> bool {
    let words: Vec<&str> = answer.split_whitespace().collect();
    !words.is_empty() && words.iter().all(|w| *w == "ok")
}

/// Where the pointer is (global logical pixels).
pub(crate) fn cursor() -> Option<(f64, f64)> {
    json::<CursorPos>("j/cursorpos").ok().map(|c| (c.x, c.y))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orders_and_filters_like_the_screen() {
        // Shapes as Hyprland 0.5x prints them (trimmed).
        let clients: Vec<Client> = serde_json::from_str(
            r#"[
            {"address":"0xa","mapped":true,"hidden":false,"at":[10,40],"size":[900,1000],"workspace":{"id":1,"name":"1"},"floating":false,"pinned":false,"fullscreen":0,"class":"foot","title":"t1","pid":100,"focusHistoryID":1},
            {"address":"0xb","mapped":true,"hidden":false,"at":[300,300],"size":[400,300],"workspace":{"id":1,"name":"1"},"floating":true,"pinned":false,"fullscreen":0,"class":"pavucontrol","title":"vol","pid":101,"focusHistoryID":2},
            {"address":"0xc","mapped":true,"hidden":false,"at":[920,40],"size":[900,1000],"workspace":{"id":1,"name":"1"},"floating":false,"pinned":false,"fullscreen":0,"class":"firefox","title":"web","pid":102,"focusHistoryID":0},
            {"address":"0xd","mapped":true,"hidden":false,"at":[0,0],"size":[1920,1080],"workspace":{"id":2,"name":"2"},"floating":false,"pinned":false,"fullscreen":false,"class":"mpv","title":"film","pid":103,"focusHistoryID":3},
            {"address":"0xe","mapped":true,"hidden":true,"at":[0,0],"size":[500,500],"workspace":{"id":1,"name":"1"},"floating":false,"class":"grouped","title":"tab","pid":104,"focusHistoryID":4}
        ]"#,
        )
        .unwrap();
        let monitors: Vec<Monitor> = serde_json::from_str(r#"[{"id":0,"activeWorkspace":{"id":1,"name":"1"},"specialWorkspace":{"id":0,"name":""}}]"#).unwrap();
        let order: Vec<String> = visible(clients, &monitors).into_iter().map(|c| c.address).collect();
        assert_eq!(order, ["0xb", "0xc", "0xa"], "floating first, then by focus; other workspaces and hidden tabs left out");
    }

    #[test]
    fn batch_answers() {
        assert!(all_ok("ok") && all_ok("ok\n\nok\n\nok\n"));
        assert!(!all_ok("") && !all_ok("ok\n\nNo such window found"));
    }

    #[test]
    fn empty_active_window_parses() {
        let a: Active = serde_json::from_str("{}").unwrap();
        assert!(a.address.is_none() && a.pid.is_none() && !a.xwayland);
        let a: Active = serde_json::from_str(r#"{"address":"0xa","pid":7,"xwayland":true}"#).unwrap();
        assert!(a.xwayland);
    }
}
