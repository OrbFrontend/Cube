//! Pointer and keyboard input (tier 3), by whatever the desktop offers:
//! - X11: XTest;
//! - wlroots-family Wayland (Hyprland, Sway, niri, …): virtual pointer and
//!   keyboard devices (`vinput`), no dialog;
//! - other Wayland (KDE, GNOME): the RemoteDesktop portal on Cube's one portal
//!   session (`cast`). It asks you the first time; the grant is kept with a
//!   restore token, so later runs start silently (lab note 12).
//!
//! `CUBE_INPUT=x11|wlr|portal` forces one. None can send events to one app
//! (macOS's tier 2, `CGEventPostToPid`): `Route::Pid` does nothing here, and
//! keys always go to the focused window.
//!
//! Text is inserted through AT-SPI when the focused field supports it: no
//! key events, so an input method (ibus) can't rewrite it.

use std::collections::HashMap;
pub use cube_frame::input::{Button, Route};
use std::thread::sleep;
use std::time::Duration;

use zbus::zvariant::{OwnedObjectPath, Value};

use crate::desk::{self, Route as DeskRoute};
use crate::{bus, cast, keymap, portal, screen, watch};

const CTRL: u64 = 1 << 0;
const SHIFT: u64 = 1 << 1;
const OPT: u64 = 1 << 2; // Alt
const SUPER: u64 = 1 << 3;

const KEY_LEFTCTRL: i32 = 29;
const KEY_LEFTSHIFT: i32 = 42;
const KEY_LEFTALT: i32 = 56;
const KEY_LEFTMETA: i32 = 125;
const KEY_ENTER: i32 = 28;
const KEY_TAB: i32 = 15;
const BTN_LEFT: i32 = 0x110;
const BTN_RIGHT: i32 = 0x111;

/// A key: evdev keycode for named keys, keysym for characters (so shortcuts
/// follow the keyboard layout, as they do when typed).
#[derive(Debug, Clone, Copy, PartialEq)]
enum Key {
    Code(i32),
    Sym(i32),
}

fn named(name: &str) -> Option<i32> {
    Some(match name {
        "return" | "enter" => KEY_ENTER,
        "tab" => KEY_TAB,
        "space" => 57,
        "delete" | "backspace" => 14,
        "escape" | "esc" => 1,
        "left" => 105,
        "right" => 106,
        "up" => 103,
        "down" => 108,
        "home" => 102,
        "end" => 107,
        "pageup" | "page_up" => 104,
        "pagedown" | "page_down" => 109,
        "forwarddelete" | "fwddelete" | "del" => 111,
        "insert" => 110,
        "f1" => 59, "f2" => 60, "f3" => 61, "f4" => 62, "f5" => 63, "f6" => 64,
        "f7" => 65, "f8" => 66, "f9" => 67, "f10" => 68, "f11" => 87, "f12" => 88,
        _ => return None,
    })
}

/// X keysym for a character (Latin-1 maps directly; the rest via the Unicode range).
fn keysym(c: char) -> i32 {
    let cp = c as u32;
    if (0x20..=0x7e).contains(&cp) || (0xa0..=0xff).contains(&cp) { cp as i32 } else { (0x0100_0000 | cp) as i32 }
}

/// Parse "ctrl+shift+n" into (modifier flags, key). `cmd` means Ctrl here,
/// so a Mac-style combo still does the usual thing; `meta`/`super` is the logo key.
fn parse_combo(combo: &str) -> Result<(u64, Key), String> {
    let mut flags = 0;
    let mut key = None;
    for part in combo.to_lowercase().split('+').map(str::trim) {
        match part {
            "cmd" | "command" | "ctrl" | "control" => flags |= CTRL,
            "shift" => flags |= SHIFT,
            "opt" | "option" | "alt" => flags |= OPT,
            "meta" | "super" | "win" | "logo" => flags |= SUPER,
            k => {
                key = Some(match named(k) {
                    Some(code) => Key::Code(code),
                    None => Key::Sym(keysym(key_char(k).ok_or_else(|| format!("unknown key {k:?}"))?)),
                })
            }
        }
    }
    Ok((flags, key.ok_or("combo has no key")?))
}

/// The character a key name types: itself when one character long, else a punctuation name.
fn key_char(k: &str) -> Option<char> {
    let mut chars = k.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        return Some(c);
    }
    Some(match k {
        "comma" => ',',
        "period" => '.',
        "slash" => '/',
        "minus" => '-',
        "equal" | "plus" => '=',
        _ => return None,
    })
}

// ---- where events go: the RemoteDesktop portal, or XTest on X11 -----------------

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Via {
    X11,
    Wlr,
    Portal,
}

impl Via {
    pub fn name(self) -> &'static str {
        match self {
            Via::X11 => "XTest",
            Via::Wlr => "virtual pointer and keyboard",
            Via::Portal => "RemoteDesktop portal",
        }
    }
}

/// How input is sent, decided once.
pub fn via() -> Via {
    static VIA: std::sync::OnceLock<Via> = std::sync::OnceLock::new();
    *VIA.get_or_init(|| match std::env::var("CUBE_INPUT").unwrap_or_default().as_str() {
        "x11" | "xtest" => Via::X11,
        "wlr" | "virtual" => Via::Wlr,
        "portal" => Via::Portal,
        _ if desk::route() == DeskRoute::X11 => Via::X11,
        _ if crate::vinput::available() => Via::Wlr,
        _ => Via::Portal,
    })
}

fn wlr() -> bool {
    via() == Via::Wlr
}

/// Ask for input control now (the desktop's dialog the first time, with the portal).
pub fn prepare() -> Result<(), String> {
    match via() {
        Via::X11 => if crate::x11::available() { Ok(()) } else { Err("can't reach the X server".into()) },
        Via::Wlr => if crate::vinput::available() { Ok(()) } else { Err("this compositor has no virtual pointer".into()) },
        Via::Portal => cast::ask_input_again().map(|_| ()),
    }
}

/// A RemoteDesktop call on Cube's portal session. A failure drops the
/// session (it may have been revoked), so the next use opens a new one.
fn call<B: serde::Serialize + zbus::zvariant::DynamicType>(method: &str, make: impl FnOnce(OwnedObjectPath, &[cast::Monitor]) -> Result<B, String>) -> Result<(), String> {
    let (session, monitors) = cast::input_session()?;
    let body = make(session, &monitors)?;
    let conn = bus::session()?;
    let r = bus::call::<_, ()>(conn, portal::DEST, portal::PATH, "org.freedesktop.portal.RemoteDesktop", method, &body);
    if r.is_err() {
        cast::reset();
    }
    r
}

fn no_opts() -> HashMap<&'static str, Value<'static>> {
    HashMap::new()
}

fn motion(x: f64, y: f64) -> Result<(), String> {
    match via() {
        Via::X11 => return crate::x11::motion(x, y),
        Via::Wlr => crate::vinput::motion(x, y)?,
        Via::Portal => portal_motion(x, y)?,
    }
    cast::note_cursor(x, y);
    Ok(())
}

/// Absolute motion on the portal, made exact. The spec reads the position in
/// the stream's logical pixels, and KWin lands it there; GNOME (Mutter 50)
/// reads it in the stream's own pixels, so at scale 1.25 a point lands at 0.8
/// of its place (lab 27). The first move on a monitor reads where the pointer
/// went and keeps which reading fits; a remainder goes as relative motion,
/// which both take in logical pixels.
fn portal_motion(x: f64, y: f64) -> Result<(), String> {
    let (_, monitors) = cast::input_session()?;
    let m = *cast::holding(&monitors, x, y).ok_or("no screen shared")?;
    let (rx, ry) = (x - m.x, y - m.y);
    call("NotifyPointerMotionAbsolute", |s, _| Ok((s, no_opts(), m.node, rx, ry)))?;
    let went = match cast::landing(m.node) {
        Some((kx, ky)) => (m.x + rx * kx, m.y + ry * ky),
        None => {
            let seen = if desk::route() == DeskRoute::Generic { cast::cursor_near(x, y) } else { desk::cursor() };
            let Some(c) = seen else { return Ok(()) }; // unknown: trust the spec
            if let Some(k) = landing_fit((rx, ry), (c.0 - m.x, c.1 - m.y), cast::logical_per_pixel(m.node)) {
                cast::learn_landing(m.node, k);
            }
            c
        }
    };
    relative(x - went.0, y - went.1)
}

/// Relative pointer motion on the portal, in logical pixels.
fn relative(dx: f64, dy: f64) -> Result<(), String> {
    if dx.abs() < 0.5 && dy.abs() < 0.5 {
        return Ok(());
    }
    call("NotifyPointerMotion", |s, _| Ok((s, no_opts(), dx, dy)))
}

/// Which reading of an absolute position explains where the pointer went
/// (both from the monitor's corner): logical pixels, or the stream's pixels
/// (`pixel`: logical pixels per stream pixel). As logical pixels per unit
/// sent; None when neither fits, or both do (too near the corner to tell).
fn landing_fit(sent: (f64, f64), went: (f64, f64), pixel: Option<(f64, f64)>) -> Option<(f64, f64)> {
    let fits = |k: &(f64, f64)| (sent.0 * k.0 - went.0).abs() <= 2.0 && (sent.1 * k.1 - went.1).abs() <= 2.0;
    let mut fit = [Some((1.0, 1.0)), pixel.filter(|p| *p != (1.0, 1.0))].into_iter().flatten().filter(fits);
    match (fit.next(), fit.next()) {
        (Some(k), None) => Some(k),
        _ => None,
    }
}

/// Wheel clicks for `dy` pixels on the portal outside KDE (about 110 px a
/// click, lab 27): at least one, in the direction of `dy`.
/// Wheel clicks for `dy` pixels: about 110 px each (lab 27, 29), at least one,
/// at most 100 (about ten screens).
fn wheel_clicks(dy: i32) -> i32 {
    let n = (dy as f64 / 110.0).round() as i32;
    if n == 0 { dy.signum() } else { n.clamp(-100, 100) }
}

/// One step of a pointer path from `from` to `to`. Where the portal's absolute
/// motion lands off target first (GNOME, scaled), the step goes as relative
/// motion alone, so a held button doesn't pass through that place.
fn step(from: (f64, f64), to: (f64, f64)) -> Result<(), String> {
    if via() == Via::Portal
        && let Ok((_, monitors)) = cast::input_session()
        && let Some(m) = cast::holding(&monitors, to.0, to.1)
        && cast::landing(m.node).is_some_and(|k| k != (1.0, 1.0))
    {
        relative(to.0 - from.0, to.1 - from.1)?;
        cast::note_cursor(to.0, to.1);
        return Ok(());
    }
    motion(to.0, to.1)
}

/// Put the pointer back where it was, if that was known (the generic route
/// may not know it: then it stays where Cube left it).
fn put_back(was: Option<(f64, f64)>) -> Result<(), String> {
    was.map_or(Ok(()), |(x, y)| motion(x, y))
}

/// Refuse to press anything on a consent or password prompt (`screen::is_protected`):
/// the pointer's window for buttons, the active window for keys. Checked on
/// every press, against fresh window state.
fn guard(pointer: bool) -> Result<(), String> {
    screen::invalidate();
    let d = screen::desk()?;
    // In screen mode every window covers the monitor: the active one is at the pointer.
    let at_pointer = if pointer && desk::route() != DeskRoute::Generic { d.cursor.and_then(|(x, y)| screen::topmost_at(x, y)).map(|w| w.pid) } else { None };
    let pid = at_pointer.or(d.active_pid);
    match pid {
        Some(p) if screen::is_protected(p) => Err("refused: a system consent or password prompt is there".into()),
        _ => Ok(()),
    }
}

fn button(code: i32, down: bool) -> Result<(), String> {
    if down {
        guard(true)?;
    }
    match via() {
        Via::X11 => crate::x11::button(if code == BTN_LEFT { 1 } else { 3 }, down),
        Via::Wlr => crate::vinput::button(code as u32, down),
        Via::Portal => call("NotifyPointerButton", |s, _| Ok((s, no_opts(), code, down as u32))),
    }
}

fn key(k: Key, down: bool) -> Result<(), String> {
    if down {
        guard(false)?;
    }
    match (via(), k) {
        (Via::X11, Key::Code(c)) => crate::x11::key_code(c, down),
        (Via::X11, Key::Sym(sym)) => crate::x11::key_sym(sym, down),
        (Via::Wlr, Key::Code(c)) => crate::vinput::key_code(c, down),
        (Via::Wlr, Key::Sym(sym)) => crate::vinput::key_sym(sym, down),
        (Via::Portal, Key::Code(c)) => call("NotifyKeyboardKeycode", |s, _| Ok((s, no_opts(), c, down as u32))),
        (Via::Portal, Key::Sym(sym)) => call("NotifyKeyboardKeysym", |s, _| Ok((s, no_opts(), sym, down as u32))),
    }
}

fn tap(k: Key) -> Result<(), String> {
    key(k, true)?;
    sleep(Duration::from_millis(8));
    key(k, false)?;
    sleep(Duration::from_millis(8));
    Ok(())
}

/// Keys go to the focused window, so they're only sent while `pid`'s window has focus.
fn ensure_front(pid: i32) -> Result<(), String> {
    screen::invalidate();
    match screen::desk()?.active_pid {
        Some(p) if p == pid => Ok(()),
        _ => Err("the target window isn't focused (on Wayland, keys go to the focused window)".into()),
    }
}

/// The character a keysym from `keysym` stands for.
fn sym_char(sym: i32) -> Option<char> {
    let s = sym as u32;
    char::from_u32(if s & 0xff00_0000 == 0x0100_0000 { s & 0x00ff_ffff } else { s })
}

/// The evdev key at a character's place on a US keyboard (unshifted).
fn us_key(c: char) -> Option<i32> {
    let rows: [(&str, i32); 4] = [("1234567890-=", 2), ("qwertyuiop[]", 16), ("asdfghjkl;'`", 30), ("zxcvbnm,./", 44)];
    if c == '\\' {
        return Some(43);
    }
    rows.iter().find_map(|(row, first)| row.chars().position(|r| r == c).map(|i| first + i as i32))
}

/// A shortcut's character on the portal, as keycodes like typing (lab notes
/// 26, 27): GNOME drops a keysym the active layout lacks without a word, so
/// Ctrl+C sent as `c` does nothing on a Russian layout, and KWin's keysym
/// path is the one with the sticky Shift. The layout's key when it has one
/// (with the Shift or AltGr that types the character there), else the key at
/// the character's US place, which is how apps match shortcuts on layouts
/// without Latin letters.
fn combo_stroke(layout: &keymap::Layout, c: char) -> Result<keymap::Stroke, String> {
    if let Some(s) = layout.get(&c) {
        return Ok(s.clone());
    }
    us_key(c).map(|code| keymap::Stroke { code, mods: vec![] }).ok_or_else(|| format!("the keyboard layout has no key for {c:?}"))
}

pub fn key_combo(pid: i32, combo: &str) -> Result<(), String> {
    let (flags, mut k) = parse_combo(combo)?;
    ensure_front(pid)?;
    let mut mods: Vec<i32> = [(CTRL, KEY_LEFTCTRL), (SHIFT, KEY_LEFTSHIFT), (OPT, KEY_LEFTALT), (SUPER, KEY_LEFTMETA)]
        .iter()
        .filter(|(f, _)| flags & f != 0)
        .map(|(_, c)| *c)
        .collect();
    if let (Via::Portal, Key::Sym(sym)) = (via(), k) {
        let c = sym_char(sym).ok_or("unknown key")?;
        let s = combo_stroke(&keymap::current()?, c)?;
        k = Key::Code(s.code);
        mods.extend(s.mods.into_iter().filter(|m| !mods.contains(m)).collect::<Vec<_>>());
    }
    if let (true, Key::Sym(sym)) = (wlr(), k) {
        crate::vinput::preload(&[sym])?;
    }
    if via() == Via::X11 {
        crate::x11::wait_modifiers_up()?;
    }
    watch::set_borrowing(true);
    // Release every modifier that went down, even when a press fails midway:
    // a Shift left held turns all later typing into SHIFTED TEXT>
    let mut held = vec![];
    let r = (|| {
        for m in &mods {
            key(Key::Code(*m), true)?;
            held.push(*m);
        }
        tap(k)
    })();
    for m in held.iter().rev() {
        let _ = key(Key::Code(*m), false);
    }
    watch::set_borrowing(false);
    r
}

/// Type text into `pid`'s focused field: inserted through accessibility when
/// the field allows it, else as key events. Newlines become Return. An error
/// says why nothing (or not all) was typed.
pub fn type_text(pid: i32, text: &str) -> Result<(), String> {
    if crate::ax::insert_into_focused(pid, text) {
        return Ok(());
    }
    ensure_front(pid)?;
    if via() == Via::Portal {
        return type_keycodes(text);
    }
    let syms: Vec<i32> = text.chars().filter(|c| !c.is_control()).map(keysym).collect();
    if wlr() {
        crate::vinput::preload(&syms)?;
    } else if via() == Via::X11 {
        crate::x11::preload(&syms)?;
        crate::x11::wait_modifiers_up()?;
    }
    as_own(|| {
        for c in text.chars() {
            match c {
                '\n' => tap(Key::Code(KEY_ENTER))?,
                '\t' => tap(Key::Code(KEY_TAB))?,
                c if c.is_control() => {}
                c => tap(Key::Sym(keysym(c)))?,
            }
        }
        Ok(())
    })
}

/// Keys and modifiers for typing `text` on `layout`, or the characters it has
/// no key for.
fn strokes(layout: &keymap::Layout, text: &str) -> Result<Vec<keymap::Stroke>, String> {
    let mut out = vec![];
    let mut missing = String::new();
    for c in text.chars() {
        let s = match c {
            '\n' => keymap::Stroke { code: KEY_ENTER, mods: vec![] },
            '\t' => keymap::Stroke { code: KEY_TAB, mods: vec![] },
            c if c.is_control() => continue,
            c => match layout.get(&c) {
                Some(s) => s.clone(),
                None => {
                    if !missing.contains(c) {
                        missing.push(c);
                    }
                    continue;
                }
            },
        };
        out.push(s);
    }
    if missing.is_empty() {
        Ok(out)
    } else {
        let list: Vec<String> = missing.chars().map(|c| format!("{c:?}")).collect();
        Err(format!("nothing typed: the keyboard layout has no key for {}; type the text without them", list.join(" ")))
    }
}

/// The portal: keycodes, with Cube holding the modifiers itself (lab note 26).
/// Keysyms leave Shift to the compositor, and KWin's sticks.
fn type_keycodes(text: &str) -> Result<(), String> {
    let plan = strokes(&keymap::current()?, text)?;
    as_own(|| {
        let mut held: Vec<i32> = vec![];
        let r = (|| {
            for s in &plan {
                for m in held.clone() {
                    if !s.mods.contains(&m) {
                        key(Key::Code(m), false)?;
                        held.retain(|h| *h != m);
                    }
                }
                for m in &s.mods {
                    if !held.contains(m) {
                        key(Key::Code(*m), true)?;
                        held.push(*m);
                    }
                }
                tap(Key::Code(s.code))?;
            }
            Ok(())
        })();
        for m in held.iter().rev() {
            let _ = key(Key::Code(*m), false);
        }
        r
    })
}

// ---- mouse ------------------------------------------------------------------

/// macOS targets pid-routed clicks at a window; nothing to do here.
pub fn set_target_window(_id: u32) {}

/// The pointer position (on generic Wayland, from the screen-sharing stream;
/// NaN while unknown).
pub fn cursor_location() -> (f64, f64) {
    desk::cursor().unwrap_or((f64::NAN, f64::NAN))
}

/// Run `f` as Cube's own input (`watch::set_borrowing`).
fn as_own(f: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
    watch::set_borrowing(true);
    let r = f();
    watch::set_borrowing(false);
    r
}

/// `as_own`, reporting a failure as `what`.
fn borrowed(what: &str, f: impl FnOnce() -> Result<(), String>) {
    if let Err(e) = as_own(f) {
        eprintln!("{what}: {e}");
    }
}

/// Click (count 1 or 2) at a global point. With `Route::Global` the real
/// pointer is borrowed and put back afterwards.
pub fn click(route: Route, x: f64, y: f64, button_: Button, count: i64) {
    if route != Route::Global {
        return;
    }
    let restore = desk::cursor();
    let code = if button_ == Button::Left { BTN_LEFT } else { BTN_RIGHT };
    borrowed("click", || {
        motion(x, y)?;
        sleep(Duration::from_millis(30));
        for _ in 0..count.max(1) {
            button(code, true)?;
            sleep(Duration::from_millis(40));
            button(code, false)?;
            sleep(Duration::from_millis(60));
        }
        sleep(Duration::from_millis(30));
        put_back(restore)
    });
}

/// Press at (x1, y1), drag to (x2, y2) in small steps, release; the pointer is put back.
pub fn drag(x1: f64, y1: f64, x2: f64, y2: f64) {
    let restore = desk::cursor();
    borrowed("drag", || {
        motion(x1, y1)?;
        sleep(Duration::from_millis(40));
        button(BTN_LEFT, true)?;
        sleep(Duration::from_millis(80));
        let steps = 16;
        let mut at = (x1, y1);
        for i in 1..=steps {
            let t = i as f64 / steps as f64;
            let next = (x1 + (x2 - x1) * t, y1 + (y2 - y1) * t);
            step(at, next)?;
            at = next;
            sleep(Duration::from_millis(16));
        }
        sleep(Duration::from_millis(60));
        button(BTN_LEFT, false)?;
        sleep(Duration::from_millis(40));
        put_back(restore)
    });
}

/// Move the real pointer to a global point (hover). Returns where it was, for `warp`.
pub fn hover(x: f64, y: f64) -> (f64, f64) {
    let was = cursor_location();
    borrowed("hover", || motion(x, y));
    was
}

/// Put the pointer at a global point (on Wayland this is a motion event too).
pub fn warp(x: f64, y: f64) {
    if x.is_nan() || y.is_nan() {
        return; // where the pointer was isn't known (see `cursor_location`)
    }
    borrowed("warp", || motion(x, y));
}

/// Scroll at a point; positive `dy` scrolls content down (like the wheel toward you).
pub fn scroll(route: Route, x: f64, y: f64, dy: i32) {
    if route != Route::Global {
        return;
    }
    let restore = desk::cursor();
    borrowed("scroll", || {
        motion(x, y)?;
        sleep(Duration::from_millis(30));
        guard(true)?;
        if via() == Via::X11 {
            crate::x11::wheel(wheel_clicks(dy))?;
            return put_back(restore);
        }
        if desk::route() == DeskRoute::Kwin && !wlr() {
            // KDE's portal (lab 25, Firefox): a unit scrolls about 13.8 px and a
            // positive value scrolls up. One event moves at most ~680 px, so a
            // long scroll goes in pieces of at most 400 px.
            let n = dy.unsigned_abs().div_ceil(400).max(1) as i32;
            for _ in 0..n {
                call("NotifyPointerAxis", |s, _| Ok((s, no_opts(), 0.0f64, -(dy as f64) / n as f64 / 13.8)))?;
                sleep(Duration::from_millis(16));
            }
            return put_back(restore);
        }
        // Everywhere else: wheel clicks of about 110 px. Pixels arrive as a
        // touchpad swipe, which toolkits scale and glide on (GNOME, lab 27:
        // GTK 2.5×, Firefox 4× and on; wlroots, lab 29: GTK 5×, Firefox 6.3×).
        // A click moves 108–114 px in GTK and Firefox on GNOME and X11.
        let n = wheel_clicks(dy);
        for _ in 0..n.unsigned_abs() {
            if wlr() {
                crate::vinput::wheel_click(n > 0)?;
            } else {
                call("NotifyPointerAxisDiscrete", |s, _| Ok((s, no_opts(), 0u32, n.signum())))?;
            }
            sleep(Duration::from_millis(16));
        }
        put_back(restore)
    });
}

// ---- user activity ----------------------------------------------------------

/// Seconds since the *user* last touched the mouse or keyboard.
pub fn user_idle_secs() -> f64 {
    if !watch::watching() {
        watch::start();
    }
    watch::idle_secs()
}

/// Wait until the user has been idle for `quiet` seconds, at most `max` seconds.
pub fn wait_for_user_idle(quiet: f64, max: f64) -> bool {
    let start = std::time::Instant::now();
    loop {
        if user_idle_secs() >= quiet {
            return true;
        }
        if start.elapsed().as_secs_f64() > max {
            return false;
        }
        sleep(Duration::from_millis(100));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wheel_clicks_round_to_110_px() {
        assert_eq!([100, -100, 50, 1, 0, 400, -1500, 50_000].map(wheel_clicks), [1, -1, 1, 1, 0, 4, -14, 100]);
    }

    #[test]
    fn landing_follows_the_reading_that_fits() {
        // GNOME at 1.25 (lab 27): 768,480 sent lands at 614.4,384.
        assert_eq!(landing_fit((768.0, 480.0), (614.4, 384.0), Some((0.8, 0.8))), Some((0.8, 0.8)));
        // KWin, or GNOME at 1: where it was sent.
        assert_eq!(landing_fit((768.0, 480.0), (768.0, 480.0), Some((0.8, 0.8))), Some((1.0, 1.0)));
        assert_eq!(landing_fit((768.0, 480.0), (768.0, 480.0), None), Some((1.0, 1.0)));
        assert_eq!(landing_fit((768.0, 480.0), (767.0, 481.0), Some((1.0, 1.0))), Some((1.0, 1.0)));
        // Near the corner both fit: nothing learned yet.
        assert_eq!(landing_fit((5.0, 5.0), (4.0, 4.0), Some((0.8, 0.8))), None);
        // Neither fits (the person moved the mouse): nothing learned.
        assert_eq!(landing_fit((768.0, 480.0), (100.0, 900.0), Some((0.5, 0.5))), None);
    }

    #[test]
    fn combos() {
        assert_eq!(parse_combo("ctrl+shift+n").unwrap(), (CTRL | SHIFT, Key::Sym('n' as i32)));
        assert_eq!(parse_combo("cmd+s").unwrap(), parse_combo("ctrl+s").unwrap(), "cmd means Ctrl on Linux");
        assert_eq!(parse_combo("Return").unwrap(), (0, Key::Code(KEY_ENTER)));
        assert_eq!(parse_combo("pagedown").unwrap(), (0, Key::Code(109)));
        assert_eq!(parse_combo("alt+f4").unwrap(), (OPT, Key::Code(62)));
        assert_eq!(parse_combo("meta+comma").unwrap(), (SUPER, Key::Sym(',' as i32)));
        assert!(parse_combo("ctrl").is_err());
        assert!(parse_combo("ctrl+nope").is_err());
    }

    #[test]
    fn combo_keys_follow_the_layout_else_the_us_place() {
        let us = keymap::from_text(&keymap::tests::named("us")).unwrap();
        let ru = keymap::from_text(&keymap::tests::named("ru")).unwrap();
        let de = keymap::from_text(&keymap::tests::named("de")).unwrap();
        // Ctrl+C: the C key, on US and (by place) on a Russian layout.
        assert_eq!(combo_stroke(&us, 'c').unwrap(), keymap::Stroke { code: 46, mods: vec![] });
        assert_eq!(combo_stroke(&ru, 'c').unwrap(), keymap::Stroke { code: 46, mods: vec![] });
        // German: Z sits where US has Y; '/' is Shift+7.
        assert_eq!(combo_stroke(&de, 'z').unwrap().code, 21);
        assert_eq!(combo_stroke(&de, '/').unwrap(), keymap::Stroke { code: 8, mods: vec![42] });
        assert_eq!(sym_char(keysym('ж')), Some('ж'));
        assert_eq!(sym_char(keysym('c')), Some('c'));
        assert!(combo_stroke(&us, 'ж').is_err());
    }

    #[test]
    fn strokes_hold_shift_and_name_missing_characters() {
        let k = |code, mods: &[i32]| keymap::Stroke { code, mods: mods.to_vec() };
        let layout: keymap::Layout = [('h', k(35, &[])), ('H', k(35, &[42])), ('!', k(2, &[42]))].into();
        assert_eq!(strokes(&layout, "Hh!\n").unwrap(), vec![k(35, &[42]), k(35, &[]), k(2, &[42]), k(KEY_ENTER, &[])]);
        let e = strokes(&layout, "h—h—é").unwrap_err();
        assert!(e.contains("'—' 'é'") && e.starts_with("nothing typed"), "{e}");
    }

    /// The live compositor's keymap (needs WAYLAND_DISPLAY).
    #[test]
    #[ignore]
    fn live_keymap() {
        let l = keymap::current().unwrap();
        let mut keys: Vec<_> = l.iter().filter(|(c, _)| c.is_ascii()).map(|(c, s)| format!("{c}{}{:?}", s.code, s.mods)).collect();
        keys.sort();
        eprintln!("{} characters: {}", l.len(), keys.join(" "));
        assert_eq!(l[&'A'].mods.len(), 1);
    }

    #[test]
    fn keysyms() {
        assert_eq!(keysym('a'), 0x61);
        assert_eq!(keysym('é'), 0xe9, "Latin-1 maps directly");
        assert_eq!(keysym('✓'), 0x0100_2713, "others through the Unicode range");
    }
}
