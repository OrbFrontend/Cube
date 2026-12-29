//! Session state that decides whether Cube may look at the screen at all:
//! locked, another desktop in front (UAC's secure desktop, sign-in), a
//! password field or a protected prompt in front; and the checks behind
//! `cube setup`. Windows asks for no permission to capture or to hook input.

use std::ffi::c_void;

use windows::Win32::System::RemoteDesktop::{
    WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTS_INFO_CLASS, WTSFreeMemory, WTSINFOEXW, WTSQuerySessionInformationW,
};
use windows::Win32::System::StationsAndDesktops::{CloseDesktop, DESKTOP_ACCESS_FLAGS, DESKTOP_CONTROL_FLAGS, GetUserObjectInformationW, OpenInputDesktop, UOI_NAME};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Console::{GetConsoleWindow, ReadConsoleW, WriteConsoleW};
use windows::Win32::UI::WindowsAndMessaging::{GA_ROOTOWNER, GetAncestor};
use windows::core::PWSTR;

use crate::{ax, screen, win};

/// WTSSessionInfoEx; its level-1 SessionFlags say locked (0) or unlocked (1).
const WTS_SESSION_INFO_EX: WTS_INFO_CLASS = WTS_INFO_CLASS(25);
const WTS_SESSIONSTATE_LOCK: i32 = 0;
const DESKTOP_READOBJECTS: u32 = 0x0001;

/// The desktop that gets input: "Default" while you work; "Winlogon" for the
/// lock screen, sign-in and UAC's secure prompt. Opening it at all fails
/// with access denied while the secure desktop is up.
fn input_desktop() -> Option<String> {
    unsafe {
        let d = OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_ACCESS_FLAGS(DESKTOP_READOBJECTS)).ok()?;
        let mut buf = [0u16; 64];
        let mut needed = 0u32;
        let ok = GetUserObjectInformationW(HANDLE(d.0), UOI_NAME, Some(buf.as_mut_ptr() as *mut c_void), (buf.len() * 2) as u32, Some(&mut needed)).is_ok();
        let _ = CloseDesktop(d);
        ok.then(|| win::text_in(&buf))
    }
}

fn session_locked() -> bool {
    unsafe {
        let mut p = PWSTR::null();
        let mut len = 0u32;
        if WTSQuerySessionInformationW(Some(WTS_CURRENT_SERVER_HANDLE), WTS_CURRENT_SESSION, WTS_SESSION_INFO_EX, &mut p, &mut len).is_err() || p.is_null() {
            return false;
        }
        let info = &*(p.0 as *const WTSINFOEXW);
        let locked = info.Level == 1 && info.Data.WTSInfoExLevel1.SessionFlags == WTS_SESSIONSTATE_LOCK;
        WTSFreeMemory(p.0 as *mut c_void);
        locked
    }
}

/// The screen is locked, or another desktop has it (UAC, sign-in).
pub fn screen_unavailable() -> Option<&'static str> {
    if session_locked() {
        return Some("Screen locked");
    }
    match input_desktop() {
        Some(name) if name.eq_ignore_ascii_case("Default") => None,
        _ => Some("A secure desktop is in front (lock screen, sign-in or an administrator prompt)"),
    }
}

/// A password field has the keyboard, or a consent/credential prompt is in front.
pub fn secure_input() -> bool {
    if ax::focused_is_password() {
        return true;
    }
    win::foreground().is_some_and(|h| screen::is_protected(win::window_pid(h)))
}

/// Windows asks for no grant to capture the screen.
pub fn can_record_screen() -> bool {
    true
}

/// Low-level input hooks need no grant either.
pub fn can_listen_to_input() -> bool {
    true
}

/// Nothing on Windows waits on a dialog for long.
pub fn cancel_waits() {}

/// Nothing: a command's job ends with it, detached processes too.
pub fn left_running() -> Vec<String> {
    vec![]
}

pub fn leave_running() {}

/// Post a desktop notification without waiting for it.
pub fn notify(title: &str, text: &str) {
    let title = title.to_string();
    let text: String = text.chars().take(200).collect();
    std::thread::spawn(move || {
        // COM for as long as Cube runs. This thread would only share another's,
        // and Cube crashed when that one ended while a notification was sent.
        static COM: std::sync::Once = std::sync::Once::new();
        COM.call_once(|| _ = unsafe { windows::Win32::System::Com::CoIncrementMTAUsage() });
        let _ = notify_rust::Notification::new().summary(&title).body(&text).appname("Cube").show();
    });
}

/// None: nothing to grant for capture on Windows.
pub fn capture_fix() -> Option<String> {
    None
}

/// The process that started Cube. None: it is gone.
pub fn parent_pid() -> Option<i32> {
    let (me, procs) = (std::process::id() as i32, win::processes());
    let parent = procs.iter().find(|p| p.0 == me)?.1;
    procs.iter().any(|p| p.0 == parent).then_some(parent).filter(|p| *p > 0)
}

/// The terminal Cube runs in: the window that owns this console (Windows
/// Terminal parents its pseudo-console window to its own), else the nearest
/// ancestor process with an app window.
pub fn terminal_pid() -> Option<i32> {
    let console = unsafe { GetConsoleWindow() };
    if !console.is_invalid() {
        let owner = unsafe { GetAncestor(console, GA_ROOTOWNER) };
        let pid = win::window_pid(if owner.is_invalid() { console } else { owner });
        if win::front_of(pid).is_some() {
            return Some(pid);
        }
    }
    let procs = win::processes();
    let mut pid = std::process::id() as i32;
    for _ in 0..16 {
        pid = procs.iter().find(|p| p.0 == pid).map(|p| p.1).filter(|&p| p > 0)?;
        if win::front_of(pid).is_some() {
            return Some(pid);
        }
    }
    None
}

/// Ask on the console, whatever stdin and stdout are redirected to, and read
/// one line. In UTF-16: files opened on `CONOUT$` and `CONIN$` use the
/// console's code page (437 on a US system), which garbles the prompt and
/// makes an accented answer invalid UTF-8.
pub fn console_line(prompt: &str) -> std::io::Result<String> {
    use std::os::windows::io::AsRawHandle;
    let open = |name: &str| std::fs::OpenOptions::new().read(true).write(true).open(name);
    let (input, output) = (open("CONIN$")?, open("CONOUT$")?);
    let (hin, hout) = (HANDLE(input.as_raw_handle()), HANDLE(output.as_raw_handle()));
    // Long prompts (a whole script) go in parts: one write has a size limit.
    for part in prompt.encode_utf16().collect::<Vec<u16>>().chunks(4096) {
        unsafe { WriteConsoleW(hout, part, None, None) }?;
    }
    let mut line: Vec<u16> = vec![];
    while !line.contains(&(b'\n' as u16)) {
        let mut buf = [0u16; 512];
        let mut n = 0u32;
        unsafe { ReadConsoleW(hin, buf.as_mut_ptr() as *mut c_void, buf.len() as u32, &mut n, None) }?;
        if n == 0 {
            break;
        }
        line.extend(&buf[..n as usize]);
    }
    Ok(String::from_utf16_lossy(&line).trim().to_string())
}

/// What `cube setup` checks: (ok, what, how to fix).
pub fn setup() -> Vec<(bool, String, String)> {
    let check = |ok: bool, what: String, fix: &str| (ok, what, if ok { String::new() } else { fix.to_string() });
    let ua = ax::is_trusted();
    let ds = screen::displays();
    let cap = ds.first().is_some_and(|d| screen::capture_display(d, &[], 320).is_ok());
    let hooks = crate::watch::start();
    let ocr = windows::Media::Ocr::OcrEngine::TryCreateFromUserProfileLanguages().is_ok();
    let shell = crate::shell::check(false);
    let sandbox = crate::shell::check(true);
    let mut out = vec![
        check(ua, "UI Automation: read and operate app controls".into(), "UI Automation didn't start: COM is unavailable to this process."),
        check(cap, format!("Screen capture: {} display{}", ds.len(), if ds.len() == 1 { "" } else { "s" }), "Screen capture failed: is the session remote and minimized?"),
        check(hooks, "Input hooks: detect takeover, Esc and the pause gesture".into(), "Windows refused the low-level input hooks."),
        check(ocr, "Text recognition: Windows OCR".into(), "Add a language with OCR support in Settings › Time & language › Language & region."),
        (shell.is_ok(), "Shell commands: Windows PowerShell".into(), shell.err().unwrap_or_default()),
        (sandbox.is_ok(), "Shell sandbox: limit which files commands change".into(), sandbox.err().unwrap_or_default()),
    ];
    if screen_unavailable().is_some() {
        out.push((false, "Desktop in front".into(), "Unlock the screen, then run cube setup again.".into()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Console::{INPUT_RECORD, INPUT_RECORD_0, KEY_EVENT, KEY_EVENT_RECORD, KEY_EVENT_RECORD_0, WriteConsoleInputW};

    /// Types a line into this process's console, then reads it as an answer.
    #[test]
    #[ignore = "needs a console of its own"]
    fn console_answers_keep_their_accents() {
        use std::os::windows::io::AsRawHandle;
        let con = std::fs::OpenOptions::new().read(true).write(true).open("CONIN$").unwrap();
        let keys: Vec<INPUT_RECORD> = "Grüße, café 日本\r"
            .encode_utf16()
            .map(|u| INPUT_RECORD {
                EventType: KEY_EVENT as u16,
                Event: INPUT_RECORD_0 {
                    KeyEvent: KEY_EVENT_RECORD { bKeyDown: true.into(), wRepeatCount: 1, uChar: KEY_EVENT_RECORD_0 { UnicodeChar: u }, ..Default::default() },
                },
            })
            .collect();
        let mut n = 0u32;
        unsafe { WriteConsoleInputW(HANDLE(con.as_raw_handle()), &keys, &mut n) }.unwrap();
        assert_eq!(console_line("\nproceed · yes? ").unwrap(), "Grüße, café 日本");
    }
}
