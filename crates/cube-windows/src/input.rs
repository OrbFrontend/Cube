//! Mouse and keyboard. Tier 3 (`Route::Global`) is `SendInput`, every event
//! marked with `CUBE_MARK` so the input hooks (`watch`) know it's Cube's.
//! Tier 2 (`Route::Pid`) posts window messages to the app's window under the
//! point: the real pointer doesn't move and focus stays put. That is the
//! Windows analogue of macOS's per-process events, and like it, some apps
//! ignore it (raw-input games, some Chromium views); the agent sees no change
//! and suggests Borrow cursor. Keyboard input can't be posted reliably
//! (modifier state lives in the input queue), so keys and text go to the
//! app after bringing it to the front, as on Wayland.
//!
//! Windows refuses input into elevated apps' windows from a normal process
//! (UIPI) and has no input on the secure desktop; those simply don't react.

use std::sync::Mutex;
use std::thread::sleep;
use std::time::{Duration, Instant};

pub use cube_frame::input::{Button, Route};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, GetLastInputInfo, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP,
    KEYEVENTF_UNICODE, LASTINPUTINFO, MAPVK_VK_TO_VSC_EX, MapVirtualKeyW, MOUSE_EVENT_FLAGS, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MOVE,
    MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSEINPUT, SendInput, VIRTUAL_KEY, VK_BACK,
    VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_F1, VK_HOME, VK_INSERT, VK_LEFT, VK_LWIN, VK_MENU, VK_NEXT, VK_PRIOR, VK_RETURN,
    VK_RIGHT, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP, VkKeyScanW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CWP_SKIPDISABLED, CWP_SKIPINVISIBLE, CWP_SKIPTRANSPARENT, ChildWindowFromPointEx, GetCursorPos, GetSystemMetrics,
    PostMessageW, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SetCursorPos, WM_LBUTTONDBLCLK,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_RBUTTONDOWN, WM_RBUTTONUP,
};

use crate::win::{self, CUBE_MARK};

/// wParam button state of mouse messages.
const MK_LBUTTON: usize = 0x1;
const MK_RBUTTON: usize = 0x2;

// ---- keyboard -----------------------------------------------------------------

const CTRL: u8 = 1;
const SHIFT: u8 = 2;
const ALT: u8 = 4;
const WIN: u8 = 8;

/// A key: its virtual-key code, and whether it's an extended key (the
/// navigation block, which otherwise reads as the numeric keypad).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Key {
    vk: u16,
    extended: bool,
    /// Modifiers the current layout needs for this character ("!" is shift+1).
    implied: u8,
}

fn named(name: &str) -> Option<Key> {
    let k = |vk: VIRTUAL_KEY, extended| Some(Key { vk: vk.0, extended, implied: 0 });
    match name {
        "return" | "enter" => k(VK_RETURN, false),
        "tab" => k(VK_TAB, false),
        "space" => k(VK_SPACE, false),
        "delete" | "backspace" => k(VK_BACK, false),
        "forwarddelete" | "fwddelete" | "del" => k(VK_DELETE, true),
        "escape" | "esc" => k(VK_ESCAPE, false),
        "left" => k(VK_LEFT, true),
        "right" => k(VK_RIGHT, true),
        "up" => k(VK_UP, true),
        "down" => k(VK_DOWN, true),
        "home" => k(VK_HOME, true),
        "end" => k(VK_END, true),
        "pageup" | "page_up" => k(VK_PRIOR, true),
        "pagedown" | "page_down" => k(VK_NEXT, true),
        "insert" => k(VK_INSERT, true),
        "comma" => char_key(','),
        "period" => char_key('.'),
        "slash" => char_key('/'),
        "minus" => char_key('-'),
        "equal" | "plus" => char_key('='),
        f if f.len() >= 2 && f.starts_with('f') => {
            let n: u16 = f[1..].parse().ok().filter(|n| (1..=24).contains(n))?;
            Some(Key { vk: VK_F1.0 + n - 1, extended: false, implied: 0 })
        }
        _ => None,
    }
}

/// Letters and digits by their virtual keys (layout independent, as
/// shortcuts are meant); other characters as the current layout types them.
fn char_key(c: char) -> Option<Key> {
    if c.is_ascii_alphanumeric() {
        return Some(Key { vk: c.to_ascii_uppercase() as u16, extended: false, implied: 0 });
    }
    let mut buf = [0u16; 2];
    if c.encode_utf16(&mut buf).len() != 1 {
        return None;
    }
    let r = unsafe { VkKeyScanW(buf[0]) };
    if r == -1 {
        return None;
    }
    let (vk, shift) = ((r as u16) & 0xff, ((r as u16) >> 8) as u8);
    // VkKeyScan's shift state: 1 shift, 2 ctrl, 4 alt.
    let implied = (if shift & 1 != 0 { SHIFT } else { 0 }) | (if shift & 2 != 0 { CTRL } else { 0 }) | (if shift & 4 != 0 { ALT } else { 0 });
    Some(Key { vk, extended: false, implied })
}

/// Parse "ctrl+shift+n" into (modifiers, key). "cmd" means the primary
/// modifier, which is Ctrl on Windows (the model may say either).
fn parse_combo(combo: &str) -> Result<(u8, Key), String> {
    let mut mods = 0;
    let mut key = None;
    for part in combo.to_lowercase().split('+').map(str::trim) {
        match part {
            "cmd" | "command" | "ctrl" | "control" => mods |= CTRL,
            "shift" => mods |= SHIFT,
            "opt" | "option" | "alt" => mods |= ALT,
            "meta" | "super" | "win" | "windows" | "logo" => mods |= WIN,
            k => {
                let mut chars = k.chars();
                let found = match (chars.next(), chars.next()) {
                    (Some(c), None) => char_key(c),
                    _ => named(k),
                };
                key = Some(found.ok_or_else(|| format!("unknown key {k:?}"))?);
            }
        }
    }
    let key = key.ok_or("combo has no key")?;
    Ok((mods | key.implied, key))
}

fn kb(vk: u16, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(vk), wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: CUBE_MARK } },
    }
}

fn send(inputs: &[INPUT]) {
    unsafe { SendInput(inputs, size_of::<INPUT>() as i32) };
    mark_our_input();
}

const MODS: [(u8, VIRTUAL_KEY); 4] = [(CTRL, VK_CONTROL), (SHIFT, VK_SHIFT), (ALT, VK_MENU), (WIN, VK_LWIN)];

/// A key down or up with its scan code, from the keyboard layout
/// (`MAPVK_VK_TO_VSC_EX`: an E0 prefix marks an extended key; Windows 10 gives
/// none for the arrows and their neighbours, which `named` marks). Chromium takes
/// `KeyboardEvent.code` from the scan code: with 0 it's empty, and apps that
/// match `code` (VS Code keybindings, web apps) miss the key (opensky #421, lab 27).
fn key_event(vk: u16, extended: bool, up: bool) -> INPUT {
    let sc = unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC_EX) };
    let extended = extended || matches!(sc >> 8, 0xe0 | 0xe1);
    let mut flags = if extended { KEYEVENTF_EXTENDEDKEY } else { KEYBD_EVENT_FLAGS(0) };
    if up {
        flags |= KEYEVENTF_KEYUP;
    }
    kb(vk, (sc & 0xff) as u16, flags)
}

/// A virtual key no keyboard has and no app acts on (unassigned; AutoHotkey
/// masks the Alt menu with the same one).
const MARKER: u16 = 0xe8;

/// The longest to wait for an app to read what was typed. Notepad needs about
/// 2 s for 2000 characters (lab note 22).
const READ_LIMIT: Duration = Duration::from_secs(10);

/// Wait until the app in front has read every key sent to it. False: it
/// hasn't within `READ_LIMIT`. A posted message is handled before keys that
/// still wait in the app's input queue, so a menu command sent right after
/// typing would land in the middle of the text.
///
/// A marker key goes in behind the others. Its toggle bit, read while sharing
/// the app's input state, flips when the app takes the marker out.
pub(crate) fn keys_read(app: HWND) -> bool {
    let (thread, _) = win::thread_pid(app);
    // Keys go to the window in front: elsewhere a marker would reach another app.
    if !win::foreground().is_some_and(|f| win::thread_pid(f).0 == thread) {
        return true;
    }
    let me = unsafe { GetCurrentThreadId() };
    // Refused for an app running as administrator, which takes no keys from Cube either.
    if !unsafe { AttachThreadInput(me, thread, true) }.as_bool() {
        return true;
    }
    let toggled = || unsafe { GetKeyState(MARKER as i32) } & 1;
    let (before, start) = (toggled(), Instant::now());
    send(&[kb(MARKER, 0, KEYBD_EVENT_FLAGS(0)), kb(MARKER, 0, KEYEVENTF_KEYUP)]);
    let mut read = false;
    while !read && start.elapsed() < READ_LIMIT {
        sleep(Duration::from_millis(2));
        read = toggled() != before;
    }
    let _ = unsafe { AttachThreadInput(me, thread, false) };
    read
}

fn combo_inputs(mods: u8, key: Key) -> Vec<INPUT> {
    let held: Vec<VIRTUAL_KEY> = MODS.iter().filter(|(m, _)| mods & m != 0).map(|&(_, vk)| vk).collect();
    let mut v: Vec<INPUT> = held.iter().map(|vk| key_event(vk.0, *vk == VK_LWIN, false)).collect();
    v.push(key_event(key.vk, key.extended, false));
    v.push(key_event(key.vk, key.extended, true));
    v.extend(held.iter().rev().map(|vk| key_event(vk.0, *vk == VK_LWIN, true)));
    v
}

/// The app owns the window in front. SendInput goes to whatever window that
/// is, so keys are sent only while it holds: you may switch apps mid-way.
fn in_front(pid: i32) -> bool {
    win::foreground().is_some_and(|f| win::window_pid(f) == pid)
}

/// The app's window in front, or an error that says why not.
fn ensure_front(pid: i32) -> Result<(), String> {
    if in_front(pid) {
        return Ok(());
    }
    let h = win::front_of(pid).ok_or_else(|| format!("pid {pid} has no window to type into"))?;
    if !win::activate(h) {
        return Err("Windows didn't let Cube bring the app to the front".into());
    }
    sleep(Duration::from_millis(80));
    if !in_front(pid) {
        return Err("Another window came to the front before Cube could type".into());
    }
    Ok(())
}

pub fn key_combo(pid: i32, combo: &str) -> Result<(), String> {
    let (mods, key) = parse_combo(combo)?;
    ensure_front(pid)?;
    send(&combo_inputs(mods, key));
    sleep(Duration::from_millis(30));
    Ok(())
}

/// UTF-16 units per SendInput batch, about: long text types fast, and between
/// batches Cube checks that the app is still in front.
const TYPE_CHUNK: usize = 32;

/// One character's events: a Unicode unit down and up (two for a surrogate
/// pair), Return or Tab for a line break or tab, nothing for other controls.
fn char_inputs(c: char) -> Vec<INPUT> {
    match c {
        '\n' => combo_inputs(0, Key { vk: VK_RETURN.0, extended: false, implied: 0 }),
        '\t' => combo_inputs(0, Key { vk: VK_TAB.0, extended: false, implied: 0 }),
        c if c.is_control() => vec![],
        c => {
            let mut buf = [0u16; 2];
            c.encode_utf16(&mut buf).iter().flat_map(|&u| [kb(0, u, KEYEVENTF_UNICODE), kb(0, u, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP)]).collect()
        }
    }
}

/// The batches `type_text` sends: whole characters, about `TYPE_CHUNK` units each.
fn text_batches(text: &str) -> Vec<Vec<INPUT>> {
    let mut out = vec![];
    let mut batch: Vec<INPUT> = vec![];
    for c in text.chars() {
        batch.extend(char_inputs(c));
        if batch.len() >= TYPE_CHUNK * 2 {
            out.push(std::mem::take(&mut batch));
        }
    }
    if !batch.is_empty() {
        out.push(batch);
    }
    out
}

/// Type text as Unicode key events (layout and IME independent) into the
/// app's focused control, after bringing the app to the front. Stops if
/// another app comes to the front: SendInput goes to whatever window is in
/// front when Windows routes it, which is at once (the hooks see each batch
/// before SendInput returns). What was sent stays the app's: an app may take
/// seconds to work through it (2000 characters sent to Notepad in 0.45 s were
/// all on screen at 2.5 s), and a click on another window meanwhile doesn't
/// move it. Lab note 22.
pub fn type_text(pid: i32, text: &str) -> Result<(), String> {
    ensure_front(pid)?;
    for (i, batch) in text_batches(text).iter().enumerate() {
        if i > 0 && !in_front(pid) {
            return Err("another window came to the front; stopped typing partway".into());
        }
        send(batch);
        sleep(Duration::from_millis(10));
    }
    Ok(())
}

// ---- mouse --------------------------------------------------------------------

/// Window the next pid-routed clicks name: macOS needs it, Windows finds the
/// window under the point itself.
pub fn set_target_window(_id: u32) {}

pub fn cursor_location() -> (f64, f64) {
    let mut p = POINT::default();
    if unsafe { GetCursorPos(&mut p) }.is_err() {
        return (f64::NAN, f64::NAN);
    }
    (p.x as f64, p.y as f64)
}

/// Absolute coordinates over the whole virtual desktop, 0..=65535.
fn normalized(x: f64, y: f64) -> (i32, i32) {
    let (vx, vy, vw, vh) = unsafe {
        (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN), GetSystemMetrics(SM_CXVIRTUALSCREEN), GetSystemMetrics(SM_CYVIRTUALSCREEN))
    };
    let n = |v: f64, origin: i32, size: i32| (((v - origin as f64) * 65535.0 / (size.max(2) - 1) as f64).round() as i32).clamp(0, 65535);
    (n(x, vx, vw), n(y, vy, vh))
}

fn mouse_input(flags: MOUSE_EVENT_FLAGS, dx: i32, dy: i32, data: i32) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 { mi: MOUSEINPUT { dx, dy, mouseData: data as u32, dwFlags: flags, time: 0, dwExtraInfo: CUBE_MARK } },
    }
}

fn move_to(x: f64, y: f64) {
    let (nx, ny) = normalized(x, y);
    send(&[mouse_input(MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK, nx, ny, 0)]);
}

fn press(button: Button, down: bool) {
    let flags = match (button, down) {
        (Button::Left, true) => MOUSEEVENTF_LEFTDOWN,
        (Button::Left, false) => MOUSEEVENTF_LEFTUP,
        (Button::Right, true) => MOUSEEVENTF_RIGHTDOWN,
        (Button::Right, false) => MOUSEEVENTF_RIGHTUP,
    };
    send(&[mouse_input(flags, 0, 0, 0)]);
}

/// The deepest visible, enabled window of `pid` under the screen point,
/// and the point in its client coordinates.
fn target_at(pid: i32, x: f64, y: f64) -> Option<(HWND, POINT)> {
    let root = win::root_at(x, y).filter(|&h| win::window_pid(h) == pid || win::thread_pid(h).1 == pid)?;
    let mut h = root;
    loop {
        let mut p = POINT { x: x as i32, y: y as i32 };
        let _ = unsafe { ScreenToClient(h, &mut p) };
        let child = unsafe { ChildWindowFromPointEx(h, p, CWP_SKIPINVISIBLE | CWP_SKIPDISABLED | CWP_SKIPTRANSPARENT) };
        if child.is_invalid() || child == h {
            return Some((h, p));
        }
        h = child;
    }
}

fn lparam(p: POINT) -> LPARAM {
    LPARAM((((p.y as u16 as u32) << 16) | p.x as u16 as u32) as isize)
}

fn post(h: HWND, msg: u32, w: usize, p: POINT) {
    let _ = unsafe { PostMessageW(Some(h), msg, WPARAM(w), lparam(p)) };
}

/// Tier 2: button messages straight to the app's window under the point.
fn post_click(pid: i32, x: f64, y: f64, button: Button, count: i64) -> bool {
    let Some((h, p)) = target_at(pid, x, y) else { return false };
    let (down, up, held) = match button {
        Button::Left => (WM_LBUTTONDOWN, WM_LBUTTONUP, MK_LBUTTON),
        Button::Right => (WM_RBUTTONDOWN, WM_RBUTTONUP, MK_RBUTTON),
    };
    post(h, WM_MOUSEMOVE, 0, p);
    sleep(Duration::from_millis(20));
    for n in 1..=count.max(1) {
        // A real double click arrives as down, up, double-click, up.
        let msg = if n == 2 && button == Button::Left { WM_LBUTTONDBLCLK } else { down };
        post(h, msg, held, p);
        sleep(Duration::from_millis(40));
        post(h, up, 0, p);
        sleep(Duration::from_millis(60));
    }
    true
}

/// Click (count 1 or 2) at a global point. With `Route::Global` the real
/// pointer is borrowed and put back afterwards.
pub fn click(route: Route, x: f64, y: f64, button: Button, count: i64) {
    if let Route::Pid(pid) = route {
        post_click(pid, x, y, button, count);
        return;
    }
    let restore = cursor_location();
    move_to(x, y);
    sleep(Duration::from_millis(30));
    for _ in 0..count.max(1) {
        press(button, true);
        sleep(Duration::from_millis(40));
        press(button, false);
        sleep(Duration::from_millis(60));
    }
    sleep(Duration::from_millis(30));
    warp(restore.0, restore.1);
}

/// Press at (x1, y1), drag to (x2, y2) in small steps, release; the pointer
/// is put back. Real input only: drag-and-drop reads the button state.
pub fn drag(x1: f64, y1: f64, x2: f64, y2: f64) {
    let restore = cursor_location();
    move_to(x1, y1);
    sleep(Duration::from_millis(40));
    press(Button::Left, true);
    sleep(Duration::from_millis(80));
    let steps = 16;
    for i in 1..=steps {
        let t = i as f64 / steps as f64;
        move_to(x1 + (x2 - x1) * t, y1 + (y2 - y1) * t);
        sleep(Duration::from_millis(16));
    }
    sleep(Duration::from_millis(60));
    press(Button::Left, false);
    sleep(Duration::from_millis(40));
    warp(restore.0, restore.1);
}

/// Move the real pointer to a global point (hover). Returns where it was, for `warp`.
pub fn hover(x: f64, y: f64) -> (f64, f64) {
    let was = cursor_location();
    move_to(x, y);
    was
}

/// Put the pointer at a global point (no input event, so no hook sees it).
pub fn warp(x: f64, y: f64) {
    if x.is_nan() || y.is_nan() {
        return;
    }
    let _ = unsafe { SetCursorPos(x as i32, y as i32) };
    mark_our_input();
}

/// One wheel notch (120) for this many pixels the model asks for: a notch
/// scrolls three lines in most apps.
const PIXELS_PER_NOTCH: f64 = 100.0;

/// Scroll at a point; positive `dy` scrolls content down (like the wheel toward you).
pub fn scroll(route: Route, x: f64, y: f64, dy: i32) {
    let total = (-(dy as f64) / PIXELS_PER_NOTCH * 120.0).round() as i32;
    // A few chunks, so apps see a gesture rather than a jump.
    let chunks = 6;
    let step = total / chunks;
    if let Route::Pid(pid) = route {
        // The wheel message carries screen coordinates; the app routes it.
        let Some((h, _)) = target_at(pid, x, y) else { return };
        let p = POINT { x: x as i32, y: y as i32 };
        for _ in 0..chunks {
            post(h, WM_MOUSEWHEEL, (step as i16 as u16 as usize) << 16, p);
            sleep(Duration::from_millis(16));
        }
        return;
    }
    let restore = cursor_location();
    move_to(x, y);
    sleep(Duration::from_millis(30));
    for _ in 0..chunks {
        send(&[mouse_input(MOUSEEVENTF_WHEEL, 0, 0, step)]);
        sleep(Duration::from_millis(16));
    }
    warp(restore.0, restore.1);
}

// ---- user activity ------------------------------------------------------------

static LAST_POST: Mutex<Option<Instant>> = Mutex::new(None);

/// Call after sending input, so our own input isn't mistaken for the user's.
fn mark_our_input() {
    *LAST_POST.lock().unwrap() = Some(Instant::now());
}

/// Seconds since the *user* last touched the mouse or keyboard. The input
/// hooks know exactly while they run; otherwise the system's last-input time
/// (which counts Cube's events too) is a lower bound after Cube sent some.
pub fn user_idle_secs() -> f64 {
    if let Some(ms) = crate::watch::last_user_input_ms() {
        return crate::watch::now().saturating_sub(ms) as f64 / 1000.0;
    }
    let mut li = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    if !unsafe { GetLastInputInfo(&mut li) }.as_bool() {
        return 0.0;
    }
    let sys = unsafe { GetTickCount() }.wrapping_sub(li.dwTime) as f64 / 1000.0;
    // Input newer than Cube's last event is the user's; else the latest was Cube's.
    match LAST_POST.lock().unwrap().map(|t| t.elapsed().as_secs_f64()) {
        Some(ours) if ours <= sys + 0.05 => ours.max(sys),
        _ => sys,
    }
}

/// Wait until the user has been idle for `quiet` seconds, at most `max` seconds.
pub fn wait_for_user_idle(quiet: f64, max: f64) -> bool {
    let start = Instant::now();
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
    fn combos() {
        let (m, k) = parse_combo("cmd+shift+n").unwrap();
        assert_eq!((m, k.vk), (CTRL | SHIFT, b'N' as u16));
        assert_eq!(parse_combo("ctrl+s").unwrap().0, CTRL);
        assert_eq!(parse_combo("Return").unwrap().1.vk, VK_RETURN.0);
        let (_, pd) = parse_combo("pagedown").unwrap();
        assert!(pd.extended && pd.vk == VK_NEXT.0);
        assert_eq!(parse_combo("alt+f4").unwrap(), (ALT, Key { vk: VK_F1.0 + 3, extended: false, implied: 0 }));
        assert_eq!(parse_combo("win+e").unwrap().0, WIN);
        assert!(parse_combo("ctrl").is_err());
        assert!(parse_combo("ctrl+nope").is_err());
    }

    #[test]
    fn combo_events_release_in_reverse() {
        let v = combo_inputs(CTRL | SHIFT, Key { vk: b'S' as u16, extended: false, implied: 0 });
        let keys: Vec<(u16, bool)> = v.iter().map(|i| unsafe { (i.Anonymous.ki.wVk.0, i.Anonymous.ki.dwFlags.contains(KEYEVENTF_KEYUP)) }).collect();
        assert_eq!(keys, [(VK_CONTROL.0, false), (VK_SHIFT.0, false), (b'S' as u16, false), (b'S' as u16, true), (VK_SHIFT.0, true), (VK_CONTROL.0, true)]);
    }

    #[test]
    fn combo_events_carry_scan_codes() {
        // US positions: Ctrl 0x1D, S 0x1F; Left arrow is E0 4B, so extended.
        let v = combo_inputs(CTRL, Key { vk: b'S' as u16, extended: false, implied: 0 });
        let scans: Vec<u16> = v.iter().map(|i| unsafe { i.Anonymous.ki.wScan }).collect();
        assert_eq!(scans, [0x1d, 0x1f, 0x1f, 0x1d]);
        let left = combo_inputs(0, parse_combo("left").unwrap().1);
        assert!(left.iter().all(|i| unsafe { i.Anonymous.ki.wScan == 0x4b && i.Anonymous.ki.dwFlags.contains(KEYEVENTF_EXTENDEDKEY) }));
    }

    #[test]
    fn text_pairs_and_newlines() {
        let v = text_batches("a😀\nb").concat();
        // a: 2, emoji: two units × 2, newline: Return down/up, b: 2.
        assert_eq!(v.len(), 2 + 4 + 2 + 2);
        assert!(v.chunks(2).all(|p| unsafe { p[1].Anonymous.ki.dwFlags.contains(KEYEVENTF_KEYUP) }));
    }

    #[test]
    fn batches_never_split_a_character() {
        // 31 letters (62 events), then an emoji (4) straddles the 64-event mark.
        let text = format!("{}😀b", "a".repeat(31));
        let batches = text_batches(&text);
        assert_eq!(batches.iter().map(Vec::len).collect::<Vec<_>>(), [66, 2]);
        let long = "x".repeat(200);
        assert!(text_batches(&long).iter().all(|b| b.len() == TYPE_CHUNK * 2 || b.len() == 200 * 2 % (TYPE_CHUNK * 2)));
    }

    #[test]
    fn wheel_lparam_and_words() {
        assert_eq!(lparam(POINT { x: -1, y: 2 }).0, ((2u32 << 16) | 0xffff) as isize);
    }
}
