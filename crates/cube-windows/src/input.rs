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
//! (UIPI) and has no input on the secure desktop.

use std::sync::{Mutex, OnceLock};
use std::thread::sleep;
use std::time::{Duration, Instant};

pub use cube_frame::input::{Button, Route, TAP};
use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::Security::{GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TokenIntegrityLevel};
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT, DPI_AWARENESS_PER_MONITOR_AWARE, GetAwarenessFromDpiAwarenessContext, GetWindowDpiAwarenessContext,
    PhysicalToLogicalPointForPerMonitorDPI, SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::Input::Ime::ImmGetDefaultIMEWnd;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyState, GetKeyboardLayout, GetLastInputInfo, HKL, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP,
    KEYEVENTF_UNICODE, LASTINPUTINFO, MAPVK_VK_TO_VSC_EX, MapVirtualKeyExW, MOUSE_EVENT_FLAGS, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MOVE,
    MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSEINPUT, SendInput, VIRTUAL_KEY, VK_BACK,
    VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_F1, VK_HOME, VK_INSERT, VK_LEFT, VK_LWIN, VK_MENU, VK_NEXT, VK_PRIOR, VK_RETURN,
    VK_LBUTTON, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_MBUTTON, VK_RBUTTON, VK_RCONTROL, VK_RIGHT, VK_RMENU, VK_RSHIFT, VK_RWIN,
    VK_SHIFT, VK_SPACE, VK_TAB, VK_UP, VkKeyScanExW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CWP_SKIPDISABLED, CWP_SKIPINVISIBLE, CWP_SKIPTRANSPARENT, ChildWindowFromPointEx, ClipCursor, GUITHREADINFO, GetClipCursor, GetCursorPos, GetGUIThreadInfo, GetSystemMetrics,
    PostMessageW, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_SWAPBUTTON, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SMTO_ABORTIFHUNG, SendMessageTimeoutW, SetCursorPos, WM_IME_CONTROL, WM_LBUTTONDBLCLK,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_RBUTTONDOWN, WM_RBUTTONUP,
};

use windows::core::Owned;

use crate::win::{self, CUBE_MARK};

/// wParam button state of mouse messages.
const MK_LBUTTON: usize = 0x1;
const MK_RBUTTON: usize = 0x2;

// ---- keyboard -----------------------------------------------------------------

use cube_frame::input::{ALT, CTRL, SHIFT, SUPER as WIN, key_char};

/// Only the modifiers: some IME and media keys can read as down forever.
fn held_modifiers(state: impl Fn(VIRTUAL_KEY) -> i16) -> Vec<&'static str> {
    [
        ("Shift", VK_LSHIFT, VK_RSHIFT),
        ("Ctrl", VK_LCONTROL, VK_RCONTROL),
        ("Alt", VK_LMENU, VK_RMENU),
        ("Win", VK_LWIN, VK_RWIN),
    ]
    .into_iter()
    .filter_map(|(name, left, right)| (state(left) < 0 || state(right) < 0).then_some(name))
    .collect()
}

/// SendInput combines with keys the person holds. Wait before even bringing
/// the app forward (that can tap Alt). We only post mouse messages, which
/// carry their own modifier flags in wParam, so Route::Pid skips this wait.
fn wait_modifiers_up() -> Result<(), String> {
    let deadline = Instant::now() + Duration::from_millis(1500);
    loop {
        let held = held_modifiers(|vk| unsafe { GetAsyncKeyState(vk.0 as i32) });
        if held.is_empty() {
            return Ok(());
        }
        if Instant::now() > deadline {
            return Err(format!("{} is held down on the keyboard, and keys sent now would combine with it; nothing was sent", held.join("+")));
        }
        sleep(Duration::from_millis(30));
    }
}

/// A key: its virtual-key code, and whether it's an extended key (the
/// navigation block, which otherwise reads as the numeric keypad).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Key {
    vk: u16,
    extended: bool,
    /// Modifiers the current layout needs for this character ("!" is shift+1).
    implied: u8,
}

/// The control that gets the keys, else the window in front.
fn focused() -> Option<HWND> {
    let front = win::foreground()?;
    let mut info = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..Default::default() };
    let focus = unsafe { GetGUIThreadInfo(win::thread_pid(front).0, &mut info) }.ok().map(|_| info.hwndFocus).filter(|h| !h.is_invalid());
    Some(focus.unwrap_or(front))
}

/// The keyboard layout of the control that gets the keys. Each thread has its
/// own, and Cube's stays the one it started with. In Notepad the text box can
/// have another one than its window (opensky cad0c56).
fn typed_on() -> HKL {
    let layout = unsafe { GetKeyboardLayout(focused().map_or(0, |h| win::thread_pid(h).0)) };
    // Some console windows have none to tell.
    if layout.is_invalid() { unsafe { GetKeyboardLayout(0) } } else { layout }
}

fn named(name: &str, layout: HKL) -> Option<Key> {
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
        f if f.len() >= 2 && f.starts_with('f') => {
            let n: u16 = f[1..].parse().ok().filter(|n| (1..=24).contains(n))?;
            Some(Key { vk: VK_F1.0 + n - 1, extended: false, implied: 0 })
        }
        _ => key_char(name).and_then(|c| char_key(c, layout)),
    }
}

/// Letters and digits by their virtual keys (layout independent, as
/// shortcuts are meant); other characters as `layout` types them.
fn char_key(c: char, layout: HKL) -> Option<Key> {
    if c.is_ascii_alphanumeric() {
        return Some(Key { vk: c.to_ascii_uppercase() as u16, extended: false, implied: 0 });
    }
    let mut buf = [0u16; 2];
    if c.encode_utf16(&mut buf).len() != 1 {
        return None;
    }
    let r = unsafe { VkKeyScanExW(buf[0], layout) };
    if r == -1 {
        return None;
    }
    let (vk, shift) = ((r as u16) & 0xff, ((r as u16) >> 8) as u8);
    // VkKeyScan's shift state: 1 shift, 2 ctrl, 4 alt.
    let implied = (if shift & 1 != 0 { SHIFT } else { 0 }) | (if shift & 2 != 0 { CTRL } else { 0 }) | (if shift & 4 != 0 { ALT } else { 0 });
    Some(Key { vk, extended: false, implied })
}

fn parse_combo(combo: &str, layout: HKL) -> Result<(u8, Key), String> {
    let (mods, key) = cube_frame::input::parse_combo(combo, |name| named(name, layout))?;
    Ok((mods | key.implied, key))
}

fn kb(vk: u16, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(vk), wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: CUBE_MARK } },
    }
}

fn send(inputs: &[INPUT]) -> usize {
    let n = unsafe { SendInput(inputs, size_of::<INPUT>() as i32) } as usize;
    if n > 0 {
        mark_our_input();
    }
    n
}

/// Combos release in reverse order, text in down/up pairs. Only undo
/// presses in the prefix Windows accepted.
fn releases(accepted: &[INPUT]) -> Vec<INPUT> {
    let mut held = vec![];
    for event in accepted {
        let k = unsafe { event.Anonymous.ki };
        if k.dwFlags.contains(KEYEVENTF_KEYUP) {
            held.pop();
        } else {
            held.push(kb(k.wVk.0, k.wScan, k.dwFlags | KEYEVENTF_KEYUP));
        }
    }
    held.reverse();
    held
}

fn send_keys(inputs: &[INPUT]) -> Result<(), String> {
    let n = send(inputs);
    if n == inputs.len() {
        return Ok(());
    }
    for event in releases(&inputs[..n]) {
        send(&[event]);
    }
    Err(format!("input was blocked: Windows accepted {n} of {} keyboard events", inputs.len()))
}

/// Tap Alt, with a key that means nothing inside it: Alt on its own opens the
/// menu bar of the window that comes to the front, and the next letter typed
/// there is lost (10 of 10 times in Notepad, lab note 79).
pub(crate) fn alt_tap() -> Result<(), String> {
    let (down, up) = (KEYBD_EVENT_FLAGS(0), KEYEVENTF_KEYUP);
    send_keys(&[kb(VK_MENU.0, 0, down), kb(MARKER, 0, down), kb(MARKER, 0, up), kb(VK_MENU.0, 0, up)])
}

const MODS: [(u8, VIRTUAL_KEY); 4] = [(CTRL, VK_CONTROL), (SHIFT, VK_SHIFT), (ALT, VK_MENU), (WIN, VK_LWIN)];

/// A key down or up with its scan code, from the keyboard layout
/// (`MAPVK_VK_TO_VSC_EX`: an E0 prefix marks an extended key; Windows 10 gives
/// none for the arrows and their neighbours, which `named` marks). Chromium takes
/// `KeyboardEvent.code` from the scan code: with 0 it's empty, and apps that
/// match `code` (VS Code keybindings, web apps) miss the key (opensky #421, lab 27).
fn key_event(vk: u16, extended: bool, up: bool, layout: HKL) -> INPUT {
    let sc = unsafe { MapVirtualKeyExW(vk as u32, MAPVK_VK_TO_VSC_EX, Some(layout)) };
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
pub(crate) fn keys_read(app: HWND) -> Result<bool, String> {
    check_target(win::window_pid(app))?;
    let (thread, _) = win::thread_pid(app);
    // Keys go to the window in front: elsewhere a marker would reach another app.
    if !win::foreground().is_some_and(|f| win::thread_pid(f).0 == thread) {
        return Ok(true);
    }
    let me = unsafe { GetCurrentThreadId() };
    // Refused for an app running as administrator, which takes no keys from Cube either.
    if !unsafe { AttachThreadInput(me, thread, true) }.as_bool() {
        return Ok(true);
    }
    let toggled = || unsafe { GetKeyState(MARKER as i32) } & 1;
    let (before, start) = (toggled(), Instant::now());
    let sent = send_keys(&[kb(MARKER, 0, KEYBD_EVENT_FLAGS(0)), kb(MARKER, 0, KEYEVENTF_KEYUP)]);
    let mut read = false;
    while sent.is_ok() && !read && start.elapsed() < READ_LIMIT {
        sleep(Duration::from_millis(2));
        read = toggled() != before;
    }
    let _ = unsafe { AttachThreadInput(me, thread, false) };
    sent.map(|_| read)
}

fn combo_inputs(mods: u8, key: Key, layout: HKL) -> Vec<INPUT> {
    let key_event = |vk, extended, up| key_event(vk, extended, up, layout);
    let held: Vec<VIRTUAL_KEY> = MODS.iter().filter(|(m, _)| mods & m != 0).map(|&(_, vk)| vk).collect();
    let mut v: Vec<INPUT> = held.iter().map(|vk| key_event(vk.0, *vk == VK_LWIN, false)).collect();
    v.push(key_event(key.vk, key.extended, false));
    v.push(key_event(key.vk, key.extended, true));
    v.extend(held.iter().rev().map(|vk| key_event(vk.0, *vk == VK_LWIN, true)));
    v
}

/// How much Windows lets a process do: its integrity level (0x2000 is normal,
/// 0x3000 an administrator). None: Windows doesn't say, as for protected
/// processes and anti-cheat games.
fn rights(pid: i32) -> Option<u32> {
    unsafe {
        let process = Owned::new(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid as u32).ok()?);
        let mut token = Owned::new(HANDLE::default());
        OpenProcessToken(*process, TOKEN_QUERY, &mut *token).ok()?;
        // The label, then the SID it points to; aligned for both.
        let mut info = [0u64; 12];
        let mut len = 0;
        GetTokenInformation(*token, TokenIntegrityLevel, Some(info.as_mut_ptr().cast()), size_of_val(&info) as u32, &mut len).ok()?;
        let sid = (*info.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid;
        // The level is the SID's last number.
        let last = (*GetSidSubAuthorityCount(sid)).checked_sub(1)?;
        Some(*GetSidSubAuthority(sid, last.into()))
    }
}

/// Whether Windows drops Cube's input to a process: it reaches only those
/// that may do no more than Cube (UIPI).
fn out_of_reach(pid: i32) -> bool {
    static OWN: OnceLock<Option<u32>> = OnceLock::new();
    let own = *OWN.get_or_init(|| rights(std::process::id() as i32));
    own.zip(rights(pid)).is_some_and(|(own, theirs)| theirs > own)
}

/// UIPI can drop input without setting a Windows error.
fn check_target(pid: i32) -> Result<(), String> {
    if out_of_reach(pid) {
        return Err("input was blocked: the app has more rights than Cube (it may run as administrator), so Cube's input cannot reach it".into());
    }
    Ok(())
}

/// While an app with more rights is in front, Windows drops real input for
/// every other window too, and moves the pointer for nobody (opensky c046877).
fn check_front() -> Result<(), String> {
    if win::foreground().is_some_and(|h| out_of_reach(win::window_pid(h))) {
        return Err("input was blocked: the app in front has more rights than Cube (it may run as administrator), and until another app is in front Windows drops Cube's input for every window".into());
    }
    Ok(())
}

/// The app's window in front, or an error that says why not.
fn ensure_front(pid: i32) -> Result<(), String> {
    check_target(pid)?;
    let previous = win::app_foreground();
    if previous.is_some_and(|h| win::window_pid(h) == pid) {
        return Ok(());
    }
    let h = win::front_of(pid).ok_or_else(|| format!("pid {pid} has no window to type into"))?;
    let activated = win::activate(h)?;
    if win::wait_foreground(previous, |f| win::window_pid(f) == pid) {
        Ok(())
    } else if activated {
        Err("Another window came to the front before Cube could type".into())
    } else {
        check_front()?;
        Err("Windows didn't let Cube bring the app to the front".into())
    }
}

/// Let go of every key in `ups`. After a refused batch, each event goes
/// once more on its own: a key left down reads as held in every app.
fn release(ups: &[INPUT]) -> Result<(), String> {
    let n = send(ups);
    let refused = ups[n..].iter().filter(|e| send(std::slice::from_ref(*e)) != 1).count();
    if refused > 0 {
        return Err(format!("input was blocked: Windows refused {refused} of {} key releases, so a key may still read as held", ups.len()));
    }
    Ok(())
}

/// Press the combo, keep it down `hold` (at least `TAP`, so a game that
/// checks keys once a frame sees it), then let go.
pub fn key_combo(pid: i32, combo: &str, hold: Duration) -> Result<(), String> {
    wait_modifiers_up()?;
    ensure_front(pid)?;
    // Only now is it known what gets the keys.
    let layout = typed_on();
    let (mods, key) = parse_combo(combo, layout)?;
    let events = combo_inputs(mods, key, layout);
    let (downs, ups) = events.split_at(events.len() / 2);
    send_keys(downs)?;
    let since = crate::watch::now();
    cube_frame::input::keep_down(hold.max(TAP), || crate::watch::user_key_since(since) || crate::watch::cancelled_since(since));
    release(ups)?;
    sleep(Duration::from_millis(30));
    Ok(())
}

/// UTF-16 units per SendInput batch, about: long text types fast, and between
/// batches Cube checks that the app is still in front.
const TYPE_CHUNK: usize = 32;

/// One character's events: a Unicode unit down and up (two for a surrogate
/// pair), Return or Tab for a line break or tab, nothing for other controls.
fn char_inputs(c: char, layout: HKL) -> Vec<INPUT> {
    match c {
        '\n' => combo_inputs(0, Key { vk: VK_RETURN.0, extended: false, implied: 0 }, layout),
        '\t' => combo_inputs(0, Key { vk: VK_TAB.0, extended: false, implied: 0 }, layout),
        c if c.is_control() => vec![],
        c => {
            let mut buf = [0u16; 2];
            c.encode_utf16(&mut buf).iter().flat_map(|&u| [kb(0, u, KEYEVENTF_UNICODE), kb(0, u, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP)]).collect()
        }
    }
}

/// The batches `type_text` sends: whole characters, about `TYPE_CHUNK` units each.
fn text_batches(text: &str, layout: HKL) -> Vec<Vec<INPUT>> {
    let mut out = vec![];
    let mut batch: Vec<INPUT> = vec![];
    for c in text.chars() {
        batch.extend(char_inputs(c, layout));
        if batch.len() >= TYPE_CHUNK * 2 {
            out.push(std::mem::take(&mut batch));
        }
    }
    if !batch.is_empty() {
        out.push(batch);
    }
    out
}

/// Whether the input method of `layout` takes characters another program sends
/// for the start of a word: those for Japanese and for Chinese in Taiwan do.
/// Return then only confirms the word and sends nothing (opensky 41c52f9).
fn takes_text(layout: HKL) -> bool {
    matches!(layout.0 as usize & 0xffff, 0x0411 | 0x0404)
}

/// An input method that was on and is off until this is dropped, so also after
/// an error or a stop partway.
struct ImeOff(HWND);

impl ImeOff {
    const GET_OPEN: usize = 5;
    const SET_OPEN: usize = 6;

    /// None: nothing to switch off.
    fn new(layout: HKL) -> Option<Self> {
        if !takes_text(layout) {
            return None;
        }
        let ime = Some(unsafe { ImmGetDefaultIMEWnd(focused()?) }).filter(|h| !h.is_invalid())?;
        if Self::ask(ime, Self::GET_OPEN, 0) == 0 {
            return None;
        }
        Self::ask(ime, Self::SET_OPEN, 0);
        Some(Self(ime))
    }

    /// 0 also when the app hangs: it isn't waited for.
    fn ask(ime: HWND, what: usize, value: isize) -> usize {
        let mut answer = 0;
        unsafe { SendMessageTimeoutW(ime, WM_IME_CONTROL, WPARAM(what), LPARAM(value), SMTO_ABORTIFHUNG, 100, Some(&mut answer)) };
        answer
    }
}

impl Drop for ImeOff {
    fn drop(&mut self) {
        // The app can still be busy with the last characters.
        sleep(Duration::from_millis(100));
        Self::ask(self.0, Self::SET_OPEN, 1);
    }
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
    wait_modifiers_up()?;
    ensure_front(pid)?;
    let layout = typed_on();
    let _plain = ImeOff::new(layout);
    for (i, batch) in text_batches(text, layout).iter().enumerate() {
        if i > 0 && !win::wait_foreground(None, |f| win::window_pid(f) == pid) {
            return Err("another window came to the front; stopped typing partway".into());
        }
        send_keys(batch)?;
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

/// The virtual desktop: left, top, width, height.
fn virtual_desktop() -> (i32, i32, i32, i32) {
    unsafe {
        (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN), GetSystemMetrics(SM_CXVIRTUALSCREEN), GetSystemMetrics(SM_CYVIRTUALSCREEN))
    }
}

/// A pixel as an absolute mouse coordinate. Windows divides the desktop into
/// 65,536 steps and rounds down, so round up to land on the same pixel (lab 59).
fn absolute(v: f64, origin: i32, size: i32) -> i32 {
    let size = size.max(1) as i64;
    let pixel = (v.round() as i64 - origin as i64).clamp(0, size - 1);
    ((pixel * 65536 + size - 1) / size) as i32
}

/// Absolute coordinates over the whole virtual desktop.
fn normalized(x: f64, y: f64) -> (i32, i32) {
    let (vx, vy, vw, vh) = virtual_desktop();
    (absolute(x, vx, vw), absolute(y, vy, vh))
}

fn mouse_input(flags: MOUSE_EVENT_FLAGS, dx: i32, dy: i32, data: i32) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 { mi: MOUSEINPUT { dx, dy, mouseData: data as u32, dwFlags: flags, time: 0, dwExtraInfo: CUBE_MARK } },
    }
}

/// Whether real mouse input at this point arrives.
fn check_point(x: f64, y: f64) -> Result<(), String> {
    check_front()?;
    if let Some(h) = win::root_at(x, y) {
        check_target(win::window_pid(h))?;
    }
    Ok(())
}

fn send_mouse(event: INPUT) -> Result<(), String> {
    if send(&[event]) != 1 {
        return Err("input was blocked: Windows didn't accept the mouse event".into());
    }
    Ok(())
}

fn move_to(x: f64, y: f64) -> Result<(), String> {
    let (nx, ny) = normalized(x, y);
    send_mouse(mouse_input(MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK, nx, ny, 0))?;
    let reached = || -> Result<bool, String> {
        let mut p = POINT::default();
        unsafe { GetCursorPos(&mut p) }.map_err(|e| format!("can't check where the pointer landed: {e}"))?;
        Ok((p.x as f64 - x).abs() <= 1.0 && (p.y as f64 - y).abs() <= 1.0)
    };
    if !reached()? {
        set_position(x, y)?;
        if !reached()? {
            return Err("the pointer couldn't reach that point (an app is confining it)".into());
        }
    }
    Ok(())
}

/// The event that arrives as `button`. With the mouse buttons swapped in
/// Windows' settings, it swaps what a program sends too (opensky 0346302).
/// Posted messages (`post_click`) name the button that arrives.
fn button_event(button: Button, down: bool, swapped: bool) -> MOUSE_EVENT_FLAGS {
    match ((button == Button::Left) != swapped, down) {
        (true, true) => MOUSEEVENTF_LEFTDOWN,
        (true, false) => MOUSEEVENTF_LEFTUP,
        (false, true) => MOUSEEVENTF_RIGHTDOWN,
        (false, false) => MOUSEEVENTF_RIGHTUP,
    }
}

fn press(button: Button, down: bool) -> Result<(), String> {
    let swapped = unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0;
    let event = mouse_input(button_event(button, down, swapped), 0, 0, 0);
    let result = send_mouse(event);
    if !down && result.is_err() {
        send(&[event]); // best effort: don't leave the button held
    }
    result
}

/// The pointer held on the pixel it landed on, so a nudge of the mouse between
/// the move and the press can't take the click elsewhere (opensky 8be06d3).
struct Pin {
    at: POINT,
    /// The confinement before, and ours. None: Windows refused, only `check` guards.
    clip: Option<(RECT, RECT)>,
}

impl Pin {
    /// Right after `move_to(x, y)`.
    fn at(x: f64, y: f64) -> Result<Self, String> {
        let mut at = POINT::default();
        unsafe { GetCursorPos(&mut at) }.map_err(|e| format!("can't check where the pointer is: {e}"))?;
        if (at.x as f64 - x).abs() > 1.0 || (at.y as f64 - y).abs() > 1.0 {
            return Err("the pointer was moved away again at once; nothing was sent".into());
        }
        let ours = RECT { left: at.x, top: at.y, right: at.x + 1, bottom: at.y + 1 };
        let mut before = RECT::default();
        let held = unsafe { GetClipCursor(&mut before).is_ok() && ClipCursor(Some(&ours)).is_ok() };
        Ok(Self { at, clip: held.then_some((before, ours)) })
    }

    /// Call right before a press: the click goes wherever the pointer is.
    fn check(&self) -> Result<(), String> {
        let mut p = POINT::default();
        unsafe { GetCursorPos(&mut p) }.map_err(|e| format!("can't check where the pointer is: {e}"))?;
        if p != self.at {
            return Err("the pointer was moved away just before the press".into());
        }
        Ok(())
    }
}

impl Drop for Pin {
    fn drop(&mut self) {
        let Some((before, ours)) = self.clip else { return };
        let mut now = RECT::default();
        // The click may have made a game confine the pointer itself: leave that.
        if unsafe { GetClipCursor(&mut now) }.is_err() || now != ours {
            return;
        }
        let (x, y, w, h) = virtual_desktop();
        // Not confined reads as the whole desktop: lift ours, so it can't outlive a display change.
        let free = before == RECT { left: x, top: y, right: x + w, bottom: y + h };
        let _ = unsafe { ClipCursor(if free { None } else { Some(&before) }) };
    }
}

struct RestoreDpi(DPI_AWARENESS_CONTEXT);

impl Drop for RestoreDpi {
    fn drop(&mut self) {
        unsafe { SetThreadDpiAwarenessContext(self.0) };
    }
}

/// PostMessage doesn't scale coordinates. Do the hit test in each window's
/// own space, starting from the physical point even for mixed-DPI children.
/// Buttons need client coordinates, wheels need screen coordinates.
fn target_at(pid: i32, x: f64, y: f64) -> Result<(HWND, POINT, POINT), String> {
    check_target(pid)?;
    let root = win::root_at(x, y).filter(|&h| win::window_pid(h) == pid || win::thread_pid(h).1 == pid)
        .ok_or("the target app has no window at that point")?;
    let mut h = root;
    loop {
        let mut screen = POINT { x: x as i32, y: y as i32 };
        let context = unsafe { GetWindowDpiAwarenessContext(h) };
        let _restore;
        if unsafe { GetAwarenessFromDpiAwarenessContext(context) } != DPI_AWARENESS_PER_MONITOR_AWARE {
            if !unsafe { PhysicalToLogicalPointForPerMonitorDPI(Some(h), &mut screen) }.as_bool() {
                return Err("Windows couldn't scale the point for the target window".into());
            }
            let previous = unsafe { SetThreadDpiAwarenessContext(context) };
            if previous.0.is_null() {
                return Err("Windows couldn't use the target window's DPI awareness".into());
            }
            _restore = RestoreDpi(previous);
        }
        let mut p = screen;
        if !unsafe { ScreenToClient(h, &mut p) }.as_bool() {
            return Err("Windows couldn't locate the point in the target window".into());
        }
        let child = unsafe { ChildWindowFromPointEx(h, p, CWP_SKIPINVISIBLE | CWP_SKIPDISABLED | CWP_SKIPTRANSPARENT) };
        if child.is_invalid() || child == h {
            let owner = win::thread_pid(h).1;
            if owner != pid {
                check_target(owner)?;
            }
            return Ok((h, p, screen));
        }
        h = child;
    }
}

fn lparam(p: POINT) -> LPARAM {
    LPARAM((((p.y as u16 as u32) << 16) | p.x as u16 as u32) as isize)
}

fn post(h: HWND, msg: u32, w: usize, p: POINT) -> Result<(), String> {
    unsafe { PostMessageW(Some(h), msg, WPARAM(w), lparam(p)) }.map_err(|e| format!("input was blocked: Windows couldn't post the mouse event: {e}"))
}

/// Tier 2: button messages straight to the app's window under the point.
fn post_click(pid: i32, x: f64, y: f64, button: Button, count: i64) -> Result<(), String> {
    let (h, p, _) = target_at(pid, x, y)?;
    let (down, up, held) = match button {
        Button::Left => (WM_LBUTTONDOWN, WM_LBUTTONUP, MK_LBUTTON),
        Button::Right => (WM_RBUTTONDOWN, WM_RBUTTONUP, MK_RBUTTON),
    };
    post(h, WM_MOUSEMOVE, 0, p)?;
    sleep(Duration::from_millis(20));
    for n in 1..=count.max(1) {
        // A real double click arrives as down, up, double-click, up.
        let msg = if n == 2 && button == Button::Left { WM_LBUTTONDBLCLK } else { down };
        post(h, msg, held, p)?;
        sleep(Duration::from_millis(40));
        if let Err(e) = post(h, up, 0, p) {
            let _ = post(h, up, 0, p);
            return Err(e);
        }
        sleep(Duration::from_millis(60));
    }
    Ok(())
}

/// Click once or twice. `Route::Global` leaves the cursor at the point.
pub fn click(route: Route, x: f64, y: f64, button: Button, count: i64) -> Result<(), String> {
    if let Route::Pid(pid) = route {
        return post_click(pid, x, y, button, count);
    }
    wait_modifiers_up()?;
    check_point(x, y)?;
    move_to(x, y)?;
    let pin = Pin::at(x, y)?;
    sleep(Duration::from_millis(30));
    for n in 1..=count.max(1) {
        if n > 1 {
            sleep(Duration::from_millis(60));
        }
        pin.check().map_err(|e| format!("{e}; {} of {} clicks were sent", n - 1, count.max(1)))?;
        press(button, true)?;
        sleep(Duration::from_millis(40));
        press(button, false)?;
    }
    Ok(())
}

/// Drag in small steps, leaving the cursor at (x2, y2).
/// Real input only: drag-and-drop reads the button state.
pub fn drag(x1: f64, y1: f64, x2: f64, y2: f64) -> Result<(), String> {
    wait_modifiers_up()?;
    check_point(x1, y1)?;
    check_point(x2, y2)?;
    move_to(x1, y1)?;
    let pin = Pin::at(x1, y1)?;
    sleep(Duration::from_millis(40));
    pin.check().map_err(|e| format!("{e}; nothing was dragged"))?;
    press(Button::Left, true)?;
    drop(pin);
    let dragged = cube_frame::input::drag_path((x1, y1), (x2, y2), |_, (x, y)| move_to(x, y));
    dragged.and(press(Button::Left, false))
}

/// Take the real pointer to a global point the way a hand would, before a
/// borrowed action there. Not to be called while borrowing: the hooks tell
/// Cube's events by their mark, and must see yours, which end it.
pub fn glide(x: f64, y: f64) -> Result<(), String> {
    check_point(x, y)?;
    let since = crate::watch::now();
    let yours = || crate::watch::user_input_since(since) || crate::watch::cancelled_since(since);
    // Not `move_to`: an app may confine the pointer short of a point on the
    // way. The action itself checks that it got there.
    cube_frame::glide::run(cursor_location(), (x, y), &crate::screen::displays(), yours, |_, (x, y)| {
        let (nx, ny) = normalized(x, y);
        send_mouse(mouse_input(MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK, nx, ny, 0))
    })
}

/// `glide`, to where the user had the pointer.
pub fn glide_back(x: f64, y: f64) -> Result<(), String> {
    glide(x, y)
}

/// Move the real pointer to a global point (hover). Returns where it was, for `warp`.
pub fn hover(x: f64, y: f64) -> Result<(f64, f64), String> {
    check_point(x, y)?;
    let was = cursor_location();
    if was.0.is_nan() {
        return Err("Windows couldn't read the pointer position".into());
    }
    move_to(x, y)?;
    Ok(was)
}

/// Put the pointer at a global point.
pub fn warp(x: f64, y: f64) {
    if x.is_nan() || y.is_nan() {
        return;
    }
    let _ = set_position(x, y);
}

fn set_position(x: f64, y: f64) -> Result<(), String> {
    // SetCursorPos takes no dwExtraInfo. Keep an outer borrow intact.
    let borrowing = crate::watch::begin_warp();
    let result = unsafe { SetCursorPos(x.round() as i32, y.round() as i32) };
    crate::watch::set_borrowing(borrowing);
    result.map_err(|e| format!("Windows couldn't position the pointer: {e}"))?;
    mark_our_input();
    Ok(())
}

/// One wheel notch (120) for this many pixels the model asks for: a notch
/// scrolls three lines in most apps.
const PIXELS_PER_NOTCH: f64 = 100.0;

/// How long the pointer rests before the wheel turns. Chromium apps can count
/// a wheel event twice when the pointer got there less than about 45 ms
/// before (opensky 4069bb5).
const WHEEL_REST: Duration = Duration::from_millis(100);

/// Scroll at a point. Positive `dy` scrolls content down (wheel toward you).
/// `Route::Global` leaves the cursor there.
pub fn scroll(route: Route, x: f64, y: f64, dy: i32) -> Result<(), String> {
    if dy == 0 {
        return Ok(());
    }
    // Both routes end up in WM_MOUSEWHEEL with a signed 16-bit delta per step.
    const MAX_TOTAL: i64 = 6 * (i16::MAX as i64 / 120 * 120);
    let total = (-(dy as f64) / PIXELS_PER_NOTCH * 120.0).round() as i64;
    let steps = cube_frame::input::scroll_steps(total.clamp(-MAX_TOTAL, MAX_TOTAL), 120);
    let held; // until the last step
    let target = match route {
        Route::Pid(pid) => Some(target_at(pid, x, y)?),
        Route::Global => {
            wait_modifiers_up()?;
            check_point(x, y)?;
            move_to(x, y)?;
            held = Pin::at(x, y)?;
            sleep(WHEEL_REST);
            held.check().map_err(|_| "the pointer was moved away just before the scroll; nothing was sent")?;
            None
        }
    };
    for step in steps {
        if let Some((h, _, screen)) = target {
            post(h, WM_MOUSEWHEEL, (step as u16 as usize) << 16, screen)?;
        } else {
            send_mouse(mouse_input(MOUSEEVENTF_WHEEL, 0, 0, step))?;
        }
        sleep(Duration::from_millis(16));
    }
    Ok(())
}

// ---- user activity ------------------------------------------------------------

static LAST_POST: Mutex<Option<Instant>> = Mutex::new(None);

/// Call after sending input, so our own input isn't mistaken for the user's.
fn mark_our_input() {
    *LAST_POST.lock().unwrap() = Some(Instant::now());
}

/// Seconds since the *user* last touched the mouse or keyboard. The input
/// hooks know exactly once they saw some; before that, and without them, the
/// system's last-input time (which counts Cube's events too) is a lower bound.
pub fn user_idle_secs() -> f64 {
    let mut li = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    let known = unsafe { GetLastInputInfo(&mut li) }.as_bool();
    let system = if known { unsafe { GetTickCount() }.wrapping_sub(li.dwTime) as f64 / 1000.0 } else { 0.0 };
    let ours = LAST_POST.lock().unwrap().map(|t| t.elapsed().as_secs_f64());
    idle_secs(crate::watch::now(), crate::watch::hook_times(), system, ours)
}

/// `hooks`: when they started and the last input of yours they saw (0: none).
/// `system`: seconds since any input, Cube's too. `ours`: since Cube's last.
fn idle_secs(now: u64, hooks: Option<(u64, u64)>, system: f64, ours: Option<f64>) -> f64 {
    let since = |ms: u64| now.saturating_sub(ms) as f64 / 1000.0;
    match hooks {
        Some((_, last)) if last > 0 => since(last),
        // Nothing of yours since they started, whatever Cube sent.
        Some((start, _)) => since(start).max(system),
        // Input newer than Cube's last event is yours; else the latest was Cube's.
        None => match ours {
            Some(ours) if ours <= system + 0.05 => ours.max(system),
            _ => system,
        },
    }
}

/// Wait until the user has been idle for `quiet` seconds, at most `max` seconds.
pub fn wait_for_user_idle(quiet: f64, max: f64) -> bool {
    cube_frame::wait_until(Duration::from_secs_f64(max), Duration::from_millis(100), || {
        user_idle_secs() >= quiet && [VK_LBUTTON, VK_RBUTTON, VK_MBUTTON].iter().all(|k| unsafe { GetAsyncKeyState(k.0 as i32) >= 0 })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_some_input_methods_take_sent_text() {
        let layout = |id: usize| HKL(id as *mut _);
        assert!(takes_text(layout(0x0411_0411)) && takes_text(layout(0x0404_0404)));
        // US, and Chinese in mainland China.
        assert!(!takes_text(layout(0x0409_0409)) && !takes_text(layout(0x0804_0804)));
    }

    /// The layout of the thread that runs the test.
    fn own() -> HKL {
        unsafe { GetKeyboardLayout(0) }
    }

    #[test]
    fn cubes_own_input_is_not_yours_even_before_you_touch_anything() {
        // The hooks started 60 s ago and saw nothing of yours. Cube typed 1 s ago.
        assert_eq!(idle_secs(100_000, Some((40_000, 0)), 1.0, Some(1.0)), 60.0);
        // You left long before that.
        assert_eq!(idle_secs(100_000, Some((40_000, 0)), 300.0, None), 300.0);
        assert_eq!(idle_secs(100_000, Some((40_000, 98_000)), 0.0, Some(0.0)), 2.0);
        // Without the hooks: input after Cube's own is yours.
        assert_eq!(idle_secs(100_000, None, 1.0, Some(5.0)), 1.0);
        assert_eq!(idle_secs(100_000, None, 3.0, Some(3.0)), 3.0);
    }

    #[test]
    fn held_modifiers_count_each_pair_once_and_ignore_the_low_bit() {
        let down = [VK_RSHIFT, VK_LCONTROL, VK_RCONTROL, VK_LMENU, VK_RWIN];
        assert_eq!(held_modifiers(|vk| if down.contains(&vk) { i16::MIN } else { 0 }), ["Shift", "Ctrl", "Alt", "Win"]);
        assert!(held_modifiers(|vk| if matches!(vk.0, 0x15 | 0xb3) { i16::MIN } else { 1 }).is_empty());
    }

    #[test]
    fn swapped_buttons_are_swapped_back() {
        for (button, down, sent) in [
            (Button::Left, true, MOUSEEVENTF_LEFTDOWN),
            (Button::Left, false, MOUSEEVENTF_LEFTUP),
            (Button::Right, true, MOUSEEVENTF_RIGHTDOWN),
            (Button::Right, false, MOUSEEVENTF_RIGHTUP),
        ] {
            assert_eq!(button_event(button, down, false), sent);
            let other = if button == Button::Left { Button::Right } else { Button::Left };
            assert_eq!(button_event(other, down, true), sent);
        }
    }

    #[test]
    fn rights_are_read_and_equal_ones_are_in_reach() {
        let me = std::process::id() as i32;
        // Low (sandboxes), normal, administrator or the system.
        let own = rights(me).expect("a process may read its own");
        assert!((0x1000..=0x4000).contains(&own), "{own:#x}");
        assert!(!out_of_reach(me) && check_target(me).is_ok());
        // No such process (ids are multiples of four): used as before.
        assert_eq!(rights(3), None);
        assert!(!out_of_reach(3));
    }

    #[test]
    fn combos() {
        let (m, k) = parse_combo("cmd+shift+n", own()).unwrap();
        assert_eq!((m, k.vk), (CTRL | SHIFT, b'N' as u16));
        assert_eq!(parse_combo("ctrl+s", own()).unwrap().0, CTRL);
        assert_eq!(parse_combo("Return", own()).unwrap().1.vk, VK_RETURN.0);
        let (_, pd) = parse_combo("pagedown", own()).unwrap();
        assert!(pd.extended && pd.vk == VK_NEXT.0);
        assert_eq!(parse_combo("alt+f4", own()).unwrap(), (ALT, Key { vk: VK_F1.0 + 3, extended: false, implied: 0 }));
        assert_eq!(parse_combo("win+e", own()).unwrap().0, WIN);
        assert!(parse_combo("ctrl", own()).is_err());
        assert!(parse_combo("ctrl+nope", own()).is_err());
    }

    #[test]
    fn combo_events_release_in_reverse() {
        let v = combo_inputs(CTRL | SHIFT, Key { vk: b'S' as u16, extended: false, implied: 0 }, own());
        let keys: Vec<(u16, bool)> = v.iter().map(|i| unsafe { (i.Anonymous.ki.wVk.0, i.Anonymous.ki.dwFlags.contains(KEYEVENTF_KEYUP)) }).collect();
        assert_eq!(keys, [(VK_CONTROL.0, false), (VK_SHIFT.0, false), (b'S' as u16, false), (b'S' as u16, true), (VK_SHIFT.0, true), (VK_CONTROL.0, true)]);
    }

    #[test]
    fn combo_halves_are_presses_then_releases() {
        // key_combo holds between the halves.
        for (mods, key) in [(0, "w"), (SHIFT, "w"), (CTRL | SHIFT | ALT, "s"), (WIN, "e")] {
            let v = combo_inputs(mods, parse_combo(key, own()).unwrap().1, own());
            let (downs, ups) = v.split_at(v.len() / 2);
            assert!(downs.iter().all(|i| unsafe { !i.Anonymous.ki.dwFlags.contains(KEYEVENTF_KEYUP) }));
            assert!(ups.iter().all(|i| unsafe { i.Anonymous.ki.dwFlags.contains(KEYEVENTF_KEYUP) }));
            assert!(releases(downs).iter().zip(ups).all(|(a, b)| unsafe { a.Anonymous.ki.wVk == b.Anonymous.ki.wVk }));
        }
    }

    #[test]
    fn partial_batches_only_release_held_keys() {
        let v = combo_inputs(CTRL | SHIFT, Key { vk: b'S' as u16, extended: false, implied: 0 }, own());
        for (n, count) in [0, 1, 2, 3, 2, 1, 0].into_iter().enumerate() {
            let up = releases(&v[..n]);
            assert_eq!(up.len(), count);
            for (event, down) in up.iter().zip(v[..count].iter().rev()) {
                unsafe {
                    assert!(event.Anonymous.ki.dwFlags.contains(KEYEVENTF_KEYUP));
                    assert_eq!(event.Anonymous.ki.wVk, down.Anonymous.ki.wVk);
                }
            }
        }
        let text = text_batches("ab", own()).concat();
        let up = releases(&text[..3]);
        assert_eq!(up.len(), 1);
        assert_eq!(unsafe { up[0].Anonymous.ki.wScan }, b'b' as u16);
    }

    #[test]
    fn combo_events_carry_scan_codes() {
        // US positions: Ctrl 0x1D, S 0x1F; Left arrow is E0 4B, so extended.
        let v = combo_inputs(CTRL, Key { vk: b'S' as u16, extended: false, implied: 0 }, own());
        let scans: Vec<u16> = v.iter().map(|i| unsafe { i.Anonymous.ki.wScan }).collect();
        assert_eq!(scans, [0x1d, 0x1f, 0x1f, 0x1d]);
        let left = combo_inputs(0, parse_combo("left", own()).unwrap().1, own());
        assert!(left.iter().all(|i| unsafe { i.Anonymous.ki.wScan == 0x4b && i.Anonymous.ki.dwFlags.contains(KEYEVENTF_EXTENDEDKEY) }));
    }

    #[test]
    fn text_pairs_and_newlines() {
        let v = text_batches("a😀\nb", own()).concat();
        // a: 2, emoji: two units × 2, newline: Return down/up, b: 2.
        assert_eq!(v.len(), 2 + 4 + 2 + 2);
        assert!(v.chunks(2).all(|p| unsafe { p[1].Anonymous.ki.dwFlags.contains(KEYEVENTF_KEYUP) }));
    }

    #[test]
    fn batches_never_split_a_character() {
        // 31 letters (62 events), then an emoji (4) straddles the 64-event mark.
        let text = format!("{}😀b", "a".repeat(31));
        let batches = text_batches(&text, own());
        assert_eq!(batches.iter().map(Vec::len).collect::<Vec<_>>(), [66, 2]);
        let long = "x".repeat(200);
        assert!(text_batches(&long, own()).iter().all(|b| b.len() == TYPE_CHUNK * 2 || b.len() == 200 * 2 % (TYPE_CHUNK * 2)));
    }

    #[test]
    fn absolute_coordinates_land_on_their_pixel() {
        for size in [1, 1280, 1366, 1920, 2560, 3440, 3840, 4480, 7680] {
            for origin in [0, -2560] {
                for v in 0..size {
                    let a = absolute((v + origin) as f64, origin, size) as i64;
                    assert!((0..65536).contains(&a));
                    assert_eq!(a * size as i64 / 65536, v as i64, "{v} of {size}");
                }
            }
        }
        // Outside the desktop: its edge (`move_to` then sees the miss).
        assert_eq!(absolute(-5.0, 0, 1920), 0);
        assert_eq!(absolute(5000.0, 0, 1920), absolute(1919.0, 0, 1920));
    }

    #[test]
    fn wheel_lparam_and_words() {
        assert_eq!(lparam(POINT { x: -1, y: 2 }).0, ((2u32 << 16) | 0xffff) as isize);
    }
}
