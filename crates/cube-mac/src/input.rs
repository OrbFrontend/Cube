//! Tier 2 ghost input: keyboard events posted to one process with
//! `CGEventPostToPid`. The user's focus and cursor are untouched; some apps
//! ignore events while they are not frontmost (to be mapped in M2).

use std::ffi::c_void;
pub use cube_frame::input::{Button, Route, TAP};
use objc2_core_foundation::CGPoint;
use std::thread::sleep;
use std::time::Duration;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGEventSourceCreate(state: i32) -> *mut c_void;
    fn CGEventCreateKeyboardEvent(src: *mut c_void, key: u16, down: bool) -> *mut c_void;
    fn CGEventKeyboardSetUnicodeString(ev: *mut c_void, len: usize, s: *const u16);
    fn CGEventSetFlags(ev: *mut c_void, flags: u64);
    fn CGEventPostToPid(pid: i32, ev: *mut c_void);
}
unsafe extern "C" {
    fn CFRelease(cf: *const c_void);
}

/// An event source with private state (kCGEventSourceStatePrivate): no
/// modifier state shared with the user.
struct Source(*mut c_void);

impl Source {
    fn new() -> Result<Self, String> {
        let src = unsafe { CGEventSourceCreate(-1) };
        if src.is_null() {
            return Err("macOS couldn't create an input event source".into());
        }
        Ok(Self(src))
    }
}

impl Drop for Source {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0) };
    }
}

const CMD: u64 = 0x0010_0000;
const SHIFT: u64 = 0x0002_0000;
const OPT: u64 = 0x0008_0000;
const CTRL: u64 = 0x0004_0000;

/// ANSI keycodes for a US layout.
fn keycode(name: &str) -> Option<u16> {
    Some(match name {
        "a" => 0, "s" => 1, "d" => 2, "f" => 3, "h" => 4, "g" => 5, "z" => 6, "x" => 7, "c" => 8, "v" => 9,
        "b" => 11, "q" => 12, "w" => 13, "e" => 14, "r" => 15, "y" => 16, "t" => 17, "1" => 18, "2" => 19,
        "3" => 20, "4" => 21, "6" => 22, "5" => 23, "=" => 24, "9" => 25, "7" => 26, "-" => 27, "8" => 28,
        "0" => 29, "]" => 30, "o" => 31, "u" => 32, "[" => 33, "i" => 34, "p" => 35, "return" | "enter" => 36,
        "l" => 37, "j" => 38, "'" => 39, "k" => 40, ";" => 41, "\\" => 42, "," => 43, "/" => 44, "n" => 45,
        "m" => 46, "." => 47, "tab" => 48, "space" => 49, "`" => 50, "delete" | "backspace" => 51,
        "escape" | "esc" => 53, "left" => 123, "right" => 124, "down" => 125, "up" => 126,
        "home" => 115, "end" => 119, "pageup" | "page_up" => 116, "pagedown" | "page_down" => 121,
        "forwarddelete" | "fwddelete" | "del" => 117,
        "f1" => 122, "f2" => 120, "f3" => 99, "f4" => 118, "f5" => 96, "f6" => 97, "f7" => 98, "f8" => 100,
        "f9" => 101, "f10" => 109, "f11" => 103, "f12" => 111,
        _ => return None,
    })
}

/// Parse "cmd+shift+n" into (flags, keycode).
fn parse_combo(combo: &str) -> Result<(u64, u16), String> {
    let mut flags = 0;
    let mut key = None;
    for part in combo.to_lowercase().split('+').map(str::trim) {
        match part {
            "cmd" | "command" | "meta" => flags |= CMD,
            "shift" => flags |= SHIFT,
            "opt" | "option" | "alt" => flags |= OPT,
            "ctrl" | "control" => flags |= CTRL,
            k => key = Some(keycode(k).ok_or_else(|| format!("unknown key {k:?}"))?),
        }
    }
    Ok((flags, key.ok_or("combo has no key")?))
}

// Own both events before posting a press, so a failed allocation can't leave it held.
struct Event(*mut c_void);

impl Drop for Event {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0) };
    }
}

/// How long a typed key stays down.
const TYPE_DOWN: Duration = Duration::from_millis(8);

/// A key down, `down` later its release. The release goes even when the
/// wait ends early: you pressed a key, or cancelled Cube.
fn post_key(pid: i32, src: &Source, code: u16, flags: u64, text: Option<&[u16]>, down: Duration) -> Result<(), String> {
    let make = |down| -> Result<Event, String> {
        unsafe {
            let ev = CGEventCreateKeyboardEvent(src.0, code, down);
            if ev.is_null() {
                return Err("macOS couldn't create a keyboard event".into());
            }
            CGEventSetFlags(ev, flags);
            if let Some(t) = text {
                CGEventKeyboardSetUnicodeString(ev, t.len(), t.as_ptr());
            }
            Ok(Event(ev))
        }
    };
    let (press, release) = (make(true)?, make(false)?);
    post(Route::Pid(pid), press);
    let since = crate::watch::now();
    cube_frame::input::keep_down(down, || crate::watch::user_key_since(since) || crate::watch::cancelled());
    post(Route::Pid(pid), release);
    sleep(Duration::from_millis(8));
    Ok(())
}

/// Press the combo, keep it down `hold` (at least `TAP`, so a game that
/// checks keys once a frame sees it), then let go.
pub fn key_combo(pid: i32, combo: &str, hold: Duration) -> Result<(), String> {
    let (flags, code) = parse_combo(combo)?;
    post_key(pid, &Source::new()?, code, flags, None, hold.max(TAP))
}

/// UTF-16 units per keyboard event: several characters ride on one event
/// pair (as opensky does), so long text types in a fraction of the time.
const TYPE_CHUNK: usize = 12;

/// The most UTF-16 units macOS takes in one event.
const EVENT_UNITS: usize = 20;

/// Up to this many characters, or any text without letters (numbers,
/// formulas), go one character per event. Apps without a text view
/// (Calculator) read only an event's first character, so "38*12-17" arrived
/// as "3" (opensky 27ba3b3). One event each costs ~16 ms, so long prose
/// still goes in groups.
const ONE_EACH: usize = 60;

/// The events for one line of `text`: whole characters (emoji, accents,
/// joined letters), alone or grouped up to `TYPE_CHUNK` UTF-16 units. A
/// character longer than that (a long emoji sequence) is cut at code points.
/// A space stays with what is before it: macOS turns two quick ones into a
/// full stop, and can take a single one for the second (opensky e2b1596).
fn type_chunks(line: &str, alone: bool) -> Vec<Vec<u16>> {
    use unicode_segmentation::UnicodeSegmentation;
    let mut out: Vec<Vec<u16>> = vec![];
    let mut cur: Vec<u16> = vec![];
    for g in line.graphemes(true) {
        let units: Vec<u16> = g.encode_utf16().collect();
        if units.len() > TYPE_CHUNK {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            let mut part: Vec<u16> = vec![];
            for ch in g.chars() {
                let mut buf = [0u16; 2];
                let u = ch.encode_utf16(&mut buf);
                if part.len() + u.len() > TYPE_CHUNK {
                    out.push(std::mem::take(&mut part));
                }
                part.extend_from_slice(u);
            }
            out.push(part);
            continue;
        }
        let full = if g == " " { cur.len() == EVENT_UNITS } else { alone || cur.len() + units.len() > TYPE_CHUNK };
        if !cur.is_empty() && full {
            out.push(std::mem::take(&mut cur));
        }
        cur.extend(units);
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Type text as Unicode keyboard events (layout independent). Newlines become Return.
pub fn type_text(pid: i32, text: &str) -> Result<(), String> {
    use unicode_segmentation::UnicodeSegmentation;
    let src = Source::new()?;
    let alone = !text.chars().any(char::is_alphabetic) || text.graphemes(true).filter(|g| !matches!(*g, "\n" | "\r\n")).nth(ONE_EACH).is_none();
    for (i, line) in text.split('\n').enumerate() {
        if i > 0 {
            post_key(pid, &src, 36, 0, None, TYPE_DOWN)?;
        }
        for chunk in type_chunks(line.strip_suffix('\r').unwrap_or(line), alone) {
            post_key(pid, &src, 0, 0, Some(&chunk), TYPE_DOWN)?;
        }
    }
    Ok(())
}

// ---- mouse ------------------------------------------------------------------

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGEventCreateMouseEvent(src: *mut c_void, ty: u32, at: CGPoint, button: u32) -> *mut c_void;
    fn CGEventCreateScrollWheelEvent2(src: *mut c_void, units: u32, count: u32, w1: i32, w2: i32, w3: i32) -> *mut c_void;
    fn CGEventSetLocation(ev: *mut c_void, at: CGPoint);
    fn CGEventSetIntegerValueField(ev: *mut c_void, field: u32, v: i64);
    fn CGEventPost(tap: u32, ev: *mut c_void);
    fn CGEventCreate(src: *mut c_void) -> *mut c_void;
    fn CGEventGetLocation(ev: *mut c_void) -> CGPoint;
    fn CGWarpMouseCursorPosition(at: CGPoint) -> i32;
    fn CGAssociateMouseAndMouseCursorPosition(connected: bool) -> i32;
}

const MOUSE_EVENT_CLICK_STATE: u32 = 1;

fn post(route: Route, ev: Event) {
    unsafe {
        match route {
            Route::Pid(pid) => CGEventPostToPid(pid, ev.0),
            Route::Global => CGEventPost(0 /* kCGHIDEventTap */, ev.0),
        }
    }
}

/// Window the next pid-routed mouse events claim to be over. Background
/// WebKit/AppKit windows ignore pid-posted clicks unless the event names
/// their window (kCGMouseEventWindowUnderMousePointer[ThatCanHandleThisEvent]).
static TARGET_WINDOW: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

pub fn set_target_window(id: u32) {
    TARGET_WINDOW.store(id, std::sync::atomic::Ordering::Relaxed);
}

const WINDOW_UNDER_POINTER: u32 = 91;
const WINDOW_UNDER_POINTER_THAT_CAN_HANDLE: u32 = 92;

fn mouse(route: Route, src: &Source, ty: u32, x: f64, y: f64, button: Button, clicks: i64) -> Result<Event, String> {
    let ev = unsafe { CGEventCreateMouseEvent(src.0, ty, CGPoint { x, y }, if button == Button::Left { 0 } else { 1 }) };
    if ev.is_null() {
        return Err("macOS couldn't create a mouse event".into());
    }
    if clicks > 0 {
        unsafe { CGEventSetIntegerValueField(ev, MOUSE_EVENT_CLICK_STATE, clicks) };
    }
    let win = TARGET_WINDOW.load(std::sync::atomic::Ordering::Relaxed);
    if win != 0 && matches!(route, Route::Pid(_)) {
        unsafe {
            CGEventSetIntegerValueField(ev, WINDOW_UNDER_POINTER, win as i64);
            CGEventSetIntegerValueField(ev, WINDOW_UNDER_POINTER_THAT_CAN_HANDLE, win as i64);
        }
    }
    Ok(Event(ev))
}

pub fn cursor_location() -> (f64, f64) {
    unsafe {
        let ev = CGEventCreate(std::ptr::null_mut());
        if ev.is_null() {
            return (f64::NAN, f64::NAN);
        }
        let p = CGEventGetLocation(ev);
        CFRelease(ev);
        (p.x, p.y)
    }
}

/// Click once or twice. `Route::Global` leaves the cursor at the point.
pub fn click(route: Route, x: f64, y: f64, button: Button, count: i64) -> Result<(), String> {
    let src = &Source::new()?;
    let (down, up) = if button == Button::Left { (1, 2) } else { (3, 4) };
    post(route, mouse(route, src, 5 /* moved */, x, y, button, 0)?);
    sleep(Duration::from_millis(30));
    for n in 1..=count {
        let press = mouse(route, src, down, x, y, button, n)?;
        let release = mouse(route, src, up, x, y, button, n)?;
        post(route, press);
        sleep(Duration::from_millis(40));
        post(route, release);
        if n < count || route != Route::Global {
            sleep(Duration::from_millis(60));
        }
    }
    if route == Route::Global {
        mark_our_input();
    }
    Ok(())
}

/// Drag in small steps, leaving the cursor at (x2, y2).
/// Global only: pid-posted mouse events are ignored on macOS 27.
pub fn drag(x1: f64, y1: f64, x2: f64, y2: f64) -> Result<(), String> {
    let src = &Source::new()?;
    let r = Route::Global;
    post(r, mouse(r, src, 5, x1, y1, Button::Left, 0)?);
    sleep(Duration::from_millis(40));
    let press = mouse(r, src, 1, x1, y1, Button::Left, 1)?;
    let release = mouse(r, src, 2, x2, y2, Button::Left, 1)?;
    post(r, press);
    sleep(Duration::from_millis(80));
    let steps = 16;
    for i in 1..=steps {
        let t = i as f64 / steps as f64;
        let (x, y) = (x1 + (x2 - x1) * t, y1 + (y2 - y1) * t);
        match mouse(r, src, 6 /* left dragged */, x, y, Button::Left, 0) {
            Ok(ev) => post(r, ev),
            Err(e) => {
                unsafe { CGEventSetLocation(release.0, CGPoint { x, y }) };
                post(r, release);
                return Err(e);
            }
        }
        sleep(Duration::from_millis(16));
    }
    sleep(Duration::from_millis(60));
    post(r, release);
    mark_our_input();
    Ok(())
}

/// Move the real cursor to a global point (hover). Returns where it was, for `warp`.
pub fn hover(x: f64, y: f64) -> Result<(f64, f64), String> {
    let was = cursor_location();
    if was.0.is_nan() {
        return Err("macOS couldn't read the pointer position".into());
    }
    post(Route::Global, mouse(Route::Global, &Source::new()?, 5, x, y, Button::Left, 0)?);
    mark_our_input();
    Ok(was)
}

/// Put the cursor at a global point without generating input events.
pub fn warp(x: f64, y: f64) {
    if x.is_nan() || y.is_nan() {
        return;
    }
    unsafe {
        CGWarpMouseCursorPosition(CGPoint { x, y });
        CGAssociateMouseAndMouseCursorPosition(true);
    }
    mark_our_input();
}

/// Scroll at a point. Positive `dy` scrolls content down (wheel toward you).
/// `Route::Global` leaves the cursor there.
pub fn scroll(route: Route, x: f64, y: f64, dy: i32) -> Result<(), String> {
    if dy == 0 {
        return Ok(());
    }
    let src = &Source::new()?;
    post(route, mouse(route, src, 5, x, y, Button::Left, 0)?);
    for step in cube_frame::input::scroll_steps(-i64::from(dy), 1) {
        let ev = unsafe { CGEventCreateScrollWheelEvent2(src.0, 0 /* pixel */, 1, step, 0, 0) };
        if ev.is_null() {
            return Err("macOS couldn't create a scroll event".into());
        }
        unsafe { CGEventSetLocation(ev, CGPoint { x, y }) };
        post(route, Event(ev));
        sleep(Duration::from_millis(16));
    }
    if route == Route::Global {
        mark_our_input();
    }
    Ok(())
}

// ---- user activity ----------------------------------------------------------

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGEventSourceButtonState(state: i32, button: u32) -> bool;
    fn CGEventSourceSecondsSinceLastEventType(state: i32, ty: u32) -> f64;
}

static LAST_POST: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);

/// Call after posting global events, so our own input isn't mistaken for the user's.
fn mark_our_input() {
    *LAST_POST.lock().unwrap() = Some(std::time::Instant::now());
}

/// Before the first user event, the tap only knows a lower bound.
fn tap_idle_secs(now: u64, start: u64, last: u64, hid: impl FnOnce() -> f64) -> f64 {
    let since = |ms| now.saturating_sub(ms) as f64 / 1000.0;
    if last == 0 { since(start).max(hid()) } else { since(last) }
}

/// Seconds since the *user* last touched the mouse or keyboard.
pub fn user_idle_secs() -> f64 {
    let hid = || unsafe { CGEventSourceSecondsSinceLastEventType(1 /* HIDSystemState */, u32::MAX /* any input */) };
    if let Some((start, last)) = crate::watch::tap_times() {
        return tap_idle_secs(crate::watch::now(), start, last, hid);
    }
    let hid = hid();
    match *LAST_POST.lock().unwrap() {
        // The latest HID event is newer than our last post (with slack): it's the user's.
        Some(t) if hid + 0.05 < t.elapsed().as_secs_f64() => hid,
        Some(t) => t.elapsed().as_secs_f64().max(hid),
        None => hid,
    }
}

/// Wait until the user has been idle for `quiet` seconds, at most `max` seconds.
pub fn wait_for_user_idle(quiet: f64, max: f64) -> bool {
    cube_frame::wait_until(Duration::from_secs_f64(max), Duration::from_millis(100), || {
        user_idle_secs() >= quiet && !(0..=2).any(|b| unsafe { CGEventSourceButtonState(0 /* combined session */, b) })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tap_idle_ignores_our_posts() {
        assert_eq!(tap_idle_secs(3000, 1000, 0, || 0.01), 2.0);
        assert_eq!(tap_idle_secs(3000, 1000, 0, || 8.0), 8.0);
        assert_eq!(tap_idle_secs(3000, 1000, 1500, || unreachable!()), 1.5);
        assert_eq!(tap_idle_secs(3000, 1000, 2900, || unreachable!()), 0.1);
    }

    #[test]
    fn combos() {
        assert_eq!(parse_combo("cmd+shift+n").unwrap(), (CMD | SHIFT, 45));
        assert_eq!(parse_combo("Return").unwrap(), (0, 36));
        assert_eq!(parse_combo("pagedown").unwrap(), (0, 121));
        assert_eq!(parse_combo("ctrl+f5").unwrap(), (CTRL, 96));
        assert!(parse_combo("cmd").is_err());
        assert!(parse_combo("cmd+nope").is_err());
    }

    #[test]
    fn a_space_never_arrives_on_its_own() {
        let text = |c: Vec<Vec<u16>>| c.iter().map(|c| String::from_utf16(c).unwrap()).collect::<Vec<_>>();
        for (line, alone) in [("Hello from Cube, a b c", true), ("a  b", true), ("twelve chars and then ", false), ("123456789012 ", false)] {
            let chunks = text(type_chunks(line, alone));
            assert_eq!(chunks.concat(), line);
            assert!(chunks.iter().all(|c| !c.trim().is_empty()), "{chunks:?}");
        }
        // Calculator reads the first character, and doesn't need the spaces.
        let first: String = text(type_chunks("12 + 3", true)).iter().map(|c| c.chars().next().unwrap()).collect();
        assert_eq!(first, "12+3");
        let gap = " ".repeat(50);
        assert_eq!(text(type_chunks(&gap, true)).iter().map(String::len).collect::<Vec<_>>(), [20, 20, 10]);
    }

    #[test]
    fn chunks_keep_whole_characters() {
        let text = |c: &[Vec<u16>]| c.iter().map(|c| String::from_utf16(c).unwrap()).collect::<Vec<_>>();
        // Long prose goes in groups that never cut a character.
        let long = format!("{} abcdefghijkl😀xyz e\u{301}👍🏽", "word ".repeat(12));
        let c = type_chunks(&long, false);
        assert!(c.iter().all(|c| c.len() <= EVENT_UNITS) && c.len() < long.chars().count() / 4);
        assert_eq!(text(&c).concat(), long);
        assert!(text(&c).iter().any(|t| t.starts_with("😀")), "the emoji would straddle a group, so it starts the next");
        assert!(text(&c).iter().all(|t| !t.starts_with('\u{301}') && !t.starts_with('\u{1f3fd}')), "accents and skin tones stay with their letter");
        // Short text and numbers: one character per event (Calculator).
        assert_eq!(text(&type_chunks("38*12-17", true)), ["3", "8", "*", "1", "2", "-", "1", "7"]);
        let digits = "1234567890".repeat(10);
        assert_eq!(type_chunks(&digits, true).len(), 100);
        assert_eq!(text(&type_chunks("ok 👍🏽", true)), ["o", "k ", "👍🏽"]);
        // A family emoji longer than a group is cut at code points.
        let family = "👨‍👩‍👧‍👦👨‍👩‍👧‍👦";
        assert_eq!(text(&type_chunks(family, true)).concat(), family);
        assert!(type_chunks("", true).is_empty());
    }
}
