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
//!   `exact` is false and AT-SPI positions aren't placed on screen. Where the
//!   compositor lists its windows (`toplevel`), Cube can raise them too.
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
        // For the log (the TUI's stderr); `cube setup` says it in its own words.
        if !std::io::IsTerminal::is_terminal(&std::io::stderr()) {
            eprintln!("desktop route: {}", r.name());
        }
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
    /// The route's id for the window (KWin UUID, Hyprland address, X11 window id, `toplevel` number, AT-SPI path).
    pub key: String,
    pub pid: i32,
    pub class: String,
    pub desktop: String,
    pub caption: String,
    /// Client area (no title bar, no shadow): what a capture shows, global
    /// logical pixels. In screen mode
    /// (`exact` false): the monitor, since the window's place is unknown.
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub active: bool,
    /// The bounds are the window's own.
    pub exact: bool,
    /// Other boxes (x, y, w, h) the app may count its window coordinates
    /// from, where the route knows them: KWin's frame (title bar included)
    /// and buffer (shadow included), or the window manager's frame on X11.
    #[serde(default)]
    pub boxes: Vec<[f64; 4]>,
}

impl Win {
    /// The global point of the app's window coordinate (0, 0) (AT-SPI WINDOW),
    /// from where its top-level accessible says it is in those coordinates.
    /// Toolkits differ (lab 47): Qt and GTK 4 count from the client area;
    /// GTK 3 and Chromium from the buffer, shadow included, and make the top
    /// level that big; Firefox on Wayland from the buffer too, with a
    /// client-sized top level placed inside the shadow; GTK 3 under XWayland
    /// and X11 from the window manager's frame, title bar included. So: the
    /// first box the top level's size fits, less the top level's own position.
    pub fn origin(&self, top: Option<(f64, f64, f64, f64)>) -> (f64, f64) {
        let Some((tx, ty, tw, th)) = top else { return (self.x, self.y) };
        let fits = |&[_, _, w, h]: &[f64; 4]| (tw - w).abs() < 2.0 && (th - h).abs() < 2.0;
        let [x, y, ..] = std::iter::once([self.x, self.y, self.w, self.h]).chain(self.boxes.iter().copied()).find(fits).unwrap_or([self.x, self.y, self.w, self.h]);
        (x - tx, y - ty)
    }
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

/// Fresh keyboard destination, without enumerating windows. On generic
/// Wayland top_frames rechecks ACTIVE on the previous window in one call.
/// Without accessibility or a window list that route knows only the screen,
/// as in generic::desk.
pub(crate) fn active_window() -> Option<(i32, String)> {
    match route() {
        Route::X11 => x11::active_window(),
        Route::Hypr => hypr::active_window(),
        Route::Kwin => kwin::active_window(),
        Route::Generic => Some(generic::active_window()),
    }
}

/// The current window list (cached briefly).
pub(crate) fn desk() -> Result<Desk, String> {
    no_older_than(DESK_TTL, &DESK, read)
}

/// The window list as it is now, for questions a moment-old one gets wrong:
/// which app is in front, right after a window closed (lab note 64).
pub(crate) fn fresh() -> Result<Desk, String> {
    no_older_than(Duration::ZERO, &DESK, read)
}

fn read() -> Result<Desk, String> {
    match route() {
        Route::Kwin => kwin::desk(),
        Route::Hypr => hypr::desk(),
        Route::X11 => x11::desk(),
        Route::Generic => generic::desk(),
    }
}

/// The list in `cache` if it is younger than `age`, else a new one, kept there.
fn no_older_than(age: Duration, cache: &Mutex<Option<(Instant, Desk)>>, read: impl FnOnce() -> Result<Desk, String>) -> Result<Desk, String> {
    if let Some((t, d)) = cache.lock().unwrap().as_ref()
        && t.elapsed() < age
    {
        return Ok(d.clone());
    }
    let d = read()?;
    *cache.lock().unwrap() = Some((Instant::now(), d.clone()));
    Ok(d)
}

/// The pids that have windows. The generic route reads them from
/// accessibility alone: its full list also needs the screen-sharing session,
/// for where the windows are.
pub(crate) fn window_pids() -> Vec<i32> {
    match route() {
        Route::Generic => crate::ax::top_frames().iter().map(|f| f.pid).chain([generic::active_window().0]).collect(),
        _ => desk().map(|d| d.windows.iter().map(|w| w.pid).collect()).unwrap_or_default(),
    }
}

/// Forget the cached list (after Cube changed focus or stacking).
pub(crate) fn invalidate() {
    *DESK.lock().unwrap() = None;
}

/// Activate `pid`'s front-most window, or its window with this `key`: two
/// maximized windows of one app differ in nothing else (lab note 65).
pub(crate) fn activate(pid: i32, key: Option<&str>) -> bool {
    let ok = match route() {
        Route::Kwin => kwin::activate(pid, key),
        Route::Hypr => hypr::activate(pid, key),
        Route::X11 => x11::activate(pid, key),
        Route::Generic => generic::activate(pid, key),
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

#[cfg(test)]
mod tests {
    use super::*;

    /// The pet's typing box was in front a moment ago and has closed: the
    /// brief cache still shows it, a fresh read doesn't, nor does the cache after.
    #[test]
    fn a_fresh_read_sees_a_window_that_just_closed() {
        let front = |pid| Desk { windows: vec![], cursor: None, active_pid: Some(pid) };
        let (typing_box, app) = (1, 2);
        let cache = Mutex::new(Some((Instant::now(), front(typing_box))));
        let hour = Duration::from_secs(3600);
        let ask = |age| no_older_than(age, &cache, || Ok(front(app))).unwrap().active_pid;
        assert_eq!(ask(hour), Some(typing_box), "questions about one moment share a list");
        assert_eq!(ask(Duration::ZERO), Some(app));
        assert_eq!(ask(hour), Some(app), "the fresh list replaces the old one");
    }

    fn win(client: [f64; 4], boxes: &[[f64; 4]]) -> Win {
        let boxes = boxes.to_vec();
        let [x, y, w, h] = client;
        Win { key: String::new(), pid: 1, class: String::new(), desktop: String::new(), caption: String::new(), x, y, w, h, active: true, exact: true, boxes }
    }

    /// KWin geometries and top-level extents measured in lab 47.
    #[test]
    fn origin_per_toolkit() {
        // Qt under KWin's title bar: from the client area.
        assert_eq!(win([274.0, 119.0, 1423.0, 747.0], &[]).origin(Some((0.0, 0.0, 1423.0, 747.0))), (274.0, 119.0));
        // GTK 4: counts from the client area.
        assert_eq!(win([600.0, 350.0, 400.0, 300.0], &[[586.0, 338.0, 428.0, 329.0]]).origin(Some((0.0, 0.0, 400.0, 300.0))), (600.0, 350.0));
        // GTK 3: from the buffer, top level as big as it.
        assert_eq!(win([600.0, 326.0, 400.0, 347.0], &[[574.0, 303.0, 452.0, 399.0]]).origin(Some((0.0, 0.0, 452.0, 399.0))), (574.0, 303.0));
        // Chromium: the same.
        assert_eq!(win([79.0, 79.0, 1762.0, 877.0], &[[63.0, 69.0, 1794.0, 919.0]]).origin(Some((0.0, 0.0, 1794.0, 919.0))), (63.0, 69.0));
        // Firefox: from the buffer, client-sized top level inside the shadow.
        assert_eq!(win([43.0, 6.0, 1833.0, 1023.0], &[[-2.0, -39.0, 1923.0, 1113.0]]).origin(Some((45.0, 45.0, 1833.0, 1023.0))), (-2.0, -39.0));
        // Under XWayland, GTK 3 with KWin's title bar: from the frame.
        assert_eq!(win([600.0, 368.0, 400.0, 300.0], &[[600.0, 332.0, 400.0, 336.0]]).origin(Some((0.0, 0.0, 400.0, 336.0))), (600.0, 332.0));
        // Under XWayland, GTK 3 drawing its own frame: from the whole X window (the buffer).
        assert_eq!(win([633.0, 353.0, 400.0, 347.0], &[[607.0, 330.0, 452.0, 399.0]]).origin(Some((0.0, 0.0, 452.0, 399.0))), (607.0, 330.0));
        // Under XWayland, Firefox: from the visible window.
        assert_eq!(win([160.0, 50.0, 1280.0, 900.0], &[[134.0, 27.0, 1332.0, 952.0]]).origin(Some((0.0, 0.0, 1280.0, 900.0))), (160.0, 50.0));
        // Nothing known about the top level: the client area.
        assert_eq!(win([10.0, 20.0, 300.0, 200.0], &[[0.0, 0.0, 320.0, 230.0]]).origin(None), (10.0, 20.0));
    }
}
