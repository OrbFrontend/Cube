//! The X11 desktop route (Xfce, MATE, Cinnamon, i3, any X11 session), through
//! the pure-Rust `x11rb` (no libX11 or libxcb): lab note 15.
//!
//! - Windows: EWMH (`_NET_CLIENT_LIST_STACKING`, `_NET_WM_PID`,
//!   `_NET_ACTIVE_WINDOW`), client areas from `TranslateCoordinates`.
//! - Capture: `GetImage` of the screen area (what you see).
//! - Input: XTest. Cube's events come from the XTEST devices, so the watcher
//!   can tell them from yours exactly.
//! - Watching: XInput2 raw events say which key or button (so Esc pauses, as
//!   on macOS) without grabbing anything; the pause shortcut (Meta+Shift+P)
//!   is an ordinary key grab.

use std::sync::{Mutex, OnceLock};

use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xinput::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{self, AtomEnum, ClientMessageEvent, ConnectionExt as _, EventMask, ImageFormat, MapState, ModMask};
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

use crate::ax::Rect;
use crate::desk::{Desk, Win};

struct X {
    c: RustConnection,
    root: u32,
    width: u16,
    height: u16,
    atoms: Atoms,
}

struct Atoms {
    client_list_stacking: u32,
    client_list: u32,
    active_window: u32,
    current_desktop: u32,
    wm_desktop: u32,
    wm_pid: u32,
    wm_name: u32,
    frame_extents: u32,
    utf8: u32,
    wm_window_type: u32,
    type_normal: u32,
    type_dialog: u32,
    wm_state: u32,
    state_hidden: u32,
}

fn connect() -> Result<X, String> {
    let (c, screen) = x11rb::connect(None).map_err(|e| format!("X11: {e}"))?;
    let s = &c.setup().roots[screen];
    let (root, width, height) = (s.root, s.width_in_pixels, s.height_in_pixels);
    let atom = |n: &str| -> Result<u32, String> { Ok(c.intern_atom(false, n.as_bytes()).map_err(|e| e.to_string())?.reply().map_err(|e| e.to_string())?.atom) };
    let atoms = Atoms {
        client_list_stacking: atom("_NET_CLIENT_LIST_STACKING")?,
        client_list: atom("_NET_CLIENT_LIST")?,
        active_window: atom("_NET_ACTIVE_WINDOW")?,
        current_desktop: atom("_NET_CURRENT_DESKTOP")?,
        wm_desktop: atom("_NET_WM_DESKTOP")?,
        wm_pid: atom("_NET_WM_PID")?,
        wm_name: atom("_NET_WM_NAME")?,
        frame_extents: atom("_NET_FRAME_EXTENTS")?,
        utf8: atom("UTF8_STRING")?,
        wm_window_type: atom("_NET_WM_WINDOW_TYPE")?,
        type_normal: atom("_NET_WM_WINDOW_TYPE_NORMAL")?,
        type_dialog: atom("_NET_WM_WINDOW_TYPE_DIALOG")?,
        wm_state: atom("_NET_WM_STATE")?,
        state_hidden: atom("_NET_WM_STATE_HIDDEN")?,
    };
    Ok(X { c, root, width, height, atoms })
}

fn x() -> Result<&'static X, String> {
    static X_: OnceLock<Result<X, String>> = OnceLock::new();
    X_.get_or_init(connect).as_ref().map_err(Clone::clone)
}

/// The root window's size: the whole screen, every monitor.
pub(crate) fn root_size() -> Result<(f64, f64), String> {
    let x = x()?;
    Ok((x.width as f64, x.height as f64))
}

/// Can Cube talk to the X server?
pub(crate) fn available() -> bool {
    x().is_ok()
}

fn err(e: impl std::fmt::Display) -> String {
    format!("X11: {e}")
}

impl X {
    fn u32s(&self, win: u32, prop: u32, ty: impl Into<u32>) -> Vec<u32> {
        self.c
            .get_property(false, win, prop, ty.into(), 0, 4096)
            .ok()
            .and_then(|c| c.reply().ok())
            .and_then(|r| r.value32().map(|v| v.collect()))
            .unwrap_or_default()
    }
    fn text(&self, win: u32, prop: u32, ty: impl Into<u32>) -> Option<String> {
        let r = self.c.get_property(false, win, prop, ty.into(), 0, 1024).ok()?.reply().ok()?;
        (!r.value.is_empty()).then(|| String::from_utf8_lossy(&r.value).into_owned())
    }
}

/// Two properties, independent of how many windows are open.
pub(crate) fn active_window() -> Option<(i32, String)> {
    let x = x().ok()?;
    let w = *x.u32s(x.root, x.atoms.active_window, AtomEnum::WINDOW).first()?;
    let pid = *x.u32s(w, x.atoms.wm_pid, AtomEnum::CARDINAL).first()? as i32;
    (w != 0 && pid > 0).then(|| (pid, format!("x11:{w}")))
}

/// The title of the window with this key of `active_window`'s.
pub(crate) fn title(key: &str) -> Option<String> {
    let (x, w) = (x().ok()?, key.strip_prefix("x11:")?.parse().ok()?);
    x.text(w, x.atoms.wm_name, x.atoms.utf8).or_else(|| x.text(w, AtomEnum::WM_NAME.into(), AtomEnum::ANY))
}

/// Normal windows and dialogs of the current desktop, front to back.
pub(crate) fn desk() -> Result<Desk, String> {
    let x = x()?;
    let a = &x.atoms;
    let mut list = x.u32s(x.root, a.client_list_stacking, AtomEnum::WINDOW);
    if list.is_empty() {
        list = x.u32s(x.root, a.client_list, AtomEnum::WINDOW);
    }
    let active = x.u32s(x.root, a.active_window, AtomEnum::WINDOW).first().copied().filter(|w| *w != 0);
    let current = x.u32s(x.root, a.current_desktop, AtomEnum::CARDINAL).first().copied();
    let mut windows = vec![];
    let mut active_pid = None;
    for &w in list.iter().rev() {
        let pid = x.u32s(w, a.wm_pid, AtomEnum::CARDINAL).first().map(|p| *p as i32).unwrap_or(-1);
        if Some(w) == active {
            active_pid = Some(pid).filter(|p| *p > 0);
        }
        let types = x.u32s(w, a.wm_window_type, AtomEnum::ATOM);
        if !types.is_empty() && !types.iter().any(|t| *t == a.type_normal || *t == a.type_dialog) {
            continue;
        }
        if x.u32s(w, a.wm_state, AtomEnum::ATOM).contains(&a.state_hidden) {
            continue;
        }
        if let (Some(d), Some(cur)) = (x.u32s(w, a.wm_desktop, AtomEnum::CARDINAL).first(), current)
            && *d != cur
            && *d != u32::MAX
        {
            continue;
        }
        let Some(attrs) = x.c.get_window_attributes(w).ok().and_then(|c| c.reply().ok()) else { continue };
        if attrs.map_state != MapState::VIEWABLE {
            continue;
        }
        let Some(g) = x.c.get_geometry(w).ok().and_then(|c| c.reply().ok()) else { continue };
        let Some(p) = x.c.translate_coordinates(w, x.root, 0, 0).ok().and_then(|c| c.reply().ok()) else { continue };
        if g.width < 40 || g.height < 40 {
            continue;
        }
        let caption = x.text(w, a.wm_name, a.utf8).or_else(|| x.text(w, AtomEnum::WM_NAME.into(), AtomEnum::ANY)).unwrap_or_default();
        let class = x.text(w, AtomEnum::WM_CLASS.into(), AtomEnum::STRING).and_then(|c| c.split('\0').nth(1).map(str::to_string)).unwrap_or_default();
        let (x0, y0, ww, wh) = (p.dst_x as f64, p.dst_y as f64, g.width as f64, g.height as f64);
        // The window manager's frame (left, right, top, bottom): GTK 3 counts
        // its window coordinates from there (lab 47).
        let boxes = match x.u32s(w, a.frame_extents, AtomEnum::CARDINAL)[..] {
            [l, r, t, b] if l + r + t + b > 0 => {
                let [l, r, t, b] = [l, r, t, b].map(f64::from);
                vec![[x0 - l, y0 - t, ww + l + r, wh + t + b]]
            }
            _ => vec![],
        };
        windows.push(Win {
            key: format!("x11:{w}"),
            pid,
            class,
            desktop: String::new(),
            caption,
            x: x0,
            y: y0,
            w: ww,
            h: wh,
            active: Some(w) == active,
            exact: true,
            boxes,
        });
    }
    Ok(Desk { windows, cursor: cursor(), active_pid })
}

fn pointer() -> Option<xproto::QueryPointerReply> {
    let x = x().ok()?;
    x.c.query_pointer(x.root).ok()?.reply().ok()
}

pub(crate) fn buttons_up() -> bool {
    use xproto::KeyButMask as M;
    let buttons = M::BUTTON1 | M::BUTTON2 | M::BUTTON3 | M::BUTTON4 | M::BUTTON5;
    pointer().is_some_and(|p| p.mask & buttons == M::default())
}

pub(crate) fn cursor() -> Option<(f64, f64)> {
    let p = pointer()?;
    Some((p.root_x as f64, p.root_y as f64))
}

/// Ask the window manager to activate `pid`'s front-most window (or the one with this `key`).
pub(crate) fn activate(pid: i32, key: Option<&str>) -> bool {
    let Ok(d) = desk() else { return false };
    let Some(win) = d.windows.iter().find(|w| w.pid == pid && key.is_none_or(|k| w.key == k)) else { return false };
    let Some(id) = win.key.strip_prefix("x11:").and_then(|k| k.parse::<u32>().ok()) else { return false };
    let Ok(x) = x() else { return false };
    // Source 2: a pager, which window managers obey without focus-stealing checks.
    let ev = ClientMessageEvent::new(32, id, x.atoms.active_window, [2u32, 0, 0, 0, 0]);
    let sent = x.c.send_event(false, x.root, EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY, ev).is_ok();
    let _ = x.c.flush();
    sent
}

/// The screen area (x, y, w, h) as RGBA: what you see there, covered parts included.
pub(crate) fn capture(r: Rect) -> Result<(usize, usize, Vec<u8>), String> {
    let x = x()?;
    let x0 = (r.x.max(0.0) as i32).min(x.width as i32 - 1);
    let y0 = (r.y.max(0.0) as i32).min(x.height as i32 - 1);
    let w = ((r.w as i32).min(x.width as i32 - x0)).max(1) as u16;
    let h = ((r.h as i32).min(x.height as i32 - y0)).max(1) as u16;
    let img = x.c.get_image(ImageFormat::Z_PIXMAP, x.root, x0 as i16, y0 as i16, w, h, !0).map_err(err)?.reply().map_err(err)?;
    let setup = x.c.setup();
    let bpp = setup.pixmap_formats.iter().find(|f| f.depth == img.depth).map(|f| f.bits_per_pixel).unwrap_or(0);
    let red_mask = setup.roots.iter().flat_map(|s| &s.allowed_depths).flat_map(|d| &d.visuals).find(|v| v.visual_id == img.visual).map(|v| v.red_mask).unwrap_or(0xff0000);
    if bpp != 32 {
        return Err(format!("X11: {}-bit pixels aren't supported (only 24/32-bit colour)", img.depth));
    }
    let (w, h) = (w as usize, h as usize);
    let rgba = crate::screen::into_rgba(img.data, w, h, w * 4, red_mask != 0xff)?;
    Ok((w, h, rgba))
}

// ---- input (XTest) ------------------------------------------------------------

fn fake(kind: u8, detail: u8, x_: i16, y_: i16) -> Result<(), String> {
    let x = x()?;
    x.c.xtest_fake_input(kind, detail, x11rb::CURRENT_TIME, x.root, x_, y_, 0).map_err(err)?;
    x.c.flush().map_err(err)
}

pub(crate) fn motion(px: f64, py: f64) -> Result<(), String> {
    fake(xproto::MOTION_NOTIFY_EVENT, 0, px.round() as i16, py.round() as i16)
}

/// X button: 1 left, 2 middle, 3 right, 4/5 wheel up/down.
pub(crate) fn button(b: u8, down: bool) -> Result<(), String> {
    fake(if down { xproto::BUTTON_PRESS_EVENT } else { xproto::BUTTON_RELEASE_EVENT }, b, 0, 0)
}

/// `n` wheel clicks; positive scrolls content down.
pub(crate) fn wheel(n: i32) -> Result<(), String> {
    let b = if n > 0 { 5 } else { 4 };
    for _ in 0..n.unsigned_abs() {
        button(b, true)?;
        button(b, false)?;
        std::thread::sleep(std::time::Duration::from_millis(12));
    }
    Ok(())
}

/// An evdev keycode (Linux input codes): X keycodes are evdev + 8.
pub(crate) fn key_code(evdev: i32, down: bool) -> Result<(), String> {
    fake(if down { xproto::KEY_PRESS_EVENT } else { xproto::KEY_RELEASE_EVENT }, (evdev + 8) as u8, 0, 0)?;
    // A release the server hasn't read when the process exits is lost, and the key stays down.
    if down { Ok(()) } else { x()?.c.sync().map_err(err) }
}

/// The keyboard map, cached: keycode → keysyms.
struct Keymap {
    min: u8,
    per: usize,
    syms: Vec<u32>,
    /// Keycodes with no keysyms, highest first, lent to characters the layout
    /// lacks. A lent keycode keeps its character (no key sends it), and is
    /// listed in the root window's `_CUBE_LENT_KEYCODES`, so later Cube
    /// processes lend it again instead of using up the free ones.
    spares: Vec<u8>,
    lent: Vec<u32>,
    lent_atom: u32,
    /// The spare to lend next, round robin.
    next: usize,
}

static KEYMAP: Mutex<Option<Keymap>> = Mutex::new(None);

fn keymap() -> Result<std::sync::MutexGuard<'static, Option<Keymap>>, String> {
    let mut g = KEYMAP.lock().unwrap();
    if g.is_none() {
        let x = x()?;
        let (min, max) = (x.c.setup().min_keycode, x.c.setup().max_keycode);
        let r = x.c.get_keyboard_mapping(min, max - min + 1).map_err(err)?.reply().map_err(err)?;
        let per = r.keysyms_per_keycode as usize;
        let lent_atom = x.c.intern_atom(false, b"_CUBE_LENT_KEYCODES").map_err(err)?.reply().map_err(err)?.atom;
        let lent: Vec<u32> = x.u32s(x.root, lent_atom, AtomEnum::CARDINAL).into_iter().filter(|&k| (min as u32..=max as u32).contains(&k)).collect();
        let free = |i: usize| r.keysyms[i * per..(i + 1) * per].iter().all(|s| *s == 0) || lent.contains(&(min as u32 + i as u32));
        let spares = (0..=(max - min) as usize).rev().filter(|&i| free(i)).map(|i| min + i as u8).collect();
        *g = Some(Keymap { min, per, syms: r.keysyms, spares, next: 0, lent, lent_atom });
    }
    Ok(g)
}

impl Keymap {
    /// (keycode, needs Shift) for a keysym the map has.
    fn find(&self, sym: u32) -> Option<(u8, bool)> {
        self.syms.chunks(self.per).enumerate().find_map(|(i, chunk)| match (chunk.first(), chunk.get(1)) {
            (Some(&s), _) if s == sym => Some((self.min + i as u8, false)),
            (_, Some(&s)) if s == sym => Some((self.min + i as u8, true)),
            _ => None,
        })
    }

    /// Lend the next spare, not one holding a keysym in `keep`, to `sym`
    /// (queued; the caller syncs and waits).
    fn lend(&mut self, x: &X, sym: u32, keep: &[u32]) -> Result<Option<u8>, String> {
        for _ in 0..self.spares.len() {
            let kc = self.spares[self.next % self.spares.len()];
            self.next += 1;
            let at = (kc - self.min) as usize * self.per;
            if keep.contains(&self.syms[at]) {
                continue;
            }
            x.c.change_keyboard_mapping(1, kc, 2, &[sym, sym]).map_err(err)?;
            if !self.lent.contains(&(kc as u32)) {
                self.lent.push(kc as u32);
                x.c.change_property32(xproto::PropMode::REPLACE, x.root, self.lent_atom, AtomEnum::CARDINAL, &self.lent).map_err(err)?;
            }
            self.syms[at..at + self.per].fill(0);
            self.syms[at] = sym;
            self.syms[at + 1] = sym;
            return Ok(Some(kc));
        }
        Ok(None)
    }
}

/// Map every keysym of a text the layout lacks onto a spare keycode of its
/// own, before typing it. An app reads a remapped key with the mapping as the
/// server has it when the app gets to the event, so a key remapped while
/// typing is read wrong by a busy app: reading each event 20 ms late,
/// "wörld" came out "wàrld" (lab 27). With every character on its own key,
/// nothing changes while typing. Remapping a key while typing can't be made
/// safe, since a busy app falls further behind with every key, so a text
/// needing more such keys than are free is refused before anything is typed
/// (an X server has about 18).
pub(crate) fn preload(syms: &[i32]) -> Result<(), String> {
    let mut g = keymap()?;
    let km = g.as_mut().expect("loaded");
    let keep: Vec<u32> = syms.iter().map(|&s| s as u32).collect();
    let mut missing: Vec<u32> = keep.iter().copied().filter(|&s| km.find(s).is_none()).collect();
    missing.sort_unstable();
    missing.dedup();
    let free = km.spares.iter().filter(|&&kc| !keep.contains(&km.syms[(kc - km.min) as usize * km.per])).count();
    if missing.len() > free {
        return Err(format!(
            "this text has {} different characters the keyboard layout has no key for, and X11 has {free} free keys to lend them; type it in parts with at most {free} such characters each",
            missing.len()
        ));
    }
    let x = x()?;
    for &sym in &missing {
        km.lend(x, sym, &keep)?;
    }
    let lent = !missing.is_empty();
    if lent {
        x.c.sync().map_err(err)?;
        std::thread::sleep(std::time::Duration::from_millis(20)); // clients refresh their maps
    }
    Ok(())
}

/// (keycode, needs Shift) for a keysym, lending it a spare keycode when the
/// layout has no key for it (texts are preloaded first: see `preload`).
fn keycode_for(sym: u32) -> Result<(u8, bool), String> {
    let mut g = keymap()?;
    let km = g.as_mut().expect("loaded");
    if let Some(k) = km.find(sym) {
        return Ok(k);
    }
    let x = x()?;
    let kc = km.lend(x, sym, &[])?.ok_or("X11: no free keycode to type this character")?;
    x.c.sync().map_err(err)?;
    std::thread::sleep(std::time::Duration::from_millis(20)); // clients refresh their maps
    Ok((kc, false))
}

/// Wait (up to 1.5 s) until no modifier key is held down. Keys Cube sends
/// combine with the ones the person still holds: with Ctrl held, typing "abc"
/// became Ctrl+A, Ctrl+B, Ctrl+C (lab 27; opensky #415).
pub(crate) fn wait_modifiers_up() -> Result<(), String> {
    const NAMES: [&str; 8] = ["Shift", "Caps Lock", "Ctrl", "Alt", "Num Lock", "Mod3", "Super", "AltGr"];
    let x = x()?;
    let map = x.c.get_modifier_mapping().map_err(err)?.reply().map_err(err)?;
    let per = map.keycodes.len() / 8;
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(1500);
    loop {
        let keys = x.c.query_keymap().map_err(err)?.reply().map_err(err)?.keys;
        let down = |k: u8| k != 0 && keys[k as usize / 8] & (1 << (k % 8)) != 0;
        let held: Vec<&str> = (0..8).filter(|&m| map.keycodes[m * per..(m + 1) * per].iter().any(|&k| down(k))).map(|m| NAMES[m]).collect();
        if held.is_empty() {
            return Ok(());
        }
        if std::time::Instant::now() > deadline {
            return Err(format!("{} is held down on the keyboard, and keys sent now would combine with it; nothing was sent", held.join("+")));
        }
        std::thread::sleep(std::time::Duration::from_millis(30));
    }
}

/// Resolve Shift before sending anything so the focus guard also runs
/// between Shift and the character. X keycodes start eight above evdev.
pub(crate) fn stroke(sym: i32) -> Result<(i32, bool), String> {
    let (kc, shift) = keycode_for(sym as u32)?;
    Ok((i32::from(kc) - 8, shift))
}

// ---- watching: XInput2 raw events and the pause grab ---------------------------

const XK_ESCAPE: u32 = 0xff1b;
const XK_P: u32 = 0x70;

/// Watch the user's input on a thread of its own. Ok once it listens.
pub(crate) fn watch() -> Result<(), String> {
    use cube_frame::watch as seen;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let run = |tx: &std::sync::mpsc::Sender<Result<(), String>>| -> Result<(), String> {
            let (c, screen) = x11rb::connect(None).map_err(err)?;
            let root = c.setup().roots[screen].root;
            c.xinput_xi_query_version(2, 2).map_err(err)?.reply().map_err(|_| "X11: XInput 2.2 is missing".to_string())?;
            // Cube's own XTest input comes from these devices.
            let ours: Vec<u16> = c
                .xinput_xi_query_device(0u16)
                .map_err(err)?
                .reply()
                .map_err(err)?
                .infos
                .iter()
                .filter(|d| String::from_utf8_lossy(&d.name).contains("XTEST"))
                .map(|d| d.deviceid)
                .collect();
            let mask = xinput::XIEventMask::RAW_KEY_PRESS | xinput::XIEventMask::RAW_BUTTON_PRESS | xinput::XIEventMask::RAW_MOTION;
            c.xinput_xi_select_events(root, &[xinput::EventMask { deviceid: 1 /* all master devices */, mask: vec![mask] }]).map_err(err)?.check().map_err(err)?;
            let esc = keycode_for(XK_ESCAPE).map(|k| k.0).unwrap_or(9);
            let pause = grab_pause(&c, root)?;
            c.flush().map_err(err)?;
            let _ = tx.send(Ok(()));
            loop {
                match c.wait_for_event().map_err(err)? {
                    Event::XinputRawKeyPress(e) if !ours.contains(&e.sourceid) => seen::saw_key(e.detail as u8 == esc),
                    Event::XinputRawButtonPress(e) if !ours.contains(&e.sourceid) => {
                        if (1..=3).contains(&e.detail) {
                            let at = c.query_pointer(root).ok().and_then(|q| q.reply().ok()).map(|q| (q.root_x as f64, q.root_y as f64));
                            let (x, y) = at.unwrap_or((f64::NAN, f64::NAN));
                            seen::saw_click(x, y);
                        } else {
                            seen::saw_input(seen::now());
                        }
                    }
                    Event::XinputRawMotion(e) if !ours.contains(&e.sourceid) => seen::saw_input(seen::now()),
                    Event::KeyPress(e) if Some(e.detail) == pause => seen::saw_pause_shortcut(),
                    _ => {}
                }
            }
        };
        if let Err(e) = run(&tx) {
            eprintln!("X11 input watch stopped: {e}");
            let _ = tx.send(Err(e));
        }
    });
    rx.recv().unwrap_or_else(|_| Err("X11 input watch didn't start".into()))
}

/// Grab the pause shortcut, Meta+Shift+P, with or without Caps/Num Lock, and
/// record how that went. Its keycode, when there is one.
fn grab_pause(c: &RustConnection, root: u32) -> Result<Option<u8>, String> {
    let p = match keycode_for(XK_P) {
        Ok((p, _)) => p,
        Err(e) => {
            crate::shortcuts::set_status(Err(e));
            return Ok(None);
        }
    };
    let base = ModMask::M4 | ModMask::SHIFT;
    let mut ok = true;
    for extra in [ModMask::from(0u16), ModMask::LOCK, ModMask::M2, ModMask::LOCK | ModMask::M2] {
        ok &= c.grab_key(false, root, base | extra, p, xproto::GrabMode::ASYNC, xproto::GrabMode::ASYNC).map_err(err)?.check().is_ok();
    }
    crate::shortcuts::set_status(if ok { Ok("Meta+Shift+P".into()) } else { Err("another program already uses Meta+Shift+P".into()) });
    Ok(Some(p))
}
