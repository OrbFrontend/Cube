//! Which desktop route Cube uses, and the window model every route fills in.
//!
//! Wayland keeps other apps' windows from ordinary programs, so each desktop
//! has its own way in. Cube picks one route at startup (lab note 15):
//!
//! - `kwin`: KDE Plasma. KWin scripts list windows with positions and
//!   activate them; ScreenShot2 captures one window even when covered.
//! - `hypr`: Hyprland (Omarchy). Its IPC socket lists windows with
//!   positions and focuses them; capture is wlr-screencopy.
//! - `x11`: any X11 session (Xfce, MATE, Cinnamon, i3, …): EWMH, `GetImage`,
//!   XTest, and XInput2 raw events, which also show keys (Esc).
//! - `generic`: any other Wayland desktop (GNOME, Sway, niri, COSMIC, …).
//!   wlr-screencopy or the portal's screen sharing for capture (and the
//!   pointer, from the portal), AT-SPI for the app in front. Window positions
//!   are unknown, so Cube works on the whole monitor ("screen mode"): windows'
//!   `exact` is false and AT-SPI positions aren't placed on screen.
//!
//! `CUBE_DESK=kwin|hypr|x11|generic` forces a route (for testing).

use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::Deserialize;

use crate::ax::Rect;
use crate::{cast, generic, hypr, kwin, x11};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    Kwin,
    Hypr,
    X11,
    Generic,
}

impl Route {
    pub fn name(self) -> &'static str {
        match self {
            Route::Kwin => "KDE (KWin)",
            Route::Hypr => "Hyprland",
            Route::X11 => "X11",
            Route::Generic => "Wayland, screen mode",
        }
    }
}

/// The route for this session, chosen once.
pub fn route() -> Route {
    static R: OnceLock<Route> = OnceLock::new();
    *R.get_or_init(|| {
        let r = detect();
        eprintln!("desktop route: {}", r.name());
        r
    })
}

fn detect() -> Route {
    let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    match env("CUBE_DESK").as_deref().map(str::to_lowercase).as_deref() {
        Some("kwin" | "kde") => return Route::Kwin,
        Some("hypr" | "hyprland") => return Route::Hypr,
        Some("x11") => return Route::X11,
        Some("generic" | "portal" | "wayland") => return Route::Generic,
        Some(other) => eprintln!("CUBE_DESK={other:?} isn't kwin, hypr, x11 or generic; choosing by the session"),
        None => {}
    }
    let wayland = env("WAYLAND_DISPLAY").is_some() || env("XDG_SESSION_TYPE").as_deref() == Some("wayland");
    if wayland {
        if env("HYPRLAND_INSTANCE_SIGNATURE").is_some() && hypr::available() {
            Route::Hypr
        } else if kwin::available() {
            Route::Kwin
        } else {
            Route::Generic
        }
    } else if env("DISPLAY").is_some() {
        Route::X11
    } else {
        Route::Generic
    }
}

/// A top-level window as a route sees it.
#[derive(Deserialize, Debug, Clone)]
pub(crate) struct Win {
    /// The route's id for the window (KWin UUID, Hyprland address, X11 window id, AT-SPI path).
    pub key: String,
    pub pid: i32,
    pub class: String,
    pub desktop: String,
    pub caption: String,
    /// Client area (no title bar), global logical pixels. In screen mode
    /// (`exact` false): the monitor, since the window's place is unknown.
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub active: bool,
    /// The bounds are the window's own.
    pub exact: bool,
}

impl Win {
    pub fn rect(&self) -> Rect {
        Rect { x: self.x, y: self.y, w: self.w, h: self.h }
    }
    pub fn contains(&self, x: f64, y: f64) -> bool {
        self.rect().contains(x, y)
    }
}

#[derive(Deserialize, Debug, Clone)]
pub(crate) struct Desk {
    /// Front to back.
    pub windows: Vec<Win>,
    /// The pointer, if this route knows it without extra work.
    pub cursor: Option<(f64, f64)>,
    /// pid of the active window (which may be a panel or a non-normal window: then not in `windows`).
    pub active_pid: Option<i32>,
}

/// pid that stands for "the app in front" when the generic route can't tell
/// which app that is (one without accessibility, e.g. some terminals or games).
pub const UNKNOWN_PID: i32 = 0;

static DESK: Mutex<Option<(Instant, Desk)>> = Mutex::new(None);
/// Fresh enough: one agent step asks several questions about the same moment.
const DESK_TTL: Duration = Duration::from_millis(150);

/// The current window list (cached briefly).
pub(crate) fn desk() -> Result<Desk, String> {
    if let Some((t, d)) = DESK.lock().unwrap().as_ref()
        && t.elapsed() < DESK_TTL
    {
        return Ok(d.clone());
    }
    let d = match route() {
        Route::Kwin => kwin::desk(),
        Route::Hypr => hypr::desk(),
        Route::X11 => x11::desk(),
        Route::Generic => generic::desk(),
    }?;
    *DESK.lock().unwrap() = Some((Instant::now(), d.clone()));
    Ok(d)
}

/// The pids that have windows. The generic route reads them from
/// accessibility alone: its full list also needs the screen-sharing session,
/// for where the windows are.
pub(crate) fn window_pids() -> Vec<i32> {
    match route() {
        Route::Generic => crate::ax::top_frames().iter().map(|f| f.pid).collect(),
        _ => desk().map(|d| d.windows.iter().map(|w| w.pid).collect()).unwrap_or_default(),
    }
}

/// Forget the cached list (after Cube changed focus or stacking).
pub(crate) fn invalidate() {
    *DESK.lock().unwrap() = None;
}

/// Activate `pid`'s front-most window (or its window with client area `bounds`).
pub(crate) fn activate(pid: i32, bounds: Option<Rect>) -> bool {
    let ok = match route() {
        Route::Kwin => kwin::activate(pid, bounds),
        Route::Hypr => hypr::activate(pid, bounds),
        Route::X11 => x11::activate(pid, bounds),
        Route::Generic => generic::activate(pid),
    };
    invalidate();
    ok
}

/// Where the pointer is now.
pub(crate) fn cursor() -> Option<(f64, f64)> {
    match route() {
        Route::Kwin => {
            invalidate();
            desk().ok().and_then(|d| d.cursor)
        }
        Route::Hypr => hypr::cursor(),
        Route::X11 => x11::cursor(),
        Route::Generic => cast::cursor(),
    }
}
