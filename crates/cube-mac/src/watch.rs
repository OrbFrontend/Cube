//! Listen-only event tap: Esc cancels the agent, any real mouse or keyboard
//! input from the user while the agent works means "you took control", and
//! a double tap of right Option toggles pause (a modifier alone types
//! nothing, so the gesture is harmless to the app in front).
//! Needs Input Monitoring (or Accessibility). Events Cube posts itself are
//! ignored (by source pid, and wholesale while a borrow is in progress).

use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicPtr, AtomicU64, Ordering};

use cube_frame::watch::{borrowing, saw_click, saw_input, saw_key, saw_pause_modifier};
pub use cube_frame::watch::{cancelled, cancelled_since, esc_since, now, pause_taps, set_borrowing, user_click_since, user_input_since, user_key_since};
use objc2_core_foundation::{CFMachPort, CFRetained, CFRunLoop, kCFRunLoopCommonModes};
use objc2_core_graphics::{
    CGEvent, CGEventField, CGEventFlags, CGEventTapLocation, CGEventTapOptions, CGEventTapPlacement, CGEventTapProxy, CGEventType,
};

static TAP_START_MS: AtomicU64 = AtomicU64::new(0);
static TAP: AtomicPtr<CFMachPort> = AtomicPtr::new(std::ptr::null_mut());

const RIGHT_OPTION: i64 = 61;
const ESC: i64 = 53;

unsafe extern "C-unwind" fn on_event(_proxy: CGEventTapProxy, ty: CGEventType, event: NonNull<CGEvent>, _refcon: *mut c_void) -> *mut CGEvent {
    if ty == CGEventType::TapDisabledByTimeout || ty == CGEventType::TapDisabledByUserInput {
        // SAFETY: once stored, the tap is never released.
        if let Some(tap) = unsafe { TAP.load(Ordering::Relaxed).as_ref() } {
            CGEvent::tap_enable(tap, true);
        }
        return event.as_ptr();
    }
    // SAFETY: macOS lends the event for as long as this runs.
    let ev = Some(unsafe { event.as_ref() });
    if CGEvent::integer_value_field(ev, CGEventField::EventSourceUnixProcessID) == std::process::id() as i64 || borrowing() {
        return event.as_ptr();
    }
    let key = || CGEvent::integer_value_field(ev, CGEventField::KeyboardEventKeycode);
    match ty {
        // Modifiers alone are not "using the computer".
        CGEventType::FlagsChanged => {
            if key() == RIGHT_OPTION && CGEvent::flags(ev).contains(CGEventFlags::MaskAlternate) {
                saw_pause_modifier();
            }
        }
        CGEventType::KeyDown => saw_key(key() == ESC),
        CGEventType::LeftMouseDown | CGEventType::RightMouseDown => {
            let p = CGEvent::location(ev);
            saw_click(p.x, p.y);
        }
        _ => saw_input(now()),
    }
    event.as_ptr()
}

/// Start the tap on its own thread. Returns false if macOS refused it
/// (no Input Monitoring / Accessibility).
pub fn start() -> bool {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || unsafe {
        use CGEventType as T;
        let seen = [T::KeyDown, T::FlagsChanged, T::LeftMouseDown, T::RightMouseDown, T::MouseMoved, T::LeftMouseDragged, T::RightMouseDragged, T::ScrollWheel, T::OtherMouseDown, T::OtherMouseDragged];
        let mask = seen.iter().fold(0, |m, t| m | 1 << t.0);
        let (at, first, listen) = (CGEventTapLocation::SessionEventTap, CGEventTapPlacement::HeadInsertEventTap, CGEventTapOptions::ListenOnly);
        let Some(tap) = CGEvent::tap_create(at, first, listen, mask, Some(on_event), std::ptr::null_mut()) else {
            let _ = tx.send(false);
            return;
        };
        let source = CFMachPort::new_run_loop_source(None, Some(&tap), 0);
        let tap = CFRetained::into_raw(tap);
        TAP.store(tap.as_ptr(), Ordering::Relaxed);
        if let Some(here) = CFRunLoop::current() {
            here.add_source(source.as_deref(), kCFRunLoopCommonModes);
        }
        CGEvent::tap_enable(tap.as_ref(), true);
        TAP_START_MS.store(now(), Ordering::Relaxed);
        let _ = tx.send(true);
        CFRunLoop::run();
    });
    rx.recv().unwrap_or(false)
}

/// When the tap started and the last user input it saw, if running.
pub(crate) fn tap_times() -> Option<(u64, u64)> {
    let start = TAP_START_MS.load(Ordering::Relaxed);
    (start != 0).then(|| (start, cube_frame::watch::last_input_ms()))
}
