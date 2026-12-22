//! Listen-only event tap: Esc cancels the agent, any real mouse or keyboard
//! input from the user while the agent works means "you took control", and
//! a double tap of right Option toggles pause (a modifier alone types
//! nothing, so the gesture is harmless to the app in front).
//! Needs Input Monitoring (or Accessibility). Events Cube posts itself are
//! ignored (by source pid, and wholesale while a borrow is in progress).

use std::ffi::c_void;
use std::sync::atomic::{AtomicPtr, AtomicU64, Ordering};

use cube_frame::watch::{borrowing, saw_click, saw_input, saw_key, saw_pause_modifier};
pub use cube_frame::watch::{cancelled, esc_since, now, pause_taps, set_borrowing, user_click_since, user_input_since, user_key_since};
use objc2_core_foundation::CGPoint;

type Ref = *mut c_void;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGEventTapCreate(
        tap: u32,
        place: u32,
        options: u32,
        mask: u64,
        callback: extern "C" fn(Ref, u32, Ref, Ref) -> Ref,
        refcon: Ref,
    ) -> Ref;
    fn CGEventTapEnable(tap: Ref, enable: bool);
    fn CGEventGetIntegerValueField(ev: Ref, field: u32) -> i64;
    fn CGEventGetLocation(ev: Ref) -> CGPoint;
    fn CGEventGetFlags(ev: Ref) -> u64;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFMachPortCreateRunLoopSource(alloc: Ref, port: Ref, order: isize) -> Ref;
    fn CFRunLoopGetCurrent() -> Ref;
    fn CFRunLoopAddSource(rl: Ref, src: Ref, mode: Ref);
    fn CFRunLoopRun();
    static kCFRunLoopCommonModes: Ref;
}

static TAP_START_MS: AtomicU64 = AtomicU64::new(0);
static TAP: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

const LEFT_MOUSE_DOWN: u32 = 1;
const RIGHT_MOUSE_DOWN: u32 = 3;
const KEY_DOWN: u32 = 10;
const FLAGS_CHANGED: u32 = 12;
const RIGHT_OPTION: i64 = 61;
const FLAG_OPTION: u64 = 0x0008_0000;
const ESC: i64 = 53;
const FIELD_KEYCODE: u32 = 9;
const FIELD_SOURCE_PID: u32 = 41;
const TAP_DISABLED_BY_TIMEOUT: u32 = 0xFFFF_FFFE;
const TAP_DISABLED_BY_USER: u32 = 0xFFFF_FFFF;

extern "C" fn on_event(_proxy: Ref, ty: u32, ev: Ref, _refcon: Ref) -> Ref {
    if ty == TAP_DISABLED_BY_TIMEOUT || ty == TAP_DISABLED_BY_USER {
        let tap = TAP.load(Ordering::Relaxed);
        if !tap.is_null() {
            unsafe { CGEventTapEnable(tap, true) };
        }
        return ev;
    }
    let ours = unsafe { CGEventGetIntegerValueField(ev, FIELD_SOURCE_PID) } == std::process::id() as i64;
    if ours || borrowing() {
        return ev;
    }
    match ty {
        FLAGS_CHANGED => {
            // Modifiers alone are not "using the computer".
            let key = unsafe { CGEventGetIntegerValueField(ev, FIELD_KEYCODE) };
            if key == RIGHT_OPTION && unsafe { CGEventGetFlags(ev) } & FLAG_OPTION != 0 {
                saw_pause_modifier();
            }
        }
        KEY_DOWN => saw_key(unsafe { CGEventGetIntegerValueField(ev, FIELD_KEYCODE) } == ESC),
        LEFT_MOUSE_DOWN | RIGHT_MOUSE_DOWN => {
            let p = unsafe { CGEventGetLocation(ev) };
            saw_click(p.x, p.y);
        }
        _ => saw_input(now()),
    }
    ev
}

/// Start the tap on its own thread. Returns false if macOS refused it
/// (no Input Monitoring / Accessibility).
pub fn start() -> bool {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || unsafe {
        // Key down, modifiers, left/right down, move, left/right drag, scroll, other button down and drag.
        let mask: u64 = (1 << KEY_DOWN) | (1 << FLAGS_CHANGED) | (1 << LEFT_MOUSE_DOWN) | (1 << RIGHT_MOUSE_DOWN)
            | (1 << 5) | (1 << 6) | (1 << 7) | (1 << 22) | (1 << 25) | (1 << 27);
        let tap = CGEventTapCreate(1 /* session */, 0 /* head */, 1 /* listen only */, mask, on_event, std::ptr::null_mut());
        if tap.is_null() {
            let _ = tx.send(false);
            return;
        }
        TAP.store(tap, Ordering::Relaxed);
        let src = CFMachPortCreateRunLoopSource(std::ptr::null_mut(), tap, 0);
        CFRunLoopAddSource(CFRunLoopGetCurrent(), src, kCFRunLoopCommonModes);
        CGEventTapEnable(tap, true);
        TAP_START_MS.store(now(), Ordering::Relaxed);
        let _ = tx.send(true);
        CFRunLoopRun();
    });
    rx.recv().unwrap_or(false)
}

/// When the tap started and the last user input it saw, if running.
pub(crate) fn tap_times() -> Option<(u64, u64)> {
    let start = TAP_START_MS.load(Ordering::Relaxed);
    (start != 0).then(|| (start, cube_frame::watch::last_input_ms()))
}
