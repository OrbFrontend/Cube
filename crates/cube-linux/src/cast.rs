//! Screen capture on Wayland without a desktop-specific route, and Cube's one
//! portal session per run.
//!
//! wlroots-family compositors (Sway, Hyprland, niri, …) are copied from
//! directly (`wlcopy`): no portal, no dialog. Elsewhere (GNOME, KDE with
//! `CUBE_DESK=generic`, …) the portal's screen sharing (ScreenCast) gives
//! capture and the pointer position, plus mouse and keyboard (RemoteDesktop)
//! where the desktop offers it (KDE, GNOME). `CUBE_CAPTURE=portal` forces the
//! portal.
//!
//! The first time, the desktop asks you (KDE: a dialog; Hyprland: the share
//! picker, where "allow restore token" must be ticked); the grant is kept with
//! a restore token per launcher, so later runs start silently. One session per run, not one
//! per capture: KDE posts a notification for every new session (lab note 15).

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use zbus::{OwnedObjectPath, OwnedVariant, Variant};

use crate::ax::Rect;
use crate::{bus, portal, pw};

/// One shared monitor: its PipeWire node and where it is, in global logical pixels.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Monitor {
    pub node: u32,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Monitor {
    pub fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
}

struct Session {
    path: OwnedObjectPath,
    /// RemoteDesktop session: input was asked for.
    input: bool,
    /// What the person allowed in the dialog (RemoteDesktop `devices`: 1
    /// keyboard, 2 pointer). GNOME shares the screen with "Allow Remote
    /// Interaction" off, and then every input call fails.
    devices: u32,
    monitors: Vec<Monitor>,
    remote: Option<pw::Remote>,
    /// Logical pixels per stream pixel (x, y), per node, from its last frame.
    pixel: HashMap<u32, (f64, f64)>,
    /// How absolute pointer motion lands, per node: logical pixels per unit
    /// sent (see `input::portal_motion`).
    landing: HashMap<u32, (f64, f64)>,
}

static SESSION: Mutex<Option<Session>> = Mutex::new(None);
/// The pointer as last seen in a frame's cursor metadata (global logical pixels).
static LAST_CURSOR: Mutex<Option<(f64, f64)>> = Mutex::new(None);
/// Where the pointer was last known to be, kept while that is unknown: Cube
/// works on this monitor where windows don't say theirs (`generic`).
static WORK_PLACE: Mutex<Option<(f64, f64)>> = Mutex::new(None);


/// The restore token's file. The desktop ties a grant to the app that started
/// Cube (its app id comes from the systemd unit), so each launcher keeps its
/// own: with one file, allowing Cube in one terminal made KDE ask again in the
/// other, every time. A launcher without an app unit (ssh) uses the plain name.
fn token_file(input: bool) -> std::path::PathBuf {
    let cgroup = std::fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
    match launcher(&cgroup) {
        Some(app) => shared_token_file(input).with_file_name(format!("{}-{app}", token_name(input))),
        None => shared_token_file(input),
    }
}

fn token_name(input: bool) -> &'static str {
    // The RemoteDesktop name predates screen capture through it: kept, so an
    // existing grant still restores silently.
    if input { "remote-desktop-token" } else { "screencast-token" }
}

/// Where older versions kept the one token, for every launcher.
fn shared_token_file(input: bool) -> std::path::PathBuf {
    portal::state_dir().join(token_name(input))
}

/// This launcher's token, else the shared one (perhaps this launcher's grant
/// from an older version; if it is another's, the desktop just asks).
fn saved_token(input: bool) -> Option<String> {
    [token_file(input), shared_token_file(input)]
        .iter()
        .find_map(|f| std::fs::read_to_string(f).ok().map(|t| t.trim().to_string()).filter(|t| !t.is_empty()))
}

/// Ask again next time. The shared one goes too, or it would be restored instead.
fn forget_token(input: bool) {
    let _ = std::fs::remove_file(token_file(input));
    let _ = std::fs::remove_file(shared_token_file(input));
}

/// The app whose systemd unit this process is in, from `/proc/self/cgroup`:
/// `app-<app>-<random>.scope`, `app-<app>@<random>.service` (systemd's
/// desktop environment naming), without the part that changes per start.
fn launcher(cgroup: &str) -> Option<String> {
    let unit = cgroup.trim().rsplit('/').find_map(|u| u.strip_prefix("app-"))?;
    let name = unit.rsplit_once('.')?.0;
    let app = match name.split_once('@') {
        Some((app, _)) => app,
        None => name.rsplit_once('-').map_or(name, |(app, _)| app),
    };
    let safe: String = app.chars().map(|c| if c.is_ascii_alphanumeric() || "._-".contains(c) { c } else { '_' }).collect();
    (!safe.is_empty()).then_some(safe)
}

fn portal_prop(iface: &str, name: &str) -> Option<u32> {
    let conn = bus::session().ok()?;
    bus::get_prop::<u32>(conn, portal::DEST, portal::PATH, &format!("org.freedesktop.portal.{iface}"), name).ok()
}

/// Does the desktop's portal offer RemoteDesktop (mouse and keyboard)?
fn input_offered() -> bool {
    portal_prop("RemoteDesktop", "AvailableDeviceTypes").is_some_and(|t| t & 3 == 3)
}

/// Does the desktop's portal offer ScreenCast of monitors?
fn screencast_offered() -> bool {
    portal_prop("ScreenCast", "AvailableSourceTypes").is_some_and(|t| t & 1 != 0)
}

/// Can Cube see the screen: directly, or through the portal?
pub(crate) fn capture_offered() -> bool {
    direct() || screencast_offered()
}

/// Capture goes straight to the compositor (wlr-screencopy), not the portal.
pub(crate) fn direct() -> bool {
    crate::wlcopy::available()
}

/// How the screen is seen, for `cube setup`.
pub(crate) fn capture_name() -> &'static str {
    if direct() { "Screen capture (wlr-screencopy, no portal)" } else { "Screen sharing (portal)" }
}

fn direct_monitors() -> Result<Vec<Monitor>, String> {
    let outs = crate::wlcopy::outputs()?;
    if outs.is_empty() {
        return Err("the compositor lists no outputs".into());
    }
    Ok(outs.iter().enumerate().map(|(i, o)| Monitor { node: i as u32, x: o.x, y: o.y, w: o.w, h: o.h }).collect())
}

/// Restoring silently is useful only if the grant covers what we asked for.
fn keep_token(input: bool, devices: u32, monitors: usize) -> bool {
    monitors > 0 && (!input || devices & 3 == 3)
}

fn open() -> Result<Session, String> {
    let input = input_offered();
    if !input && !screencast_offered() {
        return Err("this desktop's portal offers neither screen sharing nor remote input (is xdg-desktop-portal and a backend for this desktop installed?)".into());
    }
    let kind = if input { "RemoteDesktop" } else { "ScreenCast" };
    let session = portal::create_session(kind)?;
    let restore = saved_token(input);
    // A later step failing leaves no half-open session behind (KDE notifies per session).
    struct Closer(Option<OwnedObjectPath>);
    impl Drop for Closer {
        fn drop(&mut self) {
            if let Some(p) = self.0.take() {
                portal::close_session(p.as_str());
            }
        }
    }
    let mut closer = Closer(Some(session.clone()));
    let persist = |o: &mut HashMap<&str, Variant>, restore: Option<String>| {
        o.insert("persist_mode", Variant::from(2u32)); // until revoked
        if let Some(t) = restore {
            o.insert("restore_token", Variant::from(t));
        }
    };
    if input {
        let (s, r) = (session.clone(), restore.clone());
        portal::request(
            "RemoteDesktop",
            "SelectDevices",
            move |h| {
                let mut o = portal::options(h);
                o.insert("types", Variant::from(3u32)); // keyboard | pointer
                persist(&mut o, r);
                (s, o)
            },
            Duration::from_secs(10),
        )?;
    }
    // Cursor as metadata where offered (Cube learns where the pointer is),
    // else drawn into the frames.
    let modes = portal_prop("ScreenCast", "AvailableCursorModes").unwrap_or(1);
    let cursor_mode: u32 = if modes & 4 != 0 { 4 } else if modes & 2 != 0 { 2 } else { 1 };
    let s = session.clone();
    portal::request(
        "ScreenCast",
        "SelectSources",
        move |h| {
            let mut o = portal::options(h);
            o.insert("types", Variant::from(1u32)); // monitors
            o.insert("multiple", Variant::from(true));
            o.insert("cursor_mode", Variant::from(cursor_mode));
            if !input {
                persist(&mut o, restore);
            }
            (s, o)
        },
        // Some desktops ask here rather than at Start (Hyprland's share picker).
        Duration::from_secs(120),
    )?;
    let s = session.clone();
    let started = portal::request(
        kind,
        "Start",
        move |h| (s, "", portal::options(h)),
        Duration::from_secs(120),
    )?;
    // A backend that doesn't say is taken to have allowed what was asked.
    let devices = if input { portal::get::<u32>(&started, "devices").unwrap_or(3) } else { 0 };
    let streams: Vec<(u32, HashMap<String, OwnedVariant>)> = portal::get(&started, "streams").unwrap_or_default();
    let mut outputs = None;
    let mut unplaced = None;
    let mut monitors = vec![];
    for (node, p) in streams {
        let pair = |k: &str| p.get(k).and_then(|v| <(i32, i32)>::try_from(v.clone()).ok()).map(|(a, b)| (a as f64, b as f64));
        let (w, h) = pair("size").unwrap_or((0.0, 0.0));
        if w <= 0.0 || h <= 0.0 {
            unplaced = Some("the portal didn't give a usable screen size".into());
            continue;
        }
        let at = match pair("position") {
            Some(at) => Ok(at),
            None => place((w, h), outputs.get_or_insert_with(|| crate::wlcopy::output_places().unwrap_or_default())),
        };
        match at {
            Ok((x, y)) => monitors.push(Monitor { node, x, y, w, h }),
            Err(e) => unplaced = Some(e),
        }
    }
    if !keep_token(input, devices, monitors.len()) {
        // Ask again next run. A screen without input still works for this session.
        forget_token(input);
    } else if let Some(t) = portal::get::<String>(&started, "restore_token") {
        let _ = std::fs::create_dir_all(portal::state_dir());
        let _ = std::fs::write(token_file(input), t);
    }
    if monitors.is_empty() {
        let why = unplaced.unwrap_or_else(|| "the portal shared no screen".into());
        return Err(format!("{NO_MONITOR}{why}"));
    }
    closer.0 = None;
    Ok(Session { path: session, input, devices, monitors, remote: None, pixel: HashMap::new(), landing: HashMap::new() })
}

/// Where a stream the portal gave without a `position` sits, from the
/// outputs' places: the whole workspace (KDE offers it as one stream: opensky
/// PR #362) starts at the layout's corner; a stream the size of exactly one
/// output is that output. A single stream with no outputs known is at 0,0.
fn place((w, h): (f64, f64), outputs: &[Rect]) -> Result<(f64, f64), String> {
    let near = |a: f64, b: f64| (a - b).abs() <= 1.0;
    if outputs.is_empty() {
        return Ok((0.0, 0.0));
    }
    let (x0, y0) = outputs.iter().fold((f64::MAX, f64::MAX), |(x, y), o| (x.min(o.x), y.min(o.y)));
    let (x1, y1) = outputs.iter().fold((f64::MIN, f64::MIN), |(x, y), o| (x.max(o.x + o.w), y.max(o.y + o.h)));
    if near(w, x1 - x0) && near(h, y1 - y0) {
        return Ok((x0, y0));
    }
    let same: Vec<&Rect> = outputs.iter().filter(|o| near(o.w, w) && near(o.h, h)).collect();
    match same[..] {
        [o] => Ok((o.x, o.y)),
        _ => Err(format!("the desktop shared a {w}x{h} screen without saying where it is, and Cube can't tell which monitor that is; share the monitors one by one (not the whole workspace)")),
    }
}

/// Run `f` with the session, opening it on first use.
fn with<T>(f: impl FnOnce(&mut Session) -> Result<T, String>) -> Result<T, String> {
    let mut g = SESSION.lock().unwrap();
    if g.is_none() {
        *g = Some(open()?);
    }
    f(g.as_mut().expect("opened"))
}

/// Open the session now (shows the desktop's dialog the first time).
pub(crate) fn prepare() -> Result<(), String> {
    monitors().map(|_| ())
}

/// Forget the session after it failed (revoked, closed): the next use opens a new one.
pub(crate) fn reset() {
    if let Some(s) = SESSION.lock().unwrap().take() {
        portal::close_session(s.path.as_str());
    }
}

/// The shared monitors (opens the session if needed).
pub(crate) fn monitors() -> Result<Vec<Monitor>, String> {
    if direct() {
        return direct_monitors();
    }
    with(|s| Ok(s.monitors.clone()))
}

/// The session path for RemoteDesktop calls, and the monitors (for absolute motion).
pub(crate) fn input_session() -> Result<(OwnedObjectPath, Vec<Monitor>), String> {
    with(|s| {
        if !s.input {
            Err("this desktop's portal has no RemoteDesktop, so Cube can't use the mouse and keyboard here".into())
        } else if s.devices & 3 != 3 {
            Err(NOT_ALLOWED.into())
        } else {
            Ok((s.path.clone(), s.monitors.clone()))
        }
    })
}

const NOT_ALLOWED: &str = "the screen is shared, but mouse and keyboard weren't allowed in the desktop's sharing dialog (GNOME: \"Allow Remote Interaction\"); run `cube setup` to be asked again";

const NO_MONITOR: &str = "Cube couldn't use the screen share: ";

/// For `cube setup`: ask once more after an unusable grant, never after cancellation.
pub(crate) fn ask_input_again() -> Result<(OwnedObjectPath, Vec<Monitor>), String> {
    match input_session() {
        Err(e) if e == NOT_ALLOWED || e.starts_with(NO_MONITOR) => {
            reset();
            // For NO_MONITOR, open already removed the token for that session kind.
            if e == NOT_ALLOWED {
                forget_token(true);
            }
            input_session()
        }
        r => r,
    }
}

/// The monitor of `ms` holding a global point, else the first.
pub(crate) fn holding(ms: &[Monitor], x: f64, y: f64) -> Option<&Monitor> {
    ms.iter().find(|m| m.contains(x, y)).or(ms.first())
}

/// The monitor at a global point (else the first).
pub(crate) fn monitor_at(x: f64, y: f64) -> Result<Monitor, String> {
    Ok(*holding(&monitors()?, x, y).expect("at least one monitor"))
}

/// Cube just moved the pointer here.
pub(crate) fn note_cursor(x: f64, y: f64) {
    *LAST_CURSOR.lock().unwrap() = Some((x, y));
    set_work_place(Some((x, y)));
}

pub(crate) fn work_place() -> Option<(f64, f64)> {
    *WORK_PLACE.lock().unwrap()
}

pub(crate) fn set_work_place(at: Option<(f64, f64)>) {
    *WORK_PLACE.lock().unwrap() = at;
}

pub(crate) fn forget_cursor() {
    *LAST_CURSOR.lock().unwrap() = None;
}

/// The pointer as last known: from a frame's cursor metadata or Cube's own
/// motion (no new capture).
pub(crate) fn last_cursor() -> Option<(f64, f64)> {
    *LAST_CURSOR.lock().unwrap()
}

/// Where the stream of the monitor holding (x, y) shows the pointer now,
/// from a fresh frame's cursor metadata.
pub(crate) fn cursor_near(x: f64, y: f64) -> Option<(f64, f64)> {
    if direct() {
        return None; // screencopy doesn't say where the pointer is
    }
    // GNOME can take a frame or two to notice a pointer that came from another monitor.
    let end = Instant::now() + if gnome() { Duration::from_millis(350) } else { Duration::ZERO };
    loop {
        forget_cursor();
        grab_at(x, y).ok()?;
        if last_cursor().is_some() || Instant::now() >= end {
            return last_cursor();
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Logical pixels per pixel of `node`'s stream, once a frame of it came.
pub(crate) fn logical_per_pixel(node: u32) -> Option<(f64, f64)> {
    SESSION.lock().unwrap().as_ref()?.pixel.get(&node).copied()
}

/// How absolute motion on `node` lands, once learned in this session.
pub(crate) fn landing(node: u32) -> Option<(f64, f64)> {
    SESSION.lock().unwrap().as_ref()?.landing.get(&node).copied()
}

pub(crate) fn learn_landing(node: u32, k: (f64, f64)) {
    if let Some(s) = SESSION.lock().unwrap().as_mut() {
        s.landing.insert(node, k);
    }
}

/// Is the portal backend one whose streams can't be paused (see `pw`):
/// xdg-desktop-portal-wlr or -hyprland?
fn unpausable() -> bool {
    bus::has_owner("org.freedesktop.impl.portal.desktop.wlr") || bus::has_owner("org.freedesktop.impl.portal.desktop.hyprland")
}

/// GNOME's own screen sharing, behind its portal.
fn gnome() -> bool {
    bus::has_owner("org.gnome.Mutter.ScreenCast")
}

fn source() -> pw::Source {
    match (unpausable(), gnome()) {
        (true, _) => pw::Source::Unpausable,
        (_, true) => pw::Source::Gnome,
        _ => pw::Source::Other,
    }
}

/// Grab the monitor holding the point (cx, cy): the frame and that monitor.
fn grab_at(cx: f64, cy: f64) -> Result<(std::sync::Arc<pw::Image>, Monitor), String> {
    let r = with(|s| {
        let m = *holding(&s.monitors, cx, cy).expect("at least one monitor");
        if s.remote.is_none() {
            let conn = bus::session()?;
            let fd: zbus::OwnedFd =
                bus::call(conn, portal::DEST, portal::PATH, "org.freedesktop.portal.ScreenCast", "OpenPipeWireRemote", &(s.path.clone(), HashMap::<&str, Variant>::new()))?;
            s.remote = Some(pw::Remote::connect(fd.into(), source())?);
        }
        let (img, cursor) = s.remote.as_ref().expect("connected").grab(m.node)?;
        let (sx, sy) = (m.w / img.width.max(1) as f64, m.h / img.height.max(1) as f64);
        s.pixel.insert(m.node, (sx, sy));
        if let Some((px, py)) = cursor {
            // Off-stream metadata means unknown, even if we had a position before.
            match img.contains(px, py) {
                true => note_cursor(m.x + px as f64 * sx, m.y + py as f64 * sy),
                false => forget_cursor(),
            }
        }
        Ok((img, m))
    });
    // A stream or portal failure ends the session (revoked, closed); a frame
    // that didn't come in time doesn't.
    if let Err(e) = &r
        && !e.contains("sent no frame")
    {
        reset();
    }
    r
}

/// Capture the global rect (logical pixels) from the monitor holding its
/// centre: (width, height, RGBA) at the stream's resolution.
pub(crate) fn capture(x: f64, y: f64, w: f64, h: f64) -> Result<(usize, usize, Vec<u8>), String> {
    if direct() {
        return crate::wlcopy::capture(x, y, w, h);
    }
    let (img, m) = grab_at(x + w / 2.0, y + h / 2.0)?;
    let (sx, sy) = (img.width as f64 / m.w.max(1.0), img.height as f64 / m.h.max(1.0));
    let px = ((x - m.x).max(0.0) * sx).round() as usize;
    let py = ((y - m.y).max(0.0) * sy).round() as usize;
    Ok(img.rgba(px, py, (w * sx).round() as usize, (h * sy).round() as usize))
}

/// Where the pointer is now, best effort: grabs a frame for its cursor
/// metadata. KWin only sends the cursor when it changed (and not while it's
/// hidden), so this can stay unknown until the pointer moves (lab note 15).
pub(crate) fn cursor() -> Option<(f64, f64)> {
    if direct() {
        return last_cursor(); // screencopy doesn't say where the pointer is
    }
    let (x, y) = last_cursor().or(work_place()).unwrap_or((0.0, 0.0));
    grab_at(x, y).ok()?;
    if last_cursor().is_none() && gnome() {
        let here = work_place();
        // On another monitor: GNOME says so, and that one's frames say where.
        let seen = *monitor_at(x, y).ok().as_ref()?;
        for m in monitors().ok()?.iter().filter(|m| m.node != seen.node) {
            if grab_at(m.x + m.w / 2.0, m.y + m.h / 2.0).is_err() || last_cursor().is_some() {
                break;
            }
        }
        // Finding your pointer there doesn't move Cube's work there.
        set_work_place(here);
    }
    last_cursor()
}

#[cfg(test)]
mod tests {
    #[test]
    fn each_launcher_has_its_own_name() {
        let l = |unit: &str| super::launcher(&format!("0::/user.slice/user-1000.slice/user@1000.service/app.slice/{unit}\n"));
        assert_eq!(l("app-org.kde.konsole-1918.scope/main.scope").as_deref(), Some("org.kde.konsole"));
        assert_eq!(l("app-org.kde.konsole-2044.scope/tab(77).scope"), l("app-org.kde.konsole-1918.scope"));
        assert_eq!(l("app-gnome-code\\x2durl-99.scope").as_deref(), Some("gnome-code_x2durl"));
        assert_eq!(l("app-org.kde.yakuake@autostart.service").as_deref(), Some("org.kde.yakuake"));
        assert_eq!(super::launcher("0::/user.slice/user-1000.slice/session-32.scope\n"), None);
        assert_eq!(super::launcher(""), None);
    }

    #[test]
    fn restore_only_usable_grants() {
        assert!(!super::keep_token(true, 3, 0));
        assert!(!super::keep_token(false, 0, 0));
        assert!(super::keep_token(false, 0, 1));
        for devices in 0..3 {
            assert!(!super::keep_token(true, devices, 1));
        }
        assert!(super::keep_token(true, 3, 1));
        assert!(super::keep_token(true, 7, 2));
    }

    /// Live (by hand, on a Wayland desktop): the outputs' places from xdg-output.
    #[test]
    #[ignore]
    fn live_output_places() {
        println!("outputs {:?}", crate::wlcopy::output_places());
    }

    #[test]
    fn streams_without_position_are_placed_by_size() {
        let r = |x, y, w, h| super::Rect { x, y, w, h };
        let two = [r(0.0, 0.0, 1920.0, 1080.0), r(1920.0, -200.0, 1280.0, 1024.0)];
        // The whole workspace: 3200 × 1280 from (0, -200).
        assert_eq!(super::place((3200.0, 1280.0), &two), Ok((0.0, -200.0)));
        assert_eq!(super::place((1280.0, 1024.0), &two), Ok((1920.0, -200.0)));
        assert!(super::place((1920.0, 1080.0), &[r(0.0, 0.0, 1920.0, 1080.0), r(1920.0, 0.0, 1920.0, 1080.0)]).is_err());
        assert_eq!(super::place((1536.0, 960.0), &[r(0.0, 0.0, 1536.0, 960.0)]), Ok((0.0, 0.0)));
        assert_eq!(super::place((800.0, 600.0), &[]), Ok((0.0, 0.0)));
    }

    /// Live check on a desktop with screen sharing (run by hand:
    /// `cargo test -p cube-linux live_grabs -- --ignored --nocapture`): grabs
    /// after the stream sat paused must show the screen as it is now, not as it
    /// was when the stream paused. Needs something on screen that changes.
    #[test]
    #[ignore]
    fn live_grabs_are_fresh() {
        let m = super::monitors().expect("screen sharing");
        let (x, y, w, h) = (m[0].x, m[0].y, m[0].w, m[0].h);
        let mut frames = vec![];
        for i in 0..4 {
            let t = std::time::Instant::now();
            let f = super::capture(x, y, w, h).expect("grab");
            println!("grab {i}: {}x{} in {} ms, cursor {:?}", f.0, f.1, t.elapsed().as_millis(), super::last_cursor());
            frames.push(f.2);
            std::thread::sleep(std::time::Duration::from_millis(1500));
        }
        let differs = frames.windows(2).filter(|p| p[0] != p[1]).count();
        println!("{differs} of 3 consecutive pairs differ");
        assert!(differs > 0, "every grab returned the same pixels: stale frames?");
    }
}
