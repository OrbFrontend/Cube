//! Session state that decides whether Cube may look at the screen at all:
//! screen locked, a password field focused, and what Cube can use.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::bus;
use crate::desk::{Route, route};

/// The screen is locked: logind's `LockedHint` (any desktop that tells
/// logind), else `org.freedesktop.ScreenSaver` (KDE).
pub fn screen_unavailable() -> Option<&'static str> {
    let logind = bus::system().ok().and_then(|c| {
        bus::get_prop::<bool>(c, "org.freedesktop.login1", "/org/freedesktop/login1/session/auto", "org.freedesktop.login1.Session", "LockedHint").ok()
    });
    let saver = || {
        let conn = bus::session().ok()?;
        bus::call::<_, bool>(conn, "org.freedesktop.ScreenSaver", "/ScreenSaver", "org.freedesktop.ScreenSaver", "GetActive", &()).ok()
    };
    (logind == Some(true) || saver() == Some(true)).then_some("Screen locked")
}

/// A password field or a consent/password prompt has the keyboard (Linux has
/// no "secure input" switch: this asks the desktop route which program is
/// active and accessibility for the focused field's role).
pub fn secure_input() -> bool {
    let active = crate::screen::desk().ok().and_then(|d| d.active_pid);
    active.is_some_and(crate::screen::is_protected) || crate::ax::focused_is_password()
}

/// Can Cube capture the screen on this desktop?
pub fn can_record_screen() -> bool {
    match route() {
        Route::Kwin => crate::kwin::available() && (which("spectacle") || crate::screen::kwin_capture_allowed()),
        Route::X11 => crate::x11::available(),
        Route::Hypr | Route::Generic => crate::cast::capture_offered(),
    }
}

/// Can Cube tell when you're busy? (XInput2 on X11, ext-idle-notify on Wayland.)
pub fn can_listen_to_input() -> bool {
    crate::watch::start()
}

/// Post a desktop notification without waiting for it.
pub fn notify(title: &str, text: &str) {
    let text: String = text.chars().take(200).collect();
    let _ = Command::new("notify-send")
        .args(["--app-name=Cube", "--", title, &text])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

/// One line per thing Cube needs, for `cube setup`: (ok, what, how to fix).
/// Switches accessibility on and asks for screen sharing and input (the
/// desktop's dialog the first time), so it may show dialogs and takes a few seconds.
pub fn setup() -> Vec<(bool, String, String)> {
    let mut out = Vec::new();
    let r = route();
    let env = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    // The session's own name, where the route's doesn't already say it.
    let named = env.is_empty() || r.name().to_lowercase().contains(&env.to_lowercase());
    out.push((true, format!("Desktop: {}{}", r.name(), if named { String::new() } else { format!(" ({env})") }), String::new()));
    let ax = crate::ax::is_trusted() || crate::ax::enable();
    out.push((
        ax,
        "Accessibility (AT-SPI) · Read and operate app controls".into(),
        "could not switch it on: gdbus call --session -d org.a11y.Bus -o /org/a11y/bus -m org.freedesktop.DBus.Properties.Set org.a11y.Status IsEnabled \"<true>\"".into(),
    ));
    match r {
        Route::Kwin => {
            out.push((crate::kwin::available(), "KWin · List and activate windows".into(), "KWin isn't answering on the session bus".into()));
            out.push((which("spectacle"), "Window capture fallback · Spectacle".into(), "install Spectacle (Debian/Ubuntu: sudo apt install kde-spectacle)".into()));
            out.push((
                crate::screen::kwin_capture_allowed(),
                "Direct window capture · KWin ScreenShot2".into(),
                format!("Enable direct window capture with {}", grant_command()),
            ));
        }
        Route::X11 => {
            out.push((crate::x11::available(), "X11 display: windows, capture, mouse and keyboard (XTest)".into(), "can't reach the X server ($DISPLAY)".into()));
        }
        Route::Hypr => {
            out.push((crate::hypr::available(), "Hyprland IPC (window list, focus, pointer)".into(), "Hyprland's socket isn't answering".into()));
            let cast = crate::cast::prepare();
            out.push((cast.is_ok(), format!("{}: see the screen", crate::cast::capture_name()), cast.err().unwrap_or_default()));
        }
        Route::Generic => {
            let cast = crate::cast::prepare();
            let fix = if crate::cast::direct() { String::new() } else { " (Cube asks again next time)".into() };
            out.push((cast.is_ok(), format!("{}: see the screen", crate::cast::capture_name()), cast.err().unwrap_or_default() + &fix));
            out.push((
                false,
                "Window positions".into(),
                "Cube captures the shared display on this desktop. Switch windows manually.".into(),
            ));
        }
    }
    match crate::ocr::prepare() {
        Ok(what) => out.push((true, format!("Text recognition · {what}"), String::new())),
        Err(e) => out.push((false, "Text recognition (Myna OCR)".into(), e)),
    }
    out.push((which("bwrap"), "Sandbox for the shell tool (bubblewrap)".into(), "install bubblewrap (Debian/Ubuntu: sudo apt install bubblewrap)".into()));
    let (watch_what, watch_fix) = if r == Route::X11 {
        ("Input monitoring (XInput2) · Detect activity and Esc", "the X server lacks XInput 2.2")
    } else {
        ("Input monitoring · Detect desktop activity", "this compositor has neither ext-idle-notify-v1 nor Mutter's IdleMonitor")
    };
    out.push((crate::watch::start(), watch_what.into(), watch_fix.into()));
    let input = crate::input::prepare();
    let input_what = format!("Mouse and keyboard ({})", crate::input::via().name());
    out.push((input.is_ok(), input_what, input.err().unwrap_or_default()));
    // The shortcut binds on its own thread; give it a moment (and the user the dialog).
    let t = std::time::Instant::now();
    while crate::shortcuts::status().is_none() && t.elapsed().as_secs() < 30 {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    match crate::shortcuts::status() {
        Some(Ok(trigger)) if trigger.is_empty() => out.push((
            false,
            "Pause shortcut: registered, but no key yet".into(),
            "in System Settings › Shortcuts, find \"Pause or resume Cube\" (KDE lists it under the terminal Cube runs in, e.g. Konsole) and give it a key; Meta+Shift+P is suggested".into(),
        )),
        Some(Ok(trigger)) => out.push((true, format!("Pause shortcut: {trigger}"), String::new())),
        Some(Err(e)) => out.push((false, "Pause shortcut".into(), e)),
        None => out.push((false, "Pause shortcut".into(), "no answer from the GlobalShortcuts portal yet".into())),
    }
    out
}

/// End every wait on a desktop dialog (screen sharing, shortcuts): Cube is quitting.
pub fn cancel_waits() {
    crate::portal::cancel_waits();
}

/// Nothing: a command's PID namespace ends with it, detached processes too.
pub fn left_running() -> Vec<String> {
    vec![]
}

pub fn leave_running() {}

/// The terminal Cube runs in: the nearest ancestor process with a window.
/// (macOS uses the app in front at start; on Linux the process tree knows.)
/// Only which processes have windows matters, not where: on the generic
/// route that's known without the screen-sharing session (and its dialog).
pub fn terminal_pid() -> Option<i32> {
    let pids = crate::desk::window_pids();
    let mut p = std::process::id() as i32;
    for _ in 0..64 {
        let stat = std::fs::read_to_string(format!("/proc/{p}/stat")).ok()?;
        // pid (comm) state ppid …; comm may contain spaces and parens.
        let ppid: i32 = stat.rsplit_once(')')?.1.split_whitespace().nth(1)?.parse().ok()?;
        if ppid <= 1 {
            return None;
        }
        if pids.contains(&ppid) {
            return Some(ppid);
        }
        p = ppid;
    }
    None
}

// ---- KWin's screenshot grant -----------------------------------------------
//
// KWin answers `org.kde.KWin.ScreenShot2` only for programs whose executable
// is the `Exec=` of a desktop file listing that interface in
// `X-KDE-DBUS-Restricted-Interfaces` (KWin resolves the caller's
// /proc/PID/exe and asks KService). Without it Cube falls back to starting
// spectacle for every capture: ~1.5 s of CPU each (lab note 14). Writing the
// desktop file is the user's call, so Cube prints a command instead of doing it.

const GRANT_MARK: &str = "# Written by `cube grant-capture`: lets KWin give this binary window screenshots (ScreenShot2).";
const SCREENSHOT2: &str = "org.kde.KWin.ScreenShot2";
/// The one entry the app launcher shows; those of further binaries are hidden.
const MAIN_ENTRY: &str = "cube.desktop";

fn this_exe() -> Option<PathBuf> {
    std::env::current_exe().ok().and_then(|p| p.canonicalize().ok())
}

fn applications_dir() -> Option<PathBuf> {
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))?;
    Some(data.join("applications"))
}

/// The desktop entries in `dir` that `cube grant-capture` wrote, each with the binary it is for.
fn grants(dir: &Path) -> Vec<(PathBuf, PathBuf)> {
    let mut found: Vec<_> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|f| f.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("cube") && n.ends_with(".desktop")))
        .filter_map(|f| {
            let text = std::fs::read_to_string(&f).ok().filter(|t| t.contains(GRANT_MARK))?;
            let program = text.lines().find_map(|l| l.trim().strip_prefix("Exec=")).map(exec_program)?;
            Some((f, program.into()))
        })
        .collect();
    found.sort();
    found
}

fn is_for(program: &Path, exe: &Path) -> bool {
    program.canonicalize().is_ok_and(|p| p == exe)
}

/// The file in `dir` for `exe`'s grant. Each binary has its own, so granting
/// a debug build leaves the installed one its grant: the file it has, else
/// one whose binary is gone, else a new one.
fn grant_file(dir: &Path, exe: &Path) -> PathBuf {
    let grants = grants(dir);
    let had = grants.iter().find(|(_, p)| is_for(p, exe)).or_else(|| grants.iter().find(|(_, p)| matches!(p.try_exists(), Ok(false))));
    if let Some((file, _)) = had {
        return file.clone();
    }
    let free = |f: &PathBuf| f.symlink_metadata().is_err();
    let main = dir.join(MAIN_ENTRY);
    if free(&main) { main } else { (2..).map(|n| dir.join(format!("cube-{n}.desktop"))).find(free).expect("a free name") }
}

/// The command to paste into a terminal to grant fast capture.
pub fn grant_command() -> String {
    let exe = this_exe().map(|p| p.display().to_string()).unwrap_or_else(|| "cube".into());
    format!("{} grant-capture", shell_quote(&exe))
}

fn shell_quote(s: &str) -> String {
    if s.chars().all(|c| c.is_ascii_alphanumeric() || "/._-+:@".contains(c)) { s.to_string() } else { format!("'{}'", s.replace('\'', "'\\''")) }
}

/// Desktop-entry quoting for an `Exec=` argument.
fn exec_quote(s: &str) -> String {
    let s = s.replace('%', "%%");
    if s.chars().all(|c| c.is_ascii_alphanumeric() || "/._-+:@%".contains(c)) {
        return s;
    }
    let mut q = String::from("\"");
    for c in s.chars() {
        if matches!(c, '"' | '`' | '$' | '\\') {
            q.push('\\');
        }
        q.push(c);
    }
    q.push('"');
    // The desktop-entry string level escapes backslashes once more.
    q.replace('\\', "\\\\")
}

/// Did `cube grant-capture` run for this binary? (A file check;
/// `screen::kwin_capture_allowed` asks KWin itself.)
fn granted_on_disk() -> bool {
    let (Some(exe), Some(dir)) = (this_exe(), applications_dir()) else { return false };
    grants(&dir).iter().any(|(_, p)| is_for(p, &exe))
}

/// The program of an `Exec=` value (first argument, quotes removed).
fn exec_program(v: &str) -> String {
    let v = v.trim().replace("\\\\", "\\");
    if let Some(rest) = v.strip_prefix('"') {
        let mut out = String::new();
        let mut chars = rest.chars();
        while let Some(c) = chars.next() {
            match c {
                '\\' => out.extend(chars.next()),
                '"' => break,
                c => out.push(c),
            }
        }
        out.replace("%%", "%")
    } else {
        v.split_whitespace().next().unwrap_or("").replace("%%", "%")
    }
}

/// None when fast capture is set up for this binary; else the command that sets it up.
/// The file is checked first; KWin itself has the last word (another desktop
/// entry may grant it), as `cube setup` asks it.
pub fn capture_fix() -> Option<String> {
    (route() == Route::Kwin && !granted_on_disk() && !crate::screen::kwin_capture_allowed()).then(grant_command)
}

/// Write `exe`'s desktop entry in `dir`, and return its path.
fn write_grant(dir: &Path, exe: &Path) -> Result<PathBuf, String> {
    let file = grant_file(dir, exe);
    let hidden = if file.ends_with(MAIN_ENTRY) { "" } else { "NoDisplay=true\n" };
    let text = format!(
        "[Desktop Entry]\n{GRANT_MARK}\n# Rerun it if the binary moves. Each binary (a release build, a debug one) has a file of its own.\n\
         Type=Application\nName=Cube\nComment=Operate desktop apps from the terminal\nExec={}\nTerminal=true\nIcon=utilities-terminal\n\
         Categories=Utility;\n{hidden}X-KDE-DBUS-Restricted-Interfaces={SCREENSHOT2}\n",
        exec_quote(&exe.to_string_lossy())
    );
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    std::fs::write(&file, text).map_err(|e| format!("{}: {e}", file.display()))?;
    Ok(file)
}

/// `cube grant-capture`: write a desktop entry for this binary in
/// ~/.local/share/applications and refresh KDE's service cache. Returns what
/// was done.
pub fn grant_capture() -> Result<String, String> {
    let exe = this_exe().ok_or("can't tell where this binary is")?;
    let file = write_grant(&applications_dir().ok_or("no HOME or XDG_DATA_HOME")?, &exe)?;
    // KWin reads desktop files through KService's cache (ksycoca).
    let refreshed = ["kbuildsycoca6", "kbuildsycoca5"].iter().find(|c| which(c)).is_some_and(|c| {
        std::process::Command::new(c).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status().is_ok_and(|s| s.success())
    });
    let mut msg = format!("wrote {} (Exec={})", file.display(), exe.display());
    if !refreshed {
        msg += "\nkbuildsycoca6 didn't run: log out and in if KWin keeps refusing";
    }
    Ok(msg)
}

pub(crate) fn which(cmd: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(cmd).is_file()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exec_quoting_round_trips() {
        for p in ["/home/z/Cube/target/debug/cube", "/home/z/my apps/cube", "/tmp/100%/cu\"be", "/a/b$c/`d`\\e"] {
            assert_eq!(exec_program(&format!("{} --flag", exec_quote(p))), p, "{p}");
        }
        assert_eq!(exec_quote("/usr/bin/cube"), "/usr/bin/cube");
    }

    #[test]
    fn each_binary_keeps_its_own_grant() {
        let root = std::env::temp_dir().join(format!("cube-grants-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let root = root.canonicalize().unwrap();
        let dir = root.join("applications");
        let binary = |name: &str| {
            let exe = root.join(name);
            std::fs::write(&exe, "").unwrap();
            exe
        };
        let has = |exe: &Path| grants(&dir).iter().filter(|(_, p)| is_for(p, exe)).count();
        let (installed, debug, moved) = (binary("installed"), binary("a debug build"), binary("moved"));
        let first = write_grant(&dir, &installed).unwrap();
        let second = write_grant(&dir, &debug).unwrap();
        assert_ne!(first, second);
        assert_eq!((has(&installed), has(&debug), has(&moved)), (1, 1, 0));
        // Only one shows in the launcher.
        let hidden = |f: &Path| std::fs::read_to_string(f).unwrap().contains("NoDisplay=true");
        assert!(!hidden(&first) && hidden(&second));
        // Again: the same file.
        assert_eq!(write_grant(&dir, &debug).unwrap(), second);
        // A binary that is gone leaves its file to the next one.
        std::fs::remove_file(&debug).unwrap();
        assert_eq!(write_grant(&dir, &moved).unwrap(), second);
        assert_eq!((has(&installed), has(&moved)), (1, 1));
        // An entry Cube didn't write is left alone.
        std::fs::write(&first, "[Desktop Entry]\nExec=/usr/bin/other\n").unwrap();
        assert_ne!(write_grant(&dir, &installed).unwrap(), first);
        assert!(std::fs::read_to_string(&first).unwrap().contains("/usr/bin/other"));
        let _ = std::fs::remove_dir_all(&root);
    }
}
