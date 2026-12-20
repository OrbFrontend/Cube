//! Listen-only event tap: Esc cancels the agent, any real mouse or keyboard
//! input from the user while the agent works means "you took control", and
//! a double tap of right Option toggles pause (a modifier alone types
//! nothing, so the gesture is harmless to the app in front).
//! Needs Input Monitoring (or Accessibility). Events Cube posts itself are
//! ignored (by source pid, and wholesale while a borrow is in progress).

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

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

static CANCELLED: AtomicBool = AtomicBool::new(false);
static BORROWING: AtomicBool = AtomicBool::new(false);
static TAP_START_MS: AtomicU64 = AtomicU64::new(0);
/// Unix millis of the user's last real input seen by the tap (0 = none).
static LAST_USER_INPUT_MS: AtomicU64 = AtomicU64::new(0);
static TAP: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
/// Last real user click: unix millis and global point (f64 bits).
static LAST_CLICK_MS: AtomicU64 = AtomicU64::new(0);
static LAST_CLICK_X: AtomicU64 = AtomicU64::new(0);
static LAST_CLICK_Y: AtomicU64 = AtomicU64::new(0);
static LAST_KEY_MS: AtomicU64 = AtomicU64::new(0);
static LAST_ESC_MS: AtomicU64 = AtomicU64::new(0);
/// Right Option pressed down at (unix millis), for the double tap.
static ROPT_DOWN_MS: AtomicU64 = AtomicU64::new(0);
/// Double taps of right Option seen so far.
static PAUSE_TAPS: AtomicU64 = AtomicU64::new(0);

const LEFT_MOUSE_DOWN: u32 = 1;
const RIGHT_MOUSE_DOWN: u32 = 3;
const KEY_DOWN: u32 = 10;
const FLAGS_CHANGED: u32 = 12;
const RIGHT_OPTION: i64 = 61;
const FLAG_OPTION: u64 = 0x0008_0000;
const DOUBLE_TAP_MS: u64 = 400;
const ESC: i64 = 53;
const FIELD_KEYCODE: u32 = 9;
const FIELD_SOURCE_PID: u32 = 41;
const TAP_DISABLED_BY_TIMEOUT: u32 = 0xFFFF_FFFE;
const TAP_DISABLED_BY_USER: u32 = 0xFFFF_FFFF;

/// Unix millis: the clock of every `*_since` query.
pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

extern "C" fn on_event(_proxy: Ref, ty: u32, ev: Ref, _refcon: Ref) -> Ref {
    if ty == TAP_DISABLED_BY_TIMEOUT || ty == TAP_DISABLED_BY_USER {
        let tap = TAP.load(Ordering::Relaxed);
        if !tap.is_null() {
            unsafe { CGEventTapEnable(tap, true) };
        }
        return ev;
    }
    let ours = unsafe { CGEventGetIntegerValueField(ev, FIELD_SOURCE_PID) } == std::process::id() as i64;
    if ours || BORROWING.load(Ordering::Relaxed) {
        return ev;
    }
    let now = now();
    match ty {
        FLAGS_CHANGED => {
            let key = unsafe { CGEventGetIntegerValueField(ev, FIELD_KEYCODE) };
            let down = unsafe { CGEventGetFlags(ev) } & FLAG_OPTION != 0;
            if key == RIGHT_OPTION && down {
                let prev = ROPT_DOWN_MS.swap(now, Ordering::Relaxed);
                // Two taps close together, with no key or click between them.
                let clean = LAST_KEY_MS.load(Ordering::Relaxed) < prev && LAST_CLICK_MS.load(Ordering::Relaxed) < prev;
                if prev > 0 && now.saturating_sub(prev) <= DOUBLE_TAP_MS && clean {
                    PAUSE_TAPS.fetch_add(1, Ordering::Relaxed);
                    ROPT_DOWN_MS.store(0, Ordering::Relaxed);
                }
            }
            return ev; // modifiers alone are not "using the computer"
        }
        KEY_DOWN => {
            if unsafe { CGEventGetIntegerValueField(ev, FIELD_KEYCODE) } == ESC {
                CANCELLED.store(true, Ordering::Relaxed);
                LAST_ESC_MS.store(now, Ordering::Relaxed);
            }
            LAST_KEY_MS.store(now, Ordering::Relaxed);
        }
        LEFT_MOUSE_DOWN | RIGHT_MOUSE_DOWN => {
            let p = unsafe { CGEventGetLocation(ev) };
            LAST_CLICK_X.store(p.x.to_bits(), Ordering::Relaxed);
            LAST_CLICK_Y.store(p.y.to_bits(), Ordering::Relaxed);
            LAST_CLICK_MS.store(now, Ordering::Relaxed);
        }
        _ => {}
    }
    LAST_USER_INPUT_MS.store(now, Ordering::Relaxed);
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
    (start != 0).then(|| (start, LAST_USER_INPUT_MS.load(Ordering::Relaxed)))
}

/// Esc was pressed since the run started.
pub fn cancelled() -> bool {
    CANCELLED.load(Ordering::Relaxed)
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
    (LAST_CLICK_MS.load(Ordering::Relaxed) > since_ms).then(|| {
        (f64::from_bits(LAST_CLICK_X.load(Ordering::Relaxed)), f64::from_bits(LAST_CLICK_Y.load(Ordering::Relaxed)))
    })
}

/// Did the user press a key after `since_ms`?
pub fn user_key_since(since_ms: u64) -> bool {
    LAST_KEY_MS.load(Ordering::Relaxed) > since_ms
}

/// Was Esc pressed after `since_ms`?
pub fn esc_since(since_ms: u64) -> bool {
    LAST_ESC_MS.load(Ordering::Relaxed) > since_ms
}

/// How many times right Option has been double-tapped (the pause gesture).
pub fn pause_taps() -> u64 {
    PAUSE_TAPS.load(Ordering::Relaxed)
}
