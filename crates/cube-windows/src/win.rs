//! Win32 helpers shared by the modules: top-level windows in z-order, their
//! process and frame, process names and parents, and bringing a window to
//! the front despite the foreground lock.

use std::ffi::c_void;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use cube_frame::Rect;
use windows::Win32::Foundation::{HWND, LPARAM, MAX_PATH, POINT, RECT};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS};
use windows::Win32::System::Threading::{
    AttachThreadInput, GetCurrentThreadId, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    ASFW_ANY, AllowSetForegroundWindow, BringWindowToTop, EnumChildWindows, EnumWindows, GA_ROOT, GW_OWNER, GWL_EXSTYLE, GetAncestor, GetClassNameW, GetForegroundWindow,
    GetWindow, GetWindowLongW, GetWindowRect, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow,
    IsWindowVisible, SW_RESTORE, SetForegroundWindow, ShowWindow, WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WindowFromPoint,
};
use windows::core::{BOOL, Owned, PCWSTR, PWSTR};

/// `dwExtraInfo` on every input event Cube sends, so the input hooks can tell
/// Cube's events from the user's ("CUBE" in hex speak).
pub(crate) const CUBE_MARK: usize = 0xC0BE_C0BE;

pub(crate) fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Window handles fit in 32 bits (Windows keeps them so for 32/64-bit
/// interop), which is what Cube's window ids are.
pub(crate) fn hwnd(id: u32) -> HWND {
    HWND(id as usize as *mut c_void)
}

pub(crate) fn id_of(h: HWND) -> u32 {
    h.0 as usize as u32
}

/// The text in a buffer, up to its first 0.
pub(crate) fn text_in(buf: &[u16]) -> String {
    String::from_utf16_lossy(buf.split(|&c| c == 0).next().unwrap_or_default())
}

pub(crate) fn thread_pid(h: HWND) -> (u32, i32) {
    let mut pid = 0u32;
    let tid = unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
    (tid, pid as i32)
}

pub(crate) fn class_of(h: HWND) -> String {
    let mut buf = [0u16; 256];
    let n = unsafe { GetClassNameW(h, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

pub(crate) fn title_of(h: HWND) -> Option<String> {
    let len = unsafe { GetWindowTextLengthW(h) };
    if len <= 0 {
        return None;
    }
    let mut buf = vec![0u16; len as usize + 1];
    let n = unsafe { GetWindowTextW(h, &mut buf) };
    Some(String::from_utf16_lossy(&buf[..n.max(0) as usize])).filter(|t| !t.is_empty())
}

/// The process behind a top-level window. Store (UWP) apps sit in an
/// ApplicationFrameHost frame; their own process owns the CoreWindow inside.
pub(crate) fn window_pid(h: HWND) -> i32 {
    let (_, pid) = thread_pid(h);
    if class_of(h) != "ApplicationFrameWindow" {
        return pid;
    }
    struct Find {
        host: i32,
        found: i32,
    }
    unsafe extern "system" fn child(c: HWND, l: LPARAM) -> BOOL {
        let f = unsafe { &mut *(l.0 as *mut Find) };
        let (_, p) = thread_pid(c);
        if p != f.host && class_of(c) == "Windows.UI.Core.CoreWindow" {
            f.found = p;
            return BOOL(0);
        }
        BOOL(1)
    }
    let mut f = Find { host: pid, found: 0 };
    let _ = unsafe { EnumChildWindows(Some(h), Some(child), LPARAM(&mut f as *mut Find as isize)) };
    if f.found > 0 { f.found } else { pid }
}

/// The visible frame (without the invisible resize borders), physical pixels.
pub(crate) fn frame_of(h: HWND) -> Option<Rect> {
    let mut r = RECT::default();
    let dwm = unsafe { DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut RECT as *mut c_void, size_of::<RECT>() as u32) };
    if dwm.is_err() && unsafe { GetWindowRect(h, &mut r) }.is_err() {
        return None;
    }
    Some(rect(r))
}

pub(crate) fn rect(r: RECT) -> Rect {
    Rect { x: r.left as f64, y: r.top as f64, w: (r.right - r.left) as f64, h: (r.bottom - r.top) as f64 }
}

fn cloaked(h: HWND) -> bool {
    let mut c = 0u32;
    unsafe { DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut c as *mut u32 as *mut c_void, 4) }.is_ok() && c != 0
}

/// A window a person would call an app window: visible, not cloaked (other
/// virtual desktops, suspended Store apps), not a tool window or an owned
/// popup, not minimized, and of some size. Nor one that can't take focus: a
/// desktop pet, on top of everything, which toolkits mark as an app window.
fn is_app_window(h: HWND) -> bool {
    unsafe {
        if !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() || cloaked(h) {
            return false;
        }
        let ex = GetWindowLongW(h, GWL_EXSTYLE) as u32;
        let app = ex & WS_EX_APPWINDOW.0 != 0;
        if ex & WS_EX_NOACTIVATE.0 != 0 || !app && ex & WS_EX_TOOLWINDOW.0 != 0 {
            return false;
        }
        if !app && GetWindow(h, GW_OWNER).is_ok_and(|o| !o.is_invalid()) && !is_dialog(h) {
            return false;
        }
    }
    // The desktop and the taskbar are part of the screen, not windows to work in.
    !matches!(class_of(h).as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd")
        && frame_of(h).is_some_and(|r| r.w >= 40.0 && r.h >= 40.0)
}

/// Owned windows are popups, except dialogs (#32770: Save As, message boxes),
/// which are where the work is while they're up.
fn is_dialog(h: HWND) -> bool {
    class_of(h) == "#32770"
}

/// App windows, front to back (EnumWindows walks the z-order top down).
pub(crate) fn top_windows() -> Vec<HWND> {
    unsafe extern "system" fn each(h: HWND, l: LPARAM) -> BOOL {
        let out = unsafe { &mut *(l.0 as *mut Vec<HWND>) };
        if is_app_window(h) {
            out.push(h);
        }
        BOOL(1)
    }
    let mut out: Vec<HWND> = Vec::new();
    let _ = unsafe { EnumWindows(Some(each), LPARAM(&mut out as *mut Vec<HWND> as isize)) };
    // EnumWindows leaves out the shell's flyouts ("How do you want to open
    // this file?"), which are where the work is while one is in front.
    if let Some(f) = foreground().filter(|&f| class_of(f) == "Shell_Flyout" && !out.contains(&f) && is_app_window(f)) {
        out.insert(0, f);
    }
    out
}

pub(crate) fn foreground() -> Option<HWND> {
    let h = unsafe { GetForegroundWindow() };
    (!h.is_invalid()).then_some(h)
}

/// The taskbar's windows, with those that open for the icons that don't fit on
/// it, on Windows 10 and 11 (opensky eb57636).
const TASKBAR: [&str; 4] = ["Shell_TrayWnd", "Shell_SecondaryTrayWnd", "NotifyIconOverflowWindow", "TopLevelWindowForOverflowXamlIsland"];

pub(crate) fn app_foreground() -> Option<HWND> {
    foreground().filter(|&h| !TASKBAR.contains(&class_of(h).as_str()))
}

/// Whether the shell itself is in front: the desktop, the taskbar or the
/// Alt+Tab switcher. They are `explorer.exe`, as File Explorer's windows are.
pub(crate) fn shell_in_front(pid: i32) -> bool {
    const SHELL: [&str; 5] = ["Progman", "WorkerW", "XamlExplorerHostIslandWindow", "MultitaskingViewFrame", "ForegroundStaging"];
    foreground().is_some_and(|h| {
        let class = class_of(h);
        window_pid(h) == pid && (SHELL.contains(&class.as_str()) || TASKBAR.contains(&class.as_str()))
    })
}

/// During activation the old window, the taskbar or no window may briefly
/// be in front. Stop if a different app takes over.
pub(crate) fn wait_foreground(previous: Option<HWND>, target: impl Fn(HWND) -> bool) -> bool {
    let start = Instant::now();
    loop {
        if let Some(h) = app_foreground() {
            if target(h) {
                return true;
            }
            if Some(h) != previous {
                return false;
            }
        }
        if start.elapsed() >= Duration::from_millis(400) {
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The top-level window at a screen point (whatever is on top, any process).
pub(crate) fn root_at(x: f64, y: f64) -> Option<HWND> {
    let (x, y) = cube_frame::pixel(x, y);
    let h = unsafe { WindowFromPoint(POINT { x, y }) };
    if h.is_invalid() {
        return None;
    }
    let root = unsafe { GetAncestor(h, GA_ROOT) };
    Some(if root.is_invalid() { h } else { root })
}

pub(crate) fn is_window(h: HWND) -> bool {
    unsafe { IsWindow(Some(h)).as_bool() }
}

/// Full path of a process's executable.
pub(crate) fn exe_path(pid: i32) -> Option<String> {
    if pid <= 0 {
        return None;
    }
    unsafe {
        let p = Owned::new(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid as u32).ok()?);
        let mut buf = [0u16; MAX_PATH as usize * 2];
        let mut len = buf.len() as u32;
        QueryFullProcessImageNameW(*p, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).ok()?;
        Some(String::from_utf16_lossy(&buf[..len as usize]))
    }
}

/// "notepad" for C:\Windows\notepad.exe.
pub(crate) fn exe_stem(pid: i32) -> Option<String> {
    let path = exe_path(pid)?;
    let file = path.rsplit(['\\', '/']).next()?;
    Some(file.strip_suffix(".exe").or_else(|| file.strip_suffix(".EXE")).unwrap_or(file).to_string())
}

/// The name people know an app by: the executable's FileDescription
/// ("Google Chrome", "Windows Explorer"), else its file name.
pub(crate) fn app_name(pid: i32) -> Option<String> {
    static CACHE: Mutex<Vec<(i32, Option<String>)>> = Mutex::new(Vec::new());
    if let Some((_, n)) = CACHE.lock().unwrap().iter().find(|(p, _)| *p == pid) {
        return n.clone();
    }
    let name = exe_path(pid).and_then(|p| file_description(&p)).or_else(|| exe_stem(pid));
    let mut c = CACHE.lock().unwrap();
    if c.len() > 256 {
        c.clear();
    }
    c.push((pid, name.clone()));
    name
}

fn file_description(path: &str) -> Option<String> {
    let w = wide(path);
    unsafe {
        let size = GetFileVersionInfoSizeW(PCWSTR(w.as_ptr()), None);
        if size == 0 {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        GetFileVersionInfoW(PCWSTR(w.as_ptr()), None, size, data.as_mut_ptr() as *mut c_void).ok()?;
        // Where a value is, and its length, if that is `least` or more.
        let value = |key: &str, least: u32| {
            let (key, mut ptr, mut len) = (wide(key), std::ptr::null_mut(), 0u32);
            let found = VerQueryValueW(data.as_ptr() as *const c_void, PCWSTR(key.as_ptr()), &mut ptr, &mut len).as_bool();
            (found && len >= least).then_some((ptr as *const u16, len as usize))
        };
        // The first language/codepage pair, then its FileDescription.
        let pair = std::slice::from_raw_parts(value("\\VarFileInfo\\Translation", 4)?.0, 2);
        let (text, len) = value(&format!("\\StringFileInfo\\{:04x}{:04x}\\FileDescription", pair[0], pair[1]), 1)?;
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(text, len));
        let s = s.trim_end_matches('\0').trim();
        let s = s.strip_suffix(".exe").unwrap_or(s);
        Some(s.to_string()).filter(|s| !s.is_empty())
    }
}

/// (pid, parent pid, exe file name) of every process.
pub(crate) fn processes() -> Vec<(i32, i32, String)> {
    let mut out = vec![];
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).map(|h| Owned::new(h)) else { return out };
        let mut e = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut ok = Process32FirstW(*snap, &mut e).is_ok();
        while ok {
            out.push((e.th32ProcessID as i32, e.th32ParentProcessID as i32, text_in(&e.szExeFile)));
            ok = Process32NextW(*snap, &mut e).is_ok();
        }
    }
    out
}

/// Let the program started next come to the front, until you click or type
/// again. Right after you did, Windows would keep it behind your window, unless
/// the last input came from Cube: an empty mouse event neither moves nor presses
/// anything (opensky e1316d9).
pub(crate) fn let_forward() {
    crate::input::empty_event();
    let _ = unsafe { AllowSetForegroundWindow(ASFW_ANY) };
}

/// Bring a window to the front. Windows only lets the foreground process
/// (or one that just got input) do that; a tapped Alt counts as input, which
/// is the usual way around the lock, and attaching to the foreground thread's
/// input state covers the rest.
pub(crate) fn activate(h: HWND) -> Result<bool, String> {
    unsafe {
        if IsIconic(h).as_bool() {
            let _ = ShowWindow(h, SW_RESTORE);
        }
        if foreground() == Some(h) {
            return Ok(true);
        }
        if SetForegroundWindow(h).as_bool() && foreground() == Some(h) {
            return Ok(true);
        }
        crate::input::alt_tap()?;
        let fg = foreground();
        let me = GetCurrentThreadId();
        let theirs = fg.map(|f| thread_pid(f).0).filter(|&t| t != 0 && t != me);
        if let Some(t) = theirs {
            let _ = AttachThreadInput(me, t, true);
        }
        let _ = BringWindowToTop(h);
        let ok = SetForegroundWindow(h).as_bool();
        if let Some(t) = theirs {
            let _ = AttachThreadInput(me, t, false);
        }
        Ok(ok || foreground() == Some(h))
    }
}

/// A process's app windows, front to back.
pub(crate) fn windows_of(pid: i32) -> impl Iterator<Item = HWND> {
    top_windows().into_iter().filter(move |&h| window_pid(h) == pid)
}

/// The front-most app window of a process.
pub(crate) fn front_of(pid: i32) -> Option<HWND> {
    windows_of(pid).next()
}
