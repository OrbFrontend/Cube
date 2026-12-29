//! Session state that decides whether Cube may look at the screen at all:
//! screen locked or asleep, secure input (a password field has the
//! keyboard), and the permissions Cube needs.

use std::process::{Command, Stdio};

use objc2_core_foundation::{CFBoolean, CFString, CFType};
use objc2_core_graphics::{CGMainDisplayID, CGPreflightListenEventAccess, CGPreflightScreenCaptureAccess, CGSessionCopyCurrentDictionary};

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGDisplayIsAsleep(display: u32) -> u32;
}

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn IsSecureEventInputEnabled() -> u8;
}

/// A boolean from the login session dictionary; None if the key is absent.
fn session_flag(key: &str) -> Option<bool> {
    let dict = CGSessionCopyCurrentDictionary()?;
    // SAFETY: its keys are text.
    let dict = unsafe { dict.cast_unchecked::<CFString, CFType>() };
    dict.get(&CFString::from_str(key))?.downcast_ref::<CFBoolean>().map(|b| b.as_bool())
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
    CGPreflightScreenCaptureAccess()
}

/// Input Monitoring granted (needed by the event tap).
pub fn can_listen_to_input() -> bool {
    CGPreflightListenEventAccess()
}

/// None: macOS capture needs no extra grant beyond Screen Recording.
/// (On Linux: the command that lets KWin hand Cube window screenshots.)
pub fn capture_fix() -> Option<String> {
    None
}

/// The process that started Cube. None: it is gone, or was the system itself.
pub fn parent_pid() -> Option<i32> {
    i32::try_from(std::os::unix::process::parent_id()).ok().filter(|p| *p > 1)
}

/// Whether Cube was started in a terminal, wherever its input and output go.
fn in_a_terminal() -> bool {
    std::fs::File::open("/dev/tty").is_ok()
}

/// The terminal Cube runs in: on macOS, the app in front when Cube starts
/// (the process tree doesn't lead to it through launchd).
/// A Cube restarted by an update gets it in `TERMINAL`: another app may be in
/// front by then. One that no terminal started (an app did, or a login item)
/// can't take the app in front for its own: there it is what started Cube.
pub fn terminal_pid() -> Option<i32> {
    let me = std::process::id() as i32;
    let told = std::env::var(TERMINAL).ok().and_then(|p| p.parse().ok());
    let windows = crate::screen::windows();
    let usable = |p: &i32| *p > 0 && *p != me && windows.iter().any(|w| w.pid == *p);
    told.filter(usable).or_else(|| if in_a_terminal() { crate::ax::frontmost_pid().ok().filter(usable) } else { parent_pid() })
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
