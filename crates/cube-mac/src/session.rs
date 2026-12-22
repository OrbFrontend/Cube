//! Session state that decides whether Cube may look at the screen at all:
//! screen locked or asleep, secure input (a password field has the
//! keyboard), and the permissions Cube needs.

use std::ffi::c_void;
use std::process::{Command, Stdio};

use objc2_core_foundation::{CFBoolean, CFString, CFType};

type Ref = *const c_void;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFDictionaryGetValue(d: Ref, k: Ref) -> Ref;
    fn CFRelease(cf: Ref);
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGSessionCopyCurrentDictionary() -> Ref;
    fn CGMainDisplayID() -> u32;
    fn CGDisplayIsAsleep(display: u32) -> u32;
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGPreflightListenEventAccess() -> bool;
}

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn IsSecureEventInputEnabled() -> u8;
}

/// A boolean from the login session dictionary; None if the key is absent.
fn session_flag(key: &str) -> Option<bool> {
    unsafe {
        let dict = CGSessionCopyCurrentDictionary();
        if dict.is_null() {
            return None;
        }
        let k = CFString::from_str(key);
        let v = CFDictionaryGetValue(dict, (&*k as *const CFString).cast());
        let out = v.cast::<CFType>().as_ref().and_then(|v| v.downcast_ref::<CFBoolean>()).map(|b| b.as_bool());
        CFRelease(dict);
        out
    }
}

/// The screen is locked, the display sleeps, or another user has the console.
pub fn screen_unavailable() -> Option<&'static str> {
    if session_flag("CGSSessionScreenIsLocked") == Some(true) {
        return Some("Screen locked");
    }
    if session_flag("kCGSSessionOnConsoleKey") == Some(false) {
        return Some("Another user has the screen");
    }
    if unsafe { CGDisplayIsAsleep(CGMainDisplayID()) } != 0 {
        return Some("Display asleep");
    }
    None
}

/// Some app turned on secure input: normally a password field has the
/// keyboard (or a terminal's Secure Keyboard Entry is on).
pub fn secure_input() -> bool {
    unsafe { IsSecureEventInputEnabled() != 0 }
}

/// Screen Recording granted to the responsible process (the terminal).
pub fn can_record_screen() -> bool {
    unsafe { CGPreflightScreenCaptureAccess() }
}

/// Input Monitoring granted (needed by the event tap).
pub fn can_listen_to_input() -> bool {
    unsafe { CGPreflightListenEventAccess() }
}

/// None: macOS capture needs no extra grant beyond Screen Recording.
/// (On Linux: the command that lets KWin hand Cube window screenshots.)
pub fn capture_fix() -> Option<String> {
    None
}

/// The terminal Cube runs in: on macOS, the app in front when Cube starts
/// (the process tree doesn't lead to it through launchd).
/// A Cube restarted by an update gets it in `TERMINAL`: another app may be in
/// front by then.
pub fn terminal_pid() -> Option<i32> {
    let me = std::process::id() as i32;
    let told = std::env::var(TERMINAL).ok().and_then(|p| p.parse().ok());
    let windows = crate::screen::windows();
    let usable = |p: &i32| *p > 0 && *p != me && windows.iter().any(|w| w.pid == *p);
    told.filter(usable).or_else(|| crate::ax::frontmost_pid().ok().filter(usable))
}

/// The variable that tells a restarted Cube its terminal's process id.
pub const TERMINAL: &str = "CUBE_TERMINAL_PID";

/// Nothing on macOS waits on a dialog for long.
pub fn cancel_waits() {}

pub use crate::left::{leave as leave_running, running as left_running};

/// Post a desktop notification. The title and text go in argv, never in the script.
pub fn notify(title: &str, text: &str) {
    let text: String = text.chars().take(200).collect();
    let _ = Command::new("/usr/bin/osascript")
        .args(["-e", "on run argv", "-e", "display notification (item 2 of argv) with title (item 1 of argv)", "-e", "end run", title, &text])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}
