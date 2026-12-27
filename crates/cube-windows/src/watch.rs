//! Low-level keyboard and mouse hooks, listen only: Esc cancels the agent,
//! any real input from the user while the agent works means "you took
//! control", and a double tap of right Ctrl toggles pause (a modifier alone
//! types nothing, so the gesture is harmless to the app in front). Right Alt
//! is AltGr on many layouts, hence Ctrl.
//!
//! Cube's own events carry `CUBE_MARK` and are ignored, and so is everything
//! while a borrow is in progress. Input injected by other programs (remote
//! desktop, accessibility tools) counts as the user's. No permission needed.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

use cube_frame::watch::{borrowing, last_input_ms, saw_click, saw_input, saw_key, saw_pause_modifier};
pub(crate) use cube_frame::watch::begin_warp;
pub use cube_frame::watch::{cancelled, cancelled_since, esc_since, now, pause_taps, set_borrowing, user_click_since, user_input_since, user_key_since};
use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_ESCAPE, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_RCONTROL, VK_RMENU, VK_RSHIFT, VK_RWIN};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetMessageW, HC_ACTION, KBDLLHOOKSTRUCT, MSG, MSLLHOOKSTRUCT, SetWindowsHookExW, WH_KEYBOARD_LL, WH_MOUSE_LL,
    WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_MBUTTONDOWN, WM_RBUTTONDOWN, WM_SYSKEYDOWN, WM_SYSKEYUP,
};

use crate::win::CUBE_MARK;

/// Right Ctrl, whose double tap pauses, is held now (key repeat sends more downs).
static RCTRL_HELD: AtomicBool = AtomicBool::new(false);

const LLKHF_INJECTED: u32 = 0x10;
const LLMHF_INJECTED: u32 = 0x01;

fn is_modifier(vk: u32) -> bool {
    [VK_LSHIFT, VK_RSHIFT, VK_LCONTROL, VK_RCONTROL, VK_LMENU, VK_RMENU, VK_LWIN, VK_RWIN].iter().any(|k| k.0 as u32 == vk)
        || matches!(vk, 0x10..=0x12) // VK_SHIFT, VK_CONTROL, VK_MENU
}

/// Cube's own event (or a borrow in progress): not the user's.
fn ours(extra: usize, injected: bool) -> bool {
    (injected && extra == CUBE_MARK) || borrowing()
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
    if vk == VK_RCONTROL.0 as u32 {
        if up {
            RCTRL_HELD.store(false, Ordering::Relaxed);
        } else if down && !RCTRL_HELD.swap(true, Ordering::Relaxed) {
            saw_pause_modifier();
        }
        return; // modifiers alone are not "using the computer"
    }
    if down && !is_modifier(vk) {
        saw_key(vk == VK_ESCAPE.0 as u32);
    }
}

unsafe extern "system" fn on_mouse(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let m = unsafe { &*(l.0 as *const MSLLHOOKSTRUCT) };
        if !ours(m.dwExtraInfo, m.flags & LLMHF_INJECTED != 0) {
            if matches!(w.0 as u32, WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN) {
                saw_click(m.pt.x as f64, m.pt.y as f64);
            } else {
                saw_input(now());
            }
        }
    }
    unsafe { CallNextHookEx(None, code, w, l) }
}

/// When the hooks were installed, if Windows took them.
static STARTED: OnceLock<Option<u64>> = OnceLock::new();

/// Install the hooks on a thread of their own (they run in its message
/// loop). Returns false if Windows refused them. Idempotent.
pub fn start() -> bool {
    STARTED.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || unsafe {
            let module = GetModuleHandleW(None).ok().map(|m| m.into());
            let kb = SetWindowsHookExW(WH_KEYBOARD_LL, Some(on_key), module, 0);
            let ms = SetWindowsHookExW(WH_MOUSE_LL, Some(on_mouse), module, 0);
            let _ = tx.send(kb.is_ok() && ms.is_ok());
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {}
        });
        rx.recv().unwrap_or(false).then(now)
    }).is_some()
}

/// When the hooks started and the last user input they saw (0: none yet), if
/// they run.
pub(crate) fn hook_times() -> Option<(u64, u64)> {
    STARTED.get().copied().flatten().map(|start| (start, last_input_ms()))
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
