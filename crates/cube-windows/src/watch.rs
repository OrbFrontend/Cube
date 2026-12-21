//! Low-level keyboard and mouse hooks, listen only: Esc cancels the agent,
//! any real input from the user while the agent works means "you took
//! control", and a double tap of right Ctrl toggles pause (a modifier alone
//! types nothing, so the gesture is harmless to the app in front). Right Alt
//! is AltGr on many layouts, hence Ctrl.
//!
//! Cube's own events carry `CUBE_MARK` and are ignored, and so is everything
//! while a borrow is in progress. Input injected by other programs (remote
//! desktop, accessibility tools) counts as the user's. No permission needed.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_ESCAPE, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_RCONTROL, VK_RMENU, VK_RSHIFT, VK_RWIN};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetMessageW, HC_ACTION, KBDLLHOOKSTRUCT, MSG, MSLLHOOKSTRUCT, SetWindowsHookExW, WH_KEYBOARD_LL, WH_MOUSE_LL,
    WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_MBUTTONDOWN, WM_RBUTTONDOWN, WM_SYSKEYDOWN, WM_SYSKEYUP,
};

use crate::win::CUBE_MARK;

static CANCELLED: AtomicBool = AtomicBool::new(false);
static BORROWING: AtomicBool = AtomicBool::new(false);
static LAST_USER_INPUT_MS: AtomicU64 = AtomicU64::new(0);
static LAST_CLICK_MS: AtomicU64 = AtomicU64::new(0);
static LAST_CLICK_X: AtomicU64 = AtomicU64::new(0);
static LAST_CLICK_Y: AtomicU64 = AtomicU64::new(0);
static LAST_KEY_MS: AtomicU64 = AtomicU64::new(0);
static LAST_ESC_MS: AtomicU64 = AtomicU64::new(0);
/// Right Ctrl went down at (unix millis), for the double tap; and whether it
/// is held now (key repeat sends more downs).
static RCTRL_DOWN_MS: AtomicU64 = AtomicU64::new(0);
static RCTRL_HELD: AtomicBool = AtomicBool::new(false);
static PAUSE_TAPS: AtomicU64 = AtomicU64::new(0);

const DOUBLE_TAP_MS: u64 = 400;
const LLKHF_INJECTED: u32 = 0x10;
const LLMHF_INJECTED: u32 = 0x01;

/// Unix millis: the clock of every `*_since` query.
pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

fn is_modifier(vk: u32) -> bool {
    [VK_LSHIFT, VK_RSHIFT, VK_LCONTROL, VK_RCONTROL, VK_LMENU, VK_RMENU, VK_LWIN, VK_RWIN].iter().any(|k| k.0 as u32 == vk)
        || matches!(vk, 0x10..=0x12) // VK_SHIFT, VK_CONTROL, VK_MENU
}

/// Cube's own event (or a borrow in progress): not the user's.
fn ours(extra: usize, injected: bool) -> bool {
    (injected && extra == CUBE_MARK) || BORROWING.load(Ordering::Relaxed)
}

unsafe extern "system" fn on_key(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let k = unsafe { &*(l.0 as *const KBDLLHOOKSTRUCT) };
        if !ours(k.dwExtraInfo, k.flags.0 & LLKHF_INJECTED != 0) {
            key(w.0 as u32, k.vkCode);
        }
    }
    unsafe { CallNextHookEx(None, code, w, l) }
}

fn key(msg: u32, vk: u32) {
    let down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
    let up = msg == WM_KEYUP || msg == WM_SYSKEYUP;
    let now = now();
    if vk == VK_RCONTROL.0 as u32 {
        if up {
            RCTRL_HELD.store(false, Ordering::Relaxed);
        } else if down && !RCTRL_HELD.swap(true, Ordering::Relaxed) {
            let prev = RCTRL_DOWN_MS.swap(now, Ordering::Relaxed);
            // Two taps close together, with no key or click between them.
            let clean = LAST_KEY_MS.load(Ordering::Relaxed) < prev && LAST_CLICK_MS.load(Ordering::Relaxed) < prev;
            if prev > 0 && now - prev <= DOUBLE_TAP_MS && clean {
                PAUSE_TAPS.fetch_add(1, Ordering::Relaxed);
                RCTRL_DOWN_MS.store(0, Ordering::Relaxed);
            }
        }
        return; // modifiers alone are not "using the computer"
    }
    if is_modifier(vk) || !down {
        return;
    }
    if vk == VK_ESCAPE.0 as u32 {
        CANCELLED.store(true, Ordering::Relaxed);
        LAST_ESC_MS.store(now, Ordering::Relaxed);
    }
    LAST_KEY_MS.store(now, Ordering::Relaxed);
    LAST_USER_INPUT_MS.store(now, Ordering::Relaxed);
}

unsafe extern "system" fn on_mouse(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let m = unsafe { &*(l.0 as *const MSLLHOOKSTRUCT) };
        if !ours(m.dwExtraInfo, m.flags & LLMHF_INJECTED != 0) {
            let now = now();
            let msg = w.0 as u32;
            if msg == WM_LBUTTONDOWN || msg == WM_RBUTTONDOWN || msg == WM_MBUTTONDOWN {
                LAST_CLICK_X.store((m.pt.x as f64).to_bits(), Ordering::Relaxed);
                LAST_CLICK_Y.store((m.pt.y as f64).to_bits(), Ordering::Relaxed);
                LAST_CLICK_MS.store(now, Ordering::Relaxed);
            }
            LAST_USER_INPUT_MS.store(now, Ordering::Relaxed);
        }
    }
    unsafe { CallNextHookEx(None, code, w, l) }
}

static STARTED: OnceLock<bool> = OnceLock::new();

/// Install the hooks on a thread of their own (they run in its message
/// loop). Returns false if Windows refused them. Idempotent.
pub fn start() -> bool {
    *STARTED.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || unsafe {
            let module = GetModuleHandleW(None).ok().map(|m| m.into());
            let kb = SetWindowsHookExW(WH_KEYBOARD_LL, Some(on_key), module, 0);
            let ms = SetWindowsHookExW(WH_MOUSE_LL, Some(on_mouse), module, 0);
            let _ = tx.send(kb.is_ok() && ms.is_ok());
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {}
        });
        rx.recv().unwrap_or(false)
    })
}

/// The user's last input as the hooks saw it, when they run and saw some.
pub(crate) fn last_user_input_ms() -> Option<u64> {
    let ms = LAST_USER_INPUT_MS.load(Ordering::Relaxed);
    (STARTED.get() == Some(&true) && ms > 0).then_some(ms)
}

/// Esc was pressed since the run started.
pub fn cancelled() -> bool {
    CANCELLED.load(Ordering::Relaxed)
}

/// Mark a cursor warp as ours, returning the previous borrow state.
pub(crate) fn begin_warp() -> bool {
    BORROWING.swap(true, Ordering::Relaxed)
}

/// Bracket Cube's own borrowed-cursor actions so they don't count as the user's.
pub fn set_borrowing(on: bool) {
    BORROWING.store(on, Ordering::Relaxed);
}

/// Did the user touch mouse/keyboard after `since_ms` (unix millis)?
pub fn user_input_since(since_ms: u64) -> bool {
    LAST_USER_INPUT_MS.load(Ordering::Relaxed) > since_ms
}

/// Last user click after `since_ms`, as a global point.
pub fn user_click_since(since_ms: u64) -> Option<(f64, f64)> {
    (LAST_CLICK_MS.load(Ordering::Relaxed) > since_ms)
        .then(|| (f64::from_bits(LAST_CLICK_X.load(Ordering::Relaxed)), f64::from_bits(LAST_CLICK_Y.load(Ordering::Relaxed))))
}

/// Did the user press a key after `since_ms`?
pub fn user_key_since(since_ms: u64) -> bool {
    LAST_KEY_MS.load(Ordering::Relaxed) > since_ms
}

/// Was Esc pressed after `since_ms`?
pub fn esc_since(since_ms: u64) -> bool {
    LAST_ESC_MS.load(Ordering::Relaxed) > since_ms
}

/// How many times right Ctrl has been double-tapped (the pause gesture).
pub fn pause_taps() -> u64 {
    PAUSE_TAPS.load(Ordering::Relaxed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn double_tap_of_right_ctrl() {
        let before = pause_taps();
        let rc = VK_RCONTROL.0 as u32;
        key(WM_KEYDOWN, rc);
        key(WM_KEYDOWN, rc); // auto-repeat: not a second tap
        key(WM_KEYUP, rc);
        std::thread::sleep(std::time::Duration::from_millis(5));
        key(WM_KEYDOWN, rc);
        key(WM_KEYUP, rc);
        assert_eq!(pause_taps(), before + 1);
        // Modifiers alone aren't input; Esc is, and cancels.
        let t = now();
        std::thread::sleep(std::time::Duration::from_millis(2));
        key(WM_KEYDOWN, VK_LSHIFT.0 as u32);
        assert!(!user_key_since(t));
        key(WM_KEYDOWN, VK_ESCAPE.0 as u32);
        assert!(esc_since(t) && cancelled() && user_key_since(t));
    }
}
