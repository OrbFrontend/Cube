//! KWin scripting over D-Bus (the KDE desktop route): the way a Wayland client can list windows,
//! see which one is active, read the pointer position, or activate a window
//! (lab note 12). Each call loads a script that computes a value and
//! hands it back with `callDBus` to a small object this process exports, then
//! unloads it. A round trip takes a few tens of milliseconds, so for
//! typing we keep one script until the last key is up.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use crate::bus;

const SINK_PATH: &str = "/org/cube/Sink";

struct Sink {
    waiting: &'static Mutex<HashMap<String, Sender<String>>>,
}

#[zbus::interface(name = "org.cube.Sink")]
impl Sink {
    /// Called from a KWin script with the token it was given and its result.
    fn put(&self, token: String, data: String) {
        if let Some(tx) = self.waiting.lock().unwrap().get(&token) {
            let _ = tx.send(data);
        }
    }
}

static WAITING: OnceLock<Mutex<HashMap<String, Sender<String>>>> = OnceLock::new();
static SERVED: OnceLock<Result<String, String>> = OnceLock::new();
static SEQ: AtomicU64 = AtomicU64::new(0);

/// Export the sink once; returns our unique bus name for scripts to call.
fn sink_name() -> Result<String, String> {
    SERVED
        .get_or_init(|| {
            let conn = bus::session()?;
            let waiting = WAITING.get_or_init(|| Mutex::new(HashMap::new()));
            zbus::block_on(conn.object_server().at(SINK_PATH, Sink { waiting })).map_err(|e| format!("export sink: {e}"))?;
            conn.unique_name().map(|n| n.to_string()).ok_or_else(|| "no unique bus name".to_string())
        })
        .clone()
}

pub(crate) struct Script {
    token: String,
    plugin: String,
    rx: Receiver<String>,
}

impl Drop for Script {
    fn drop(&mut self) {
        WAITING.get().expect("sink exported").lock().unwrap().remove(&self.token);
        if let Ok(conn) = bus::session() {
            let _: Result<bool, String> = bus::call(conn, "org.kde.KWin", "/Scripting", "org.kde.kwin.Scripting", "unloadScript", &(self.plugin.as_str(),));
        }
    }
}

/// Run `expr` (a JavaScript expression, evaluated inside KWin) and return its
/// value as JSON text. `expr` must evaluate to something JSON-serializable.
fn eval(expr: &str) -> Result<String, String> {
    run(expr, false).map(|(out, _)| out)
}

fn run(expr: &str, watch_focus: bool) -> Result<(String, Script), String> {
    let me = sink_name()?;
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let token = format!("{}-{n}", std::process::id());
    let plugin = format!("cube-{token}");
    let subscribe = if watch_focus { "workspace.windowActivated.connect(report);" } else { "" };
    let js = format!(
        "function report() {{
           var r; try {{ r = JSON.stringify({expr}); }} catch (e) {{ r = JSON.stringify({{__error: String(e)}}); }}
           callDBus({me:?}, {SINK_PATH:?}, \"org.cube.Sink\", \"Put\", {token:?}, r);
         }}
         {subscribe}
         report();"
    );
    let dir = crate::portal::runtime_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let file = dir.join(format!("{plugin}.js"));
    std::fs::write(&file, js).map_err(|e| format!("{}: {e}", file.display()))?;

    let (tx, rx) = channel();
    WAITING.get().expect("sink exported").lock().unwrap().insert(token.clone(), tx);
    let script = Script { token, plugin: plugin.clone(), rx };
    let conn = bus::session()?;
    let result = (|| {
        let id: i32 = bus::call(conn, "org.kde.KWin", "/Scripting", "org.kde.kwin.Scripting", "loadScript", &(file.to_string_lossy().as_ref(), plugin.as_str()))?;
        if id < 0 {
            return Err("KWin refused the script (is this a KWin session?)".to_string());
        }
        let path = format!("/Scripting/Script{id}");
        let _: () = bus::call(conn, "org.kde.KWin", &path, "org.kde.kwin.Script", "run", &())?;
        script.rx.recv_timeout(Duration::from_secs(2)).map_err(|_| "KWin script did not answer".to_string())
    })();
    let _ = std::fs::remove_file(&file);
    let out = result?;
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(&out)
        && let Some(e) = v.get("__error").and_then(|e| e.as_str())
    {
        return Err(format!("KWin script: {e}"));
    }
    Ok((out, script))
}

/// Is KWin reachable on the session bus?
pub fn available() -> bool {
    bus::has_owner("org.kde.KWin")
}

// ---- the KDE desktop route ----------------------------------------------------

/// The part of a window that is the app's and on screen: client and frame
/// overlap. That is the client area under KWin's title bar, and the frame
/// without the shadow around an XWayland window that draws its own (where
/// the client is the whole X window); ScreenShot2 captures the same (lab 47).
const VISIBLE_JS: &str = r#"function vis(w) {
    var g = w.clientGeometry, f = w.frameGeometry;
    var x = Math.max(g.x, f.x), y = Math.max(g.y, f.y);
    return {x: x, y: y, width: Math.min(g.x + g.width, f.x + f.width) - x, height: Math.min(g.y + g.height, f.y + f.height) - y};
  }"#;

const DESK_JS: &str = r#"(function() {
  VIS
  function box(r) { return [r.x, r.y, r.width, r.height]; }
  function same(p, q) { return p.x === q.x && p.y === q.y && p.width === q.width && p.height === q.height; }
  var cur = workspace.currentDesktop;
  var a = workspace.activeWindow;
  var out = [];
  var order = workspace.stackingOrder;
  for (var i = order.length - 1; i >= 0; i--) {
    var w = order[i];
    if (!(w.normalWindow || w.dialog) || w.minimized || w.deleted || w.hidden) continue;
    if (!w.onAllDesktops && !w.desktops.some(function(d) { return d.id === cur.id; })) continue;
    var g = vis(w), f = w.frameGeometry, b = w.bufferGeometry;
    if (g.width < 40 || g.height < 40) continue;
    // Where else the app may count its window coordinates from: the frame
    // (KWin's title bar included) and the buffer (the shadow included).
    var boxes = [];
    if (!same(f, g)) boxes.push(box(f));
    if (!same(b, g) && !same(b, f)) boxes.push(box(b));
    out.push({key: w.internalId.toString(), pid: w.pid, class: String(w.resourceClass), desktop: String(w.desktopFileName || ""),
      caption: String(w.caption), x: g.x, y: g.y, w: g.width, h: g.height, active: w === a, exact: true, boxes: boxes});
  }
  var c = workspace.cursorPos;
  return {windows: out, cursor: [c.x, c.y], active_pid: a ? a.pid : null};
})()"#;

/// Ask only for the active client's identity, including non-normal
/// windows such as consent prompts that the stacking walk filters out.
const ACTIVE: &str = "(function() { var a = workspace.activeWindow; return a ? [a.pid, a.internalId.toString()] : null; })()";

pub(crate) fn active_window() -> Option<(i32, String)> {
    serde_json::from_str(&eval(ACTIVE).ok()?).ok()
}

pub(crate) fn watch_focus() -> Result<(Option<(i32, String)>, Script), String> {
    let (initial, script) = run(ACTIVE, true)?;
    Ok((serde_json::from_str(&initial).ok(), script))
}

impl Script {
    /// Keep the first change, even if focus has already gone back.
    pub(crate) fn changed_to(&self, initial: &(i32, String)) -> Option<(i32, String)> {
        for msg in self.rx.try_iter() {
            let next = serde_json::from_str(&msg).ok()?;
            if &next != initial {
                return Some(next);
            }
        }
        Some(initial.clone())
    }
}

/// Windows of the current virtual desktop, front to back, with the pointer.
pub(crate) fn desk() -> Result<crate::desk::Desk, String> {
    serde_json::from_str(&eval(&DESK_JS.replace("VIS", VISIBLE_JS))?).map_err(|e| format!("window list: {e}"))
}

/// Activate `pid`'s front-most window (or the one whose visible area is `bounds`).
pub(crate) fn activate(pid: i32, bounds: Option<crate::ax::Rect>) -> bool {
    let cond = match bounds {
        Some(b) => format!("Math.abs(g.x - {}) < 2 && Math.abs(g.y - {}) < 2 && Math.abs(g.width - {}) < 2 && Math.abs(g.height - {}) < 2", b.x, b.y, b.w, b.h),
        None => "true".into(),
    };
    let js = format!(
        "(function() {{ {VISIBLE_JS} var o = workspace.stackingOrder; for (var i = o.length - 1; i >= 0; i--) {{ var w = o[i]; var g = vis(w); \
         if (w.pid === {pid} && (w.normalWindow || w.dialog) && !w.deleted && ({cond})) {{ if (w.minimized) w.minimized = false; workspace.activeWindow = w; return true; }} }} return false; }})()"
    );
    eval(&js).map(|r| r == "true").unwrap_or(false)
}
