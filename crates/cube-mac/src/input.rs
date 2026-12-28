//! Tier 2 ghost input: keyboard events posted to one process with
//! `CGEventPostToPid`. The user's focus and cursor are untouched; some apps
//! ignore events while they are not frontmost (to be mapped in M2).

pub use cube_frame::input::{Button, Route, TAP};
use objc2_core_foundation::{CFRetained, CGPoint};
use objc2_core_graphics::{
    CGEvent, CGEventField, CGEventFlags, CGEventSource, CGEventSourceStateID, CGEventTapLocation, CGEventType, CGMouseButton, CGScrollEventUnit, CGWarpMouseCursorPosition,
};
use std::thread::sleep;
use std::time::Duration;

type Event = CFRetained<CGEvent>;

/// An event source with private state: no modifier state shared with the user.
fn source() -> Result<CFRetained<CGEventSource>, String> {
    CGEventSource::new(CGEventSourceStateID::Private).ok_or("macOS couldn't create an input event source".into())
}

/// ANSI keycodes for a US layout. `keys::find` has the one for the layout chosen now.
fn keycode(name: &str) -> Option<u16> {
    // Contiguous runs in ANSI keycode order. Code 10 is the ISO section key.
    if let [ch] = name.as_bytes() {
        let runs = [(0, "asdfhgzxcv"), (11, "bqweryt123465=97-80]ou[ip"), (37, "lj'k;\\,/nm."), (50, "`")];
        return runs.iter().find_map(|(first, keys)| keys.bytes().position(|c| c == *ch).map(|i| first + i as u16));
    }
    Some(match name {
        "return" | "enter" => 36, "tab" => 48, "space" => 49, "delete" | "backspace" => 51,
        "escape" | "esc" => 53, "left" => 123, "right" => 124, "down" => 125, "up" => 126,
        "home" => 115, "end" => 119, "pageup" | "page_up" => 116, "pagedown" | "page_down" => 121,
        "forwarddelete" | "fwddelete" | "del" => 117,
        _ => return cube_frame::input::function_key(name, [122, 120, 99, 118, 96, 97, 98, 100, 101, 109, 103, 111]),
    })
}

/// Parse "cmd+shift+n" into (flags, keycode).
fn parse_combo(combo: &str) -> Result<(CGEventFlags, u16), String> {
    let mut flags = CGEventFlags::empty();
    let mut key = None;
    for part in combo.to_lowercase().split('+').map(str::trim) {
        match part {
            "cmd" | "command" | "meta" => flags |= CGEventFlags::MaskCommand,
            "shift" => flags |= CGEventFlags::MaskShift,
            "opt" | "option" | "alt" => flags |= CGEventFlags::MaskAlternate,
            "ctrl" | "control" => flags |= CGEventFlags::MaskControl,
            k => key = Some((k.to_string(), keycode(k).ok_or_else(|| format!("unknown key {k:?}"))?)),
        }
    }
    let (name, code) = key.ok_or("combo has no key")?;
    // A character is where this keyboard has it; other keys are the same on all.
    let mut chars = name.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        let (place, shift) = crate::keys::find(c, code, flags.contains(CGEventFlags::MaskCommand))?;
        flags.set(CGEventFlags::MaskShift, shift || flags.contains(CGEventFlags::MaskShift));
        return Ok((flags, place));
    }
    Ok((flags, code))
}

/// How long a typed key stays down.
const TYPE_DOWN: Duration = Duration::from_millis(8);

/// A key down, `down` later its release. The release goes even when the
/// wait ends early: you pressed a key, or cancelled Cube.
fn post_key(pid: i32, src: &CGEventSource, code: u16, flags: CGEventFlags, text: Option<&[u16]>, down: Duration) -> Result<(), String> {
    let make = |down| -> Result<Event, String> {
        let ev = CGEvent::new_keyboard_event(Some(src), code, down).ok_or("macOS couldn't create a keyboard event")?;
        CGEvent::set_flags(Some(&ev), flags);
        if let Some(t) = text {
            unsafe { CGEvent::keyboard_set_unicode_string(Some(&ev), t.len() as _, t.as_ptr()) };
        }
        Ok(ev)
    };
    // Own both events before posting a press, so a failed allocation can't leave it held.
    let (press, release) = (make(true)?, make(false)?);
    post(Route::Pid(pid), press);
    let since = crate::watch::now();
    cube_frame::input::keep_down(down, || crate::watch::user_key_since(since) || crate::watch::cancelled_since(since));
    post(Route::Pid(pid), release);
    sleep(Duration::from_millis(8));
    Ok(())
}

/// Press the combo, keep it down `hold` (at least `TAP`, so a game that
/// checks keys once a frame sees it), then let go.
pub fn key_combo(pid: i32, combo: &str, hold: Duration) -> Result<(), String> {
    let (flags, code) = parse_combo(combo)?;
    post_key(pid, &*source()?, code, flags, None, hold.max(TAP))
}

/// UTF-16 units per keyboard event: several characters ride on one event
/// pair (as opensky does), so long text types in a fraction of the time.
const TYPE_CHUNK: usize = 12;

/// The most UTF-16 units macOS takes in one event.
const EVENT_UNITS: usize = 20;

const SPACE: u16 = b' ' as u16;

/// The rest between two events that both start with a space, as only a gap
/// longer than one event has. macOS takes them for a double space and asks the
/// app about its text; in Mail and Safari, keys sent meanwhile arrive before
/// the second one (opensky f81ad90).
const GAP_REST: Duration = Duration::from_millis(100);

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
/// What follows two spaces starts a new event: Mail keeps only one of two
/// spaces in the middle of one (opensky 417fb2d).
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
        let after_gap = cur.ends_with(&[SPACE, SPACE]);
        let full = if g == " " { cur.len() == EVENT_UNITS } else { alone || after_gap || cur.len() + units.len() > TYPE_CHUNK };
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
    let src = source()?;
    let alone = !text.chars().any(char::is_alphabetic) || text.graphemes(true).filter(|g| !matches!(*g, "\n" | "\r\n")).nth(ONE_EACH).is_none();
    for (i, line) in text.split('\n').enumerate() {
        if i > 0 {
            post_key(pid, &src, 36, CGEventFlags::empty(), None, TYPE_DOWN)?;
        }
        let mut gap = false;
        for chunk in type_chunks(line.strip_suffix('\r').unwrap_or(line), alone) {
            let again = std::mem::replace(&mut gap, chunk[0] == SPACE) && gap;
            if again {
                sleep(GAP_REST);
            }
            post_key(pid, &src, 0, CGEventFlags::empty(), Some(&chunk), TYPE_DOWN)?;
            if again {
                sleep(GAP_REST);
            }
        }
    }
    Ok(())
}

// ---- mouse ------------------------------------------------------------------

// Not in objc2-core-graphics without a feature that Cargo.lock doesn't have.
#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGEventPostToPid(pid: i32, ev: &CGEvent);
    fn CGAssociateMouseAndMouseCursorPosition(connected: i32) -> i32;
}

fn post(route: Route, ev: Event) {
    match route {
        Route::Pid(pid) => unsafe { CGEventPostToPid(pid, &ev) },
        Route::Global => CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&ev)),
    }
}

/// Window the next pid-routed mouse events claim to be over. Background
/// WebKit/AppKit windows ignore pid-posted clicks unless the event names
/// their window (kCGMouseEventWindowUnderMousePointer[ThatCanHandleThisEvent]).
static TARGET_WINDOW: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

pub fn set_target_window(id: u32) {
    TARGET_WINDOW.store(id, std::sync::atomic::Ordering::Relaxed);
}

fn mouse(route: Route, src: &CGEventSource, ty: CGEventType, x: f64, y: f64, button: Button, clicks: i64) -> Result<Event, String> {
    let button = if button == Button::Left { CGMouseButton::Left } else { CGMouseButton::Right };
    let ev = CGEvent::new_mouse_event(Some(src), ty, CGPoint { x, y }, button).ok_or("macOS couldn't create a mouse event")?;
    let set = |field, v| CGEvent::set_integer_value_field(Some(&ev), field, v);
    if clicks > 0 {
        set(CGEventField::MouseEventClickState, clicks);
    }
    let win = TARGET_WINDOW.load(std::sync::atomic::Ordering::Relaxed);
    if win != 0 && matches!(route, Route::Pid(_)) {
        set(CGEventField::MouseEventWindowUnderMousePointer, win as i64);
        set(CGEventField::MouseEventWindowUnderMousePointerThatCanHandleThisEvent, win as i64);
    }
    Ok(ev)
}

pub fn cursor_location() -> (f64, f64) {
    let Some(ev) = CGEvent::new(None) else { return (f64::NAN, f64::NAN) };
    let p = CGEvent::location(Some(&ev));
    (p.x, p.y)
}

/// Click once or twice. `Route::Global` leaves the cursor at the point.
pub fn click(route: Route, x: f64, y: f64, button: Button, count: i64) -> Result<(), String> {
    let src = &source()?;
    let (down, up) = if button == Button::Left { (CGEventType::LeftMouseDown, CGEventType::LeftMouseUp) } else { (CGEventType::RightMouseDown, CGEventType::RightMouseUp) };
    post(route, mouse(route, src, CGEventType::MouseMoved, x, y, button, 0)?);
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
    let src = &source()?;
    let r = Route::Global;
    post(r, mouse(r, src, CGEventType::MouseMoved, x1, y1, Button::Left, 0)?);
    sleep(Duration::from_millis(40));
    let press = mouse(r, src, CGEventType::LeftMouseDown, x1, y1, Button::Left, 1)?;
    let release = mouse(r, src, CGEventType::LeftMouseUp, x2, y2, Button::Left, 1)?;
    post(r, press);
    let dragged = cube_frame::input::drag_path((x1, y1), (x2, y2), |_, (x, y)| {
        let ev = mouse(r, src, CGEventType::LeftMouseDragged, x, y, Button::Left, 0)
            .inspect_err(|_| CGEvent::set_location(Some(&release), CGPoint { x, y }))?;
        post(r, ev);
        Ok(())
    });
    post(r, release);
    dragged?;
    mark_our_input();
    Ok(())
}

/// Take the real cursor to a global point the way a hand would, before a
/// borrowed action there. Not to be called while borrowing: the event tap
/// tells Cube's events by their process, and must see yours, which end it.
pub fn glide(x: f64, y: f64) -> Result<(), String> {
    let src = &source()?;
    let since = crate::watch::now();
    let yours = || crate::watch::user_input_since(since) || crate::watch::cancelled_since(since);
    let r = cube_frame::glide::run(cursor_location(), (x, y), &crate::screen::displays(), yours, |_, (x, y)| {
        post(Route::Global, mouse(Route::Global, src, CGEventType::MouseMoved, x, y, Button::Left, 0)?);
        Ok(())
    });
    mark_our_input();
    r
}

/// `glide`, to where the user had the cursor.
pub fn glide_back(x: f64, y: f64) -> Result<(), String> {
    glide(x, y)
}

/// Move the real cursor to a global point (hover). Returns where it was, for `warp`.
pub fn hover(x: f64, y: f64) -> Result<(f64, f64), String> {
    let was = cursor_location();
    if was.0.is_nan() {
        return Err("macOS couldn't read the pointer position".into());
    }
    post(Route::Global, mouse(Route::Global, &*source()?, CGEventType::MouseMoved, x, y, Button::Left, 0)?);
    mark_our_input();
    Ok(was)
}

/// Put the cursor at a global point without generating input events.
pub fn warp(x: f64, y: f64) {
    if x.is_nan() || y.is_nan() {
        return;
    }
    CGWarpMouseCursorPosition(CGPoint { x, y });
    unsafe { CGAssociateMouseAndMouseCursorPosition(1) };
    mark_our_input();
}

/// Scroll at a point. Positive `dy` scrolls content down (wheel toward you).
/// `Route::Global` leaves the cursor there.
pub fn scroll(route: Route, x: f64, y: f64, dy: i32) -> Result<(), String> {
    if dy == 0 {
        return Ok(());
    }
    let src = &source()?;
    post(route, mouse(route, src, CGEventType::MouseMoved, x, y, Button::Left, 0)?);
    for step in cube_frame::input::scroll_steps(-i64::from(dy), 1) {
        let ev = CGEvent::new_scroll_wheel_event2(Some(src), CGScrollEventUnit::Pixel, 1, step, 0, 0).ok_or("macOS couldn't create a scroll event")?;
        CGEvent::set_location(Some(&ev), CGPoint { x, y });
        post(route, ev);
        sleep(Duration::from_millis(16));
    }
    if route == Route::Global {
        mark_our_input();
    }
    Ok(())
}

// ---- user activity ----------------------------------------------------------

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
    let hid = || CGEventSource::seconds_since_last_event_type(CGEventSourceStateID::HIDSystemState, CGEventType(u32::MAX) /* any input */);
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
        user_idle_secs() >= quiet && !(0..=2).any(|b| CGEventSource::button_state(CGEventSourceStateID::CombinedSessionState, CGMouseButton(b)))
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
        assert_eq!(parse_combo("cmd+shift+n").unwrap(), (CGEventFlags::MaskCommand | CGEventFlags::MaskShift, 45));
        assert_eq!(parse_combo("Return").unwrap(), (CGEventFlags::empty(), 36));
        assert_eq!(parse_combo("pagedown").unwrap(), (CGEventFlags::empty(), 121));
        assert_eq!(parse_combo("ctrl+f5").unwrap(), (CGEventFlags::MaskControl, 96));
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
        // Nothing follows two spaces in their event, or Mail drops one.
        for (line, events) in [("One.  Two", vec!["One.  ", "Two"]), ("    if x:", vec!["    ", "if x:"]), ("a b c", vec!["a b c"])] {
            assert_eq!(text(type_chunks(line, false)), events);
        }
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
