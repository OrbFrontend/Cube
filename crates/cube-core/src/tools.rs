//! The code tool (the pi lesson): the model can write and run code, not
//! only click. One tool, `shell`: reading and writing files, scripting apps
//! (`osascript` on macOS) and everything else go through it. Every call is
//! shown and approved (once / this session, or trusted for full auto), and
//! audited by the caller.
//!
//! The first command starts where the user started Cube, each later one in the
//! folder the last one ended in: its shell writes that to a file as it exits
//! (lab 72). The work dir is the session's own, for temporary files.
//! Nothing else carries over. Commands read and write whatever the user can:
//! approval is the guard (lab 56; writes used to stop at the work dir, and
//! models asked to write elsewhere couldn't). They have the user's network
//! too: it used to be blocked, and models couldn't reach even a server on this
//! machine. Timeout. macOS: zsh under a `sandbox-exec` profile that denies
//! nothing the command needs and only marks it as Cube's (`platform::left`).
//! Linux: bash (or POSIX sh where there is no bash) under `bwrap` (the root
//! bound writable, its own PIDs, a new session so it can't type into the
//! terminal); without bwrap the tool refuses to run. Windows: Windows
//! PowerShell as a plain process in a job (cube-windows `shell`).
//!
//! The shell is Cube's choice, never the user's login shell: the model writes
//! one syntax, and the user's startup files (~/.zshenv, $BASH_ENV) stay out,
//! so a command behaves the same on every machine.
//!
//! Output is held in bounded memory and shown to the model with its middle
//! cut. What was held is then in a private file in the work dir, after the
//! security rules, until Cube quits (lab 68). A command has
//! no terminal, so one that prompts (sudo, ssh) fails at once instead of
//! waiting for its timeout (lab 62).
//!
//! On Linux you see which files a command read and changed, in the activity
//! log and the audit log (`files`, lab 71). The model isn't told.
//!
//! What a command starts ends with Cube, however Cube ends, SIGKILL included:
//! the job on Windows, a lifeline in the namespace on Linux, `platform::left`
//! on macOS, where a process that detaches itself also outlives its command
//! and quitting asks whether to stop it (lab 63).

#[cfg(unix)]
use std::io::Read;
#[cfg(unix)]
use std::os::fd::AsRawFd;
#[cfg(unix)]
use std::os::unix::net::UnixStream;
#[cfg(unix)]
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, OnceLock};
#[cfg(unix)]
use std::time::Instant;
use std::time::Duration;

use platform::files::Touched;
use platform::output::Text;
#[cfg(unix)]
use platform::output::{Output, settle_lines};
use serde_json::{Value, json};

use crate::files::Files;

pub struct Tools {
    /// For temporary files, the model's and Cube's own. Commands start here
    /// only when there is nowhere else.
    pub workdir: PathBuf,
    /// Where the next command starts. The model is told when it changes.
    folder: PathBuf,
    /// A command has run, so the model counts on `folder`.
    used: bool,
    /// Approved for the whole run (full auto, or "s" at a prompt).
    pub session_approved: bool,
    saved: Saved,
}

/// Output files kept at once; the oldest go first.
const SAVED_MAX: usize = 20;

/// Files with the long outputs of this session, deleted with it.
#[derive(Debug, Default)]
struct Saved {
    files: VecDeque<PathBuf>,
    count: usize,
}

impl Saved {
    /// Write `text` to a new file only the user can read.
    fn write(&mut self, dir: &Path, name: &str, text: &str) -> std::io::Result<PathBuf> {
        use std::io::Write;
        self.count += 1;
        let path = dir.join(format!("cube-output-{}-{}-{name}.txt", std::process::id(), self.count));
        let mut f = crate::config::create_private(&path)?;
        self.files.push_back(path.clone());
        f.write_all(text.as_bytes())?;
        while self.files.len() > SAVED_MAX {
            let _ = self.files.pop_front().map(std::fs::remove_file);
        }
        Ok(path)
    }
}

impl Drop for Saved {
    fn drop(&mut self) {
        for f in &self.files {
            let _ = std::fs::remove_file(f);
        }
    }
}

/// The tool's name, as the model calls it.
pub const NAME: &str = "shell";

/// The tool that shows the model an image file. It comes with the shell and
/// isn't a setting: without one, nothing leads the model to files.
pub const VIEW: &str = "view_image";

/// Whether `name` is a tool that is there while the shell is on.
pub fn with_shell(name: &str) -> bool {
    name == NAME || name == VIEW
}

/// Seconds a command gets, and the most it can ask for.
const TIMEOUT: f64 = 30.0;
const TIMEOUT_MAX: f64 = 600.0;

/// Bytes of output the model is shown: about 10k tokens.
const SHOWN: usize = 30_000;

/// The shell commands run in, and how to start it without startup files.
pub struct Shell {
    #[cfg_attr(windows, allow(dead_code))]
    pub path: PathBuf,
    /// As the model is told: "zsh", "bash", "sh" or "Windows PowerShell".
    pub name: &'static str,
    /// Arguments before the command string.
    #[cfg_attr(windows, allow(dead_code))]
    args: &'static [&'static str],
}

/// macOS: /bin/zsh, which every macOS since 10.15 ships, `-f` so no rc file
/// runs (/etc/zshenv still does; it can't be skipped and is absent by
/// default).
#[cfg(target_os = "macos")]
pub fn shell() -> &'static Shell {
    static SHELL: OnceLock<Shell> = OnceLock::new();
    SHELL.get_or_init(|| Shell { path: "/bin/zsh".into(), name: "zsh", args: &["-f", "-c"] })
}

/// Linux: bash wherever it is (NixOS has no /bin/bash), else POSIX sh
/// (Alpine and other minimal systems). Non-interactive bash reads only
/// $BASH_ENV and sh only $ENV; the command is started without both.
#[cfg(target_os = "linux")]
pub fn shell() -> &'static Shell {
    static SHELL: OnceLock<Shell> = OnceLock::new();
    SHELL.get_or_init(|| match find("bash") {
        Some(path) => Shell { path, name: "bash", args: &["-c"] },
        None => Shell { path: find("sh").unwrap_or_else(|| "/bin/sh".into()), name: "sh", args: &["-c"] },
    })
}

/// Windows: Windows PowerShell 5.1, which every Windows 10 and 11 ships,
/// without profile scripts; started by cube-windows `shell` (`-EncodedCommand`).
#[cfg(windows)]
pub fn shell() -> &'static Shell {
    static SHELL: OnceLock<Shell> = OnceLock::new();
    SHELL.get_or_init(|| {
        let root = std::env::var_os("SystemRoot").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        Shell { path: root.join(r"System32\WindowsPowerShell\v1.0\powershell.exe"), name: "Windows PowerShell", args: &[] }
    })
}

/// An executable on PATH, then in the usual system dirs (a desktop launcher
/// can start Cube with a short PATH).
#[cfg(target_os = "linux")]
fn find(cmd: &str) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let path = std::env::var_os("PATH").unwrap_or_default();
    let fixed = ["/usr/bin", "/bin", "/usr/local/bin", "/run/current-system/sw/bin"].map(PathBuf::from);
    std::env::split_paths(&path)
        .filter(|d| d.is_absolute())
        .chain(fixed)
        .map(|d| d.join(cmd))
        .find(|p| std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0))
}

/// Where the user started Cube, or moved it to since (`Handle::work_in`): often
/// the project they mean. None when that folder is gone.
pub fn launched() -> Option<PathBuf> {
    std::env::current_dir().ok()
}

/// `start`: where the first command starts; `scratch`: the work dir.
pub fn schema(start: &Path, scratch: &Path) -> Value {
    let scripting = if cfg!(target_os = "macos") {
        " `osascript` scripts apps directly (AppleScript or JXA)."
    } else if cfg!(windows) {
        " Text files are read as UTF-8. Write them with [IO.File]::WriteAllText and a full path: Set-Content, Out-File and > add a BOM."
    } else {
        ""
    };
    let folders = if start == scratch {
        format!("The first starts in {}, an empty directory for temporary files.", scratch.display())
    } else {
        let why = if launched().is_some_and(|d| d == start) { "where the user started Cube" } else { "which the user chose" };
        format!("The first starts in {}, {why}. Put temporary files in {} instead.", start.display(), scratch.display())
    };
    json!({"type":"function","function":{"name":NAME,
        "description":format!("Run a command in a fresh {} shell. It starts in the directory the last command ended in, so `cd` lasts; variables don't. {folders} Can read and write user files anywhere and access the network.{scripting} No terminal or input. Don't rely on background processes surviving. Returns exit status, stdout and stderr. Long output shows both ends and a path to the rest.", shell().name),
        "parameters":{"type":"object","required":["command"],"properties":{
            "command":{"type":"string","minLength":1},"timeout_s":{"type":"number","description":format!("1–{TIMEOUT_MAX}, default {TIMEOUT}")}}}}})
}

pub fn view_schema() -> Value {
    let kinds = if cfg!(target_os = "macos") { "an image file" } else { "a PNG or JPEG file (convert others first)" };
    json!({"type":"function","function":{"name":VIEW,
        "description":format!("See {kinds}, which `{NAME}` can't show you. The image comes with your next turn."),
        "parameters":{"type":"object","required":["path"],"properties":{
            "path":{"type":"string","minLength":1,"description":format!("Absolute, or relative to where the next `{NAME}` command starts")}}}}})
}

/// Why `Tools::view` has no image.
#[derive(Debug, PartialEq)]
pub enum NotShown {
    /// The file can't be shown, and why.
    Failed(String),
    /// Approval didn't come through for this path.
    Declined(String),
}

/// Bytes of a command in a log line.
const NAMED: usize = 80;

fn truncate(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut cut = max;
    while !s.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}… [{} more bytes]", &s[..cut], s.len() - cut)
}

/// A call's command and timeout, or why it can't run. Read before you are
/// asked: a call without a command used to ask you to approve nothing, then
/// tell the model it had worked.
fn read_args(args: &Value) -> Result<(&str, f64), String> {
    let cmd = args["command"].as_str().or(args["cmd"].as_str()).unwrap_or("");
    if cmd.trim().is_empty() {
        return Err(format!("Not run: `command` is missing. `{NAME}` takes `command` (string) and `timeout_s` (seconds, optional)."));
    }
    let timeout = match &args["timeout_s"] {
        Value::Null => Some(TIMEOUT),
        v => v.as_f64().or_else(|| v.as_str()?.trim().parse().ok()).filter(|t| t.is_finite()),
    };
    let timeout = timeout.ok_or_else(|| format!("Not run: `timeout_s` must be a number of seconds, not {}.", args["timeout_s"]))?;
    Ok((cmd, timeout.clamp(1.0, TIMEOUT_MAX)))
}

/// Arguments the tool doesn't have, which the model may be counting on.
fn unknown_args(args: &Value) -> Option<String> {
    let unknown: Vec<&str> = args.as_object()?.keys().map(String::as_str).filter(|k| !["command", "cmd", "timeout_s"].contains(k)).collect();
    (!unknown.is_empty()).then(|| format!("Ignored, not arguments of `{NAME}`: {}.", unknown.join(", ")))
}

/// The command as an approval shows it. Characters a terminal would act on or
/// hide are written out, so what you read is what runs.
pub(crate) fn visible(cmd: &str) -> String {
    let hidden = |c: char| {
        (c.is_control() && !matches!(c, '\n' | '\t'))
            || matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{e0000}'..='\u{e007f}')
    };
    let mut s = String::with_capacity(cmd.len());
    for c in cmd.chars() {
        if hidden(c) { s.extend(c.escape_unicode()) } else { s.push(c) }
    }
    s
}

impl Tools {
    pub fn new(workdir: PathBuf, session_approved: bool) -> Result<Self, String> {
        let mut t = Self::later(workdir, session_approved);
        t.make_workdir()?;
        Ok(t)
    }

    /// The same, but the working directory is made by the first command.
    pub(crate) fn later(workdir: PathBuf, session_approved: bool) -> Self {
        Self { folder: workdir.clone(), workdir, used: false, session_approved, saved: Saved::default() }
    }

    /// The first command starts in `folder`, not in the work dir.
    pub fn starting_in(mut self, folder: Option<PathBuf>) -> Self {
        if let Some(f) = folder {
            self.folder = f;
        }
        self
    }

    fn make_workdir(&mut self) -> Result<(), String> {
        std::fs::create_dir_all(&self.workdir).map_err(|e| format!("Could not create the shell working directory {}: {e}", self.workdir.display()))?;
        let made = self.workdir.canonicalize().map_err(|e| e.to_string())?;
        // Without the `\\?\` that canonicalize adds: approvals show this path.
        #[cfg(windows)]
        let made = platform::shell::plain_path(&made);
        if self.folder == self.workdir {
            self.folder.clone_from(&made);
        }
        self.workdir = made;
        Ok(())
    }

    /// The folder to go on in, once a command has run.
    pub(crate) fn left_in(&self) -> Option<&Path> {
        self.used.then_some(&*self.folder)
    }

    /// Where the next command starts.
    pub fn folder(&self) -> &Path {
        &self.folder
    }

    /// Start the next command in `folder`: the conversation goes on with a
    /// new `Tools`.
    pub(crate) fn go_to(&mut self, folder: PathBuf) {
        self.used = true;
        self.folder = folder;
    }

    /// A command ended in `folder`, or None when it couldn't say. What the
    /// model should know about where the next one starts.
    fn follow(&mut self, folder: Option<PathBuf>) -> Option<String> {
        self.used = true;
        match folder {
            Some(f) if f == self.folder => None,
            Some(f) => {
                self.folder = f;
                Some(format!("The next command starts in {}", self.folder.display()))
            }
            None => Some(format!("The next command starts in {}: this one ended without saying where it was", self.folder.display())),
        }
    }

    /// The command of a call, approved and ready to run. Err: one that doesn't
    /// run, as its log summary and why. None there means approval didn't come
    /// through.
    pub fn approve(&mut self, args: &Value, ask: &dyn Fn(&str) -> char) -> Result<Ready, Box<(String, Option<Ran>)>> {
        let (cmd, timeout) = read_args(args).map_err(|e| Box::new(("Shell → not run, unusable arguments".to_string(), Some(Ran::said(e)))))?;
        if !self.workdir.is_dir() {
            self.make_workdir().map_err(|e| Box::new(("Shell → not run, no working directory".to_string(), Some(Ran::said(format!("Not run. {e}"))))))?;
        }
        // Not run elsewhere instead: a relative path means another file there.
        if !can_enter(&self.folder) {
            let gone = std::mem::replace(&mut self.folder, self.workdir.clone());
            self.used = true;
            let why = format!("Not run: the working directory, {}, is gone. The next command starts in {}", gone.display(), self.folder.display());
            return Err(Box::new(("Shell → not run, its working directory is gone".into(), Some(Ran::said(why)))));
        }
        if !self.session_approved {
            let limit = if timeout > TIMEOUT { format!("\nTime limit · {timeout:.0} s") } else { String::new() };
            let q = format!("Run this shell command?\nWorking directory · {}{limit}\n\n{}", self.folder.display(), visible(cmd));
            match ask(&q) {
                'y' => {}
                's' => self.session_approved = true,
                _ => return Err(Box::new((format!("Shell {cmd:?} → skipped"), None))),
            }
        }
        Ok(self.ready(cmd, timeout, unknown_args(args)))
    }

    /// The image file a `view_image` call names, approved as a command is and
    /// fit for the model, with its path as shown to you. The security rules
    /// can't redact what is in it.
    pub fn view(&mut self, args: &Value, ask: &dyn Fn(&str) -> char) -> Result<(String, Arc<[u8]>), NotShown> {
        let named = args["path"].as_str().unwrap_or("");
        if named.trim().is_empty() {
            return Err(NotShown::Failed(format!("Not shown: `path` is missing. `{VIEW}` takes `path` (string).")));
        }
        let path = self.path_of(named);
        let shown = visible(&path.to_string_lossy());
        // Before you are asked: there is nothing to approve.
        if !path.is_file() {
            return Err(NotShown::Failed(format!("Not shown: there is no file {shown}")));
        }
        if !self.session_approved {
            match ask(&format!("Show this image to the model?\n\n{shown}")) {
                'y' => {}
                's' => self.session_approved = true,
                _ => return Err(NotShown::Declined(shown)),
            }
        }
        match crate::images::read(&path) {
            Ok(jpeg) => Ok((shown, jpeg)),
            Err(e) => Err(NotShown::Failed(format!("Not shown: {shown}: {e}"))),
        }
    }

    /// A path as the shell would take it: from its folder, `~` as home.
    fn path_of(&self, named: &str) -> PathBuf {
        let named = Path::new(named);
        match (named.strip_prefix("~"), std::env::home_dir()) {
            (Ok(rest), Some(home)) => home.join(rest),
            _ => self.folder.join(named),
        }
    }

    fn ready(&self, cmd: &str, timeout: f64, note: Option<String>) -> Ready {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let n = COUNT.fetch_add(1, Ordering::Relaxed);
        let told = self.workdir.join(format!(".cube-folder-{}-{n}", std::process::id()));
        Ready { cmd: cmd.into(), timeout, folder: self.folder.clone(), told, note }
    }
}

/// An approved command. It needs nothing of `Tools`, so it can run on a
/// thread of its own (`Job`).
pub struct Ready {
    cmd: String,
    timeout: f64,
    /// Where it starts.
    folder: PathBuf,
    /// The file its shell writes where it ended to.
    told: PathBuf,
    /// What the model should know about its arguments.
    note: Option<String>,
}

/// Whether a command can start in `folder`.
pub(crate) fn can_enter(folder: &Path) -> bool {
    #[cfg(unix)]
    let allowed = {
        use std::os::unix::ffi::OsStrExt;
        // SAFETY: `p` is a C string that outlives the call.
        std::ffi::CString::new(folder.as_os_str().as_bytes()).is_ok_and(|p| unsafe { libc::access(p.as_ptr(), libc::X_OK) } == 0)
    };
    #[cfg(windows)]
    let allowed = true;
    allowed && folder.is_dir()
}

/// `cmd`, after which its shell writes the folder it is in to `to`. Its
/// output, errors and exit code stay as they are: hence the same line, which
/// keeps the line numbers in errors. A command that replaces its shell
/// (`exec`), is killed, or sets an EXIT trap of its own says nothing.
#[cfg(unix)]
fn telling(cmd: &str, to: &Path) -> String {
    let quoted = |s: &str| format!("'{}'", s.replace('\'', r"'\''"));
    let tell = format!("{{ set +x; pwd -P >|{} || :; }} 2>/dev/null", quoted(&to.to_string_lossy()));
    format!("trap {} EXIT; {cmd}", quoted(&tell))
}

/// As on Unix, but in PowerShell the last statement's success is the exit
/// code, so it is kept; `exit` and an uncaught `throw` say nothing.
#[cfg(windows)]
fn telling(cmd: &str, to: &Path) -> String {
    let to = to.to_string_lossy().replace('\'', "''");
    format!("{cmd}\n$CubeOk = $?\n[IO.File]::WriteAllText('{to}', (Get-Location -PSProvider FileSystem).ProviderPath)\nif (-not $CubeOk) {{ exit 1 }}")
}

/// Read what `telling` wrote, once.
fn told(at: &Path) -> Option<PathBuf> {
    let text = std::fs::read(at).ok()?;
    let _ = std::fs::remove_file(at);
    #[cfg(unix)]
    let folder = PathBuf::from(<std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(text.strip_suffix(b"\n").unwrap_or(&text)));
    #[cfg(windows)]
    let folder = PathBuf::from(String::from_utf8(text).ok()?);
    // It may have been removed while the shell was in it.
    (folder.is_absolute() && can_enter(&folder)).then_some(folder)
}

impl Ready {
    /// Run it: the log summary and what came of it. It is stopped once
    /// `halt` holds, as it is at its timeout.
    pub fn run(&self, halt: &dyn Fn() -> bool) -> (String, Ran) {
        let mut r = if halt() { Ran::said(format!("{HALTED}: it was not run")) } else { self.run_shell(&self.cmd, self.timeout, halt) };
        let summary = format!("Shell {:?} → {}", self.name(), r.status.lines().next().unwrap_or(""));
        if let Some(note) = &self.note {
            r.add(note);
        }
        r.command = self.whole();
        (summary, r)
    }

    /// What came of the command, with where it ended and the files it touched.
    fn ended(&self, cmd: &str, mut ran: Ran) -> Ran {
        ran.ended_in = told(&self.told);
        if let Some(touched) = ran.touched.take() {
            // Not the command's own: the note it left for Cube.
            let touched = touched.map(|mut t| {
                t.created.retain(|p| *p != self.told);
                t
            });
            ran.files = Some(Files::new(touched, cmd, ran.ended_in.as_deref().unwrap_or(&self.folder)));
        }
        ran.started_in = Some(self.folder.clone());
        ran
    }

    /// The start of the command, for a log line.
    pub fn name(&self) -> String {
        truncate(&self.cmd, NAMED)
    }

    /// The whole command, as an approval shows it.
    pub fn shown(&self) -> String {
        visible(&self.cmd)
    }

    /// The same, for under a log line whose `name` leaves some out.
    pub fn whole(&self) -> Option<String> {
        (self.cmd.len() > NAMED).then(|| self.shown())
    }

    /// Everything allowed, and the mark that says whose command this is.
    #[cfg(target_os = "macos")]
    fn profile(&self) -> String {
        format!("(version 1)\n(allow default)\n{}", platform::left::rule())
    }

    #[cfg(unix)]
    fn run_shell(&self, cmd: &str, timeout: f64, halt: &dyn Fn() -> bool) -> Ran {
        match self.command(&telling(cmd, &self.told)) {
            Ok(mut c) => self.ended(cmd, run(&mut c, timeout, halt)),
            Err(e) => Ran::said(e),
        }
    }

    #[cfg(windows)]
    fn run_shell(&self, cmd: &str, timeout: f64, halt: &dyn Fn() -> bool) -> Ran {
        match platform::shell::run(&telling(cmd, &self.told), &self.folder, Duration::from_secs_f64(timeout), halt) {
            Ok(o) => self.ended(cmd, Ran::new(o.code.map(|c| format!("exit {c}")), timeout, o.halted, o.stdout, o.stderr)),
            Err(e) => Ran::said(e),
        }
    }

    /// The shell running `cmd`, not yet started.
    #[cfg(target_os = "macos")]
    fn command(&self, cmd: &str) -> Result<Command, String> {
        let sh = shell();
        let mut c = Command::new("/usr/bin/sandbox-exec");
        c.args(["-p", &self.profile()]).arg(&sh.path).args(sh.args).arg(cmd).current_dir(&self.folder);
        Ok(c)
    }

    /// bwrap arguments: the root writable (the real /tmp too), the user's
    /// network, its own PIDs so a timeout can end them all, a new session (no
    /// TIOCSTI into our tty).
    #[cfg(target_os = "linux")]
    fn sandbox_args(&self) -> Vec<String> {
        [
            "--bind", "/", "/", "--dev", "/dev", "--proc", "/proc",
            "--die-with-parent", "--new-session", "--unshare-pid", "--as-pid-1",
        ].iter().map(|s| s.to_string()).collect()
    }

    #[cfg(target_os = "linux")]
    fn command(&self, cmd: &str) -> Result<Command, String> {
        let Some(bwrap) = find("bwrap") else {
            return Err("Install bubblewrap (the bwrap command) to run shell commands, from your distribution's packages (Debian/Ubuntu: sudo apt install bubblewrap)".into());
        };
        let sh = shell();
        let mut c = Command::new(bwrap);
        // Run a small shell as PID 1. Its exit kills the namespace. On
        // timeout we kill it directly: --die-with-parent is only a backstop,
        // since AppArmor's bwrap profile (Ubuntu) clears it at exec.
        // kill -0 -1 checks for anyone else before the namespace goes away.
        // Signal leftovers on fd 0, a socket whose other end is Cube's. The
        // command itself gets /dev/null. The lifeline reads that socket too:
        // it ends when Cube does, however it does, and then so does everyone.
        let init = r#"
            exec 3<&0
            { read x <&3; kill -9 -1; } >/dev/null 2>&1 &
            lifeline=$!
            "$0" "$@" </dev/null 3<&-
            status=$?
            { kill -9 $lifeline; wait $lifeline; } 2>/dev/null
            kill -0 -1 2>/dev/null && printf x >&3
            exit "$status"
        "#;
        c.args(self.sandbox_args()).arg("--chdir").arg(&self.folder).arg("--").arg(&sh.path).args(sh.args).arg(init).arg(&sh.path).args(sh.args).arg(cmd);
        c.current_dir(&self.folder).env_remove("BASH_ENV").env_remove("ENV");
        Ok(c)
    }
}

#[cfg(unix)]
fn poll_fd(pipe: &impl AsRawFd) -> libc::pollfd {
    libc::pollfd { fd: pipe.as_raw_fd(), events: libc::POLLIN, revents: 0 }
}

// Read one chunk per ready pipe so busy output can't starve the timeout.
#[cfg(unix)]
fn drain(pipe: &mut impl Read, fd: &mut libc::pollfd, output: &mut Output) {
    if fd.revents == 0 {
        return;
    }
    let mut buf = [0; 16384];
    match pipe.read(&mut buf) {
        Ok(0) => fd.fd = -1,
        Ok(n) => output.push(&buf[..n]),
        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
        Err(_) => fd.fd = -1,
    }
}

/// Run until the timeout or `halt`, and stop the command's processes before returning.
#[cfg(unix)]
fn run(cmd: &mut Command, timeout: f64, halt: &dyn Fn() -> bool) -> Ran {
    #[cfg(target_os = "linux")]
    let (leftovers, stdin) = match UnixStream::pair() {
        Ok((ours, its)) => (Some(ours), Stdio::from(std::os::fd::OwnedFd::from(its))),
        Err(e) => return Ran::said(format!("Could not create the shell status socket: {e}")),
    };
    #[cfg(target_os = "macos")]
    let (leftovers, stdin) = (None, Stdio::null());
    // A group of its own, so `stop` ends the whole of it. On macOS a session
    // too: no terminal, so sudo and ssh say so instead of writing a prompt
    // over Cube's screen and waiting. On Linux bwrap's --new-session does that.
    #[cfg(target_os = "linux")]
    cmd.process_group(0);
    #[cfg(target_os = "linux")]
    let trace = platform::files::Trace::on(cmd);
    #[cfg(target_os = "macos")]
    if let Err(e) = platform::left::guard() {
        eprintln!("If Cube is killed, what this command started keeps running: {e}");
    }
    #[cfg(target_os = "macos")]
    unsafe {
        // Only setsid runs between fork and exec: it is async-signal-safe.
        cmd.pre_exec(|| if libc::setsid() < 0 { Err(std::io::Error::last_os_error()) } else { Ok(()) });
    }
    match cmd.stdin(stdin).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn() {
        #[cfg(target_os = "linux")]
        Ok(child) => {
            let watch = trace.start();
            let ran = collect(child, timeout, halt, leftovers);
            Ran { touched: Some(watch.finish()), ..ran }
        }
        #[cfg(target_os = "macos")]
        Ok(child) => collect(child, timeout, halt, leftovers),
        Err(e) => Ran::said(format!("Could not start the shell command: {e}")),
    }
}

#[cfg(unix)]
fn collect(mut child: Child, timeout: f64, halt: &dyn Fn() -> bool, leftovers: Option<UnixStream>) -> Ran {
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let mut fds = [poll_fd(&stdout), poll_fd(&stderr)];
    let (mut o, mut e) = (Output::default(), Output::default());
    let mut pump = || {
        // Each pipe has just one reader. A ready read won't block.
        if unsafe { libc::poll(fds.as_mut_ptr(), 2, 20) } > 0 {
            drain(&mut stdout, &mut fds[0], &mut o);
            drain(&mut stderr, &mut fds[1], &mut e);
        }
        fds.iter().any(|fd| fd.fd >= 0)
    };
    let start = Instant::now();
    let mut halted = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) if start.elapsed().as_secs_f64() < timeout => {
                halted = halt();
                if halted {
                    break None;
                }
                pump();
            }
            _ => break None,
        }
    };

    let stopped = stop(&mut child, status.is_none(), leftovers);
    // A process that left the group may still have a pipe open.
    let end = Instant::now() + Duration::from_secs(1);
    let mut open = true;
    while open && Instant::now() < end {
        open = pump();
    }

    let ended = status.map(|st| match (st.code(), st.signal()) {
        (Some(c), _) => format!("exit {c}"),
        (None, signal) => format!("killed by signal {}", signal.unwrap_or(0)),
    });
    let [o, e] = [o, e].map(|out| out.into_text().map(settle_lines));
    let mut ran = Ran::new(ended, timeout, halted, o, e);
    if stopped {
        ran.add(if halted {
            "Its processes were stopped."
        } else if status.is_none() {
            "Processes still running at the timeout were stopped."
        } else {
            "Background processes the command started were stopped when it ended."
        });
    }
    if open {
        ran.add("Stopped reading output because a pipe stayed open.");
    }
    ran
}

#[cfg(unix)]
fn stop(child: &mut Child, timed_out: bool, leftovers: Option<UnixStream>) -> bool {
    // After a normal exit the shell is reaped, so a successful kill
    // means there were other processes in its group.
    let pgid = child.id() as libc::pid_t;
    #[cfg(target_os = "linux")]
    if timed_out {
        stop_namespace(pgid);
    }
    let killed = unsafe { libc::killpg(pgid, libc::SIGKILL) == 0 };
    if timed_out {
        let stopped = killed || child.kill().is_ok();
        let _ = child.wait();
        return stopped;
    }
    // Linux PID 1 writes a byte if the namespace still had members.
    killed || leftovers.is_some_and(|mut s| s.set_nonblocking(true).is_ok() && matches!(s.read(&mut [0]), Ok(1)))
}

/// Kill bwrap's child, the sandbox's PID 1, which takes every process in
/// the namespace with it. It runs in its own session, out of our group.
#[cfg(target_os = "linux")]
fn stop_namespace(bwrap: libc::pid_t) {
    let children = std::fs::read_to_string(format!("/proc/{bwrap}/task/{bwrap}/children")).unwrap_or_default();
    for pid in children.split_whitespace().filter_map(|p| p.parse::<libc::pid_t>().ok()) {
        unsafe { libc::kill(pid, libc::SIGKILL) };
    }
}

/// A command running on its own thread, so that what the user writes
/// meanwhile can be answered.
pub struct Job {
    done: Receiver<(String, Ran)>,
    cancel: Arc<AtomicBool>,
}

impl Job {
    /// Start `run` (`Ready::run`), which stops once its argument holds:
    /// `halt`, or `Job::stop`. The thread outlives the command: on Linux the
    /// command ends with the thread that started it.
    pub fn start(run: impl FnOnce(&dyn Fn() -> bool) -> (String, Ran) + Send + 'static, halt: impl Fn() -> bool + Send + 'static) -> Self {
        let (tx, done) = std::sync::mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let cancelled = cancel.clone();
        std::thread::spawn(move || {
            let _ = tx.send(run(&|| cancelled.load(Ordering::SeqCst) || halt()));
        });
        Self { done, cancel }
    }

    /// The log summary and what came of it, if it ends within `time`. Once.
    pub fn wait(&self, time: Duration) -> Option<(String, Ran)> {
        match self.done.recv_timeout(time) {
            Ok(r) => Some(r),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => Some(Self::failed()),
        }
    }

    /// Stop it, and wait until its processes are gone. The model hears that
    /// it was stopped for `why`, unless it had already ended.
    pub fn stop(self, why: &str) -> (String, Ran) {
        self.cancel.store(true, Ordering::SeqCst);
        let (summary, mut ran) = self.done.recv().unwrap_or_else(|_| Self::failed());
        let why = format!("Command stopped: {why}");
        ran.status = ran.status.replacen(HALTED, &why, 1);
        (summary.replacen(HALTED, &why, 1), ran)
    }

    fn failed() -> (String, Ran) {
        ("Shell → failed".into(), Ran::said("The command failed inside Cube: what it did is unknown.".into()))
    }
}

/// What the model hears when the user stopped a command.
const HALTED: &str = "Command stopped: the user stopped Cube";

/// What came of a call, not yet cut to what the model is shown: a security
/// rule can need a line the cut would lose (a private key's BEGIN).
#[derive(Debug)]
pub struct Ran {
    /// How it ended, then a line for anything else the model should know.
    status: String,
    /// stdout and stderr; None when nothing ran.
    output: Option<(Text, Text)>,
    /// None when nothing ran.
    pub started_in: Option<PathBuf>,
    /// None when its shell didn't say.
    ended_in: Option<PathBuf>,
    /// None where Cube can't tell (macOS, Windows), or nothing ran.
    touched: Option<Result<Touched, String>>,
    /// The files it read and changed, for you: the model isn't shown them.
    pub files: Option<Files>,
    /// The whole command, for you, when the log summary cuts it.
    pub command: Option<String>,
}

impl Ran {
    /// Stands for the result: the same for one that is the same.
    pub(crate) fn digest(&self) -> u64 {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut h = DefaultHasher::new();
        // Where it left the shell is a result too: `cd ..`.
        (&self.status, &self.ended_in).hash(&mut h);
        if let Some((out, err)) = &self.output {
            [&out.head, &out.tail, &err.head, &err.tail].iter().for_each(|t| t.hash(&mut h));
            (out.dropped, err.dropped).hash(&mut h);
        }
        h.finish()
    }

    /// `ended` None: the timeout or a halt stopped it.
    fn new(ended: Option<String>, timeout: f64, halted: bool, stdout: Text, stderr: Text) -> Self {
        // Most programs hold back what they write to a pipe until they have a
        // few kB: a grep stopped here had found its matches and shown none.
        let lost = "Output its programs had not written out yet is lost: none shown doesn't mean none found.";
        let status = match ended {
            Some(ended) => ended,
            None if halted => HALTED.into(),
            None if timeout < TIMEOUT_MAX => format!("Command stopped after the {timeout:.0} s timeout; `timeout_s` can be up to {TIMEOUT_MAX}\n{lost}"),
            None => format!("Command stopped after the {timeout:.0} s timeout, the longest there is\n{lost}"),
        };
        Self { output: Some((stdout, stderr)), ..Self::said(status) }
    }

    /// Nothing ran, and this is why.
    fn said(why: String) -> Self {
        Self { status: why, output: None, started_in: None, ended_in: None, touched: None, files: None, command: None }
    }

    fn add(&mut self, line: &str) {
        self.status = format!("{}\n{line}", self.status);
    }

    /// The model's text: the status, then the output through `scrub`, in
    /// `SHOWN` bytes. A long stream gets what the other leaves, and stderr
    /// always has a third. One that is cut is saved, scrubbed, by `tools`.
    pub fn show(self, mut tools: Option<&mut Tools>, mut scrub: impl FnMut(&str) -> String) -> String {
        let mut r = self.status;
        if self.started_in.is_some() && let Some(line) = tools.as_mut().and_then(|t| t.follow(self.ended_in)) {
            r += &format!("\n{line}");
        }
        let Some((o, e)) = self.output else { return r };
        if o.is_empty() && e.is_empty() {
            return r + "\n(no output)";
        }
        let (o, e) = (o.map(&mut scrub), e.map(&mut scrub));
        let for_o = SHOWN - e.len().min(SHOWN / 3);
        let for_e = SHOWN - o.len().min(for_o);
        for (name, text, limit) in [("stdout", o, for_o), ("stderr", e, for_e)] {
            if !text.is_empty() {
                let path = tools.as_mut().filter(|_| text.len() > limit).and_then(|t| {
                    t.saved.write(&t.workdir, name, &text.held()).inspect_err(|e| eprintln!("Could not save the command's output: {e}")).ok()
                });
                let rest = match path {
                    Some(p) if text.dropped > 0 => format!("The first and last part of the output, longer than here, is in {}: search it, or filter the output", p.display()),
                    Some(p) => format!("The whole output is in {}: search it or read part of it", p.display()),
                    None => "To read them, filter the output or write it to a file".into(),
                };
                r += &format!("\n{name}:\n{}", text.cut(limit, &rest));
            }
        }
        r
    }

    #[cfg(test)]
    fn text(self) -> String {
        self.show(None, str::to_string)
    }
}

#[cfg(test)]
impl Tools {
    /// `approve`, then `Ready::run`: the command is stopped once `halt` holds (the
    /// user cancelled, paused or quit), as it is at its timeout.
    fn call(&mut self, args: &Value, ask: &dyn Fn(&str) -> char, halt: &dyn Fn() -> bool) -> (String, Option<Ran>) {
        match self.approve(args, ask) {
            Ok(ready) => {
                let (summary, ran) = ready.run(halt);
                (summary, Some(ran))
            }
            Err(not_run) => *not_run,
        }
    }

    /// What runs commands in the work dir.
    fn runner(&self) -> Ready {
        self.ready("", TIMEOUT, None)
    }
}

#[cfg(test)]
mod view_tests {
    use super::*;

    #[test]
    fn an_image_is_shown_once_approved() {
        let dir = std::env::temp_dir().join(format!("cube-view-{}", std::process::id()));
        let mut t = Tools::new(dir.clone(), false).unwrap();
        std::fs::write(dir.join("a.png"), include_bytes!("../../cube-frame/src/pixel.png")).unwrap();
        std::fs::write(dir.join("notes.txt"), "text").unwrap();
        let named = |p: &str| json!({ "path": p });
        let never = |q: &str| -> char { panic!("asked: {q}") };

        for args in [json!({}), named(" "), named("no.png"), named(".")] {
            assert!(matches!(t.view(&args, &never), Err(NotShown::Failed(_))), "{args}: nothing to approve");
        }
        let whole = t.folder().join("a.png").to_string_lossy().into_owned();
        assert_eq!(t.view(&named("a.png"), &|_| 'n'), Err(NotShown::Declined(whole.clone())));
        let (path, jpeg) = t.view(&named("a.png"), &|q| if q.contains(&whole) { 'y' } else { 'n' }).unwrap();
        assert!(path == whole && jpeg.starts_with(&[0xFF, 0xD8]));
        assert!(!t.session_approved);
        assert!(t.view(&named(&whole), &|_| 's').is_ok() && t.session_approved);
        assert!(t.view(&named("a.png"), &never).is_ok());
        assert!(matches!(t.view(&named("notes.txt"), &never), Err(NotShown::Failed(why)) if why.contains("notes.txt")));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn paths_are_the_shells() {
        let t = Tools::later("/scratch".into(), true).starting_in(Some("/project".into()));
        assert_eq!(t.path_of("a b.png"), Path::new("/project").join("a b.png"));
        if let Some(home) = std::env::home_dir() {
            assert_eq!(t.path_of("~/a.png"), home.join("a.png"));
        }
        assert_eq!(t.path_of("~a.png"), Path::new("/project").join("~a.png"));
    }
}

#[cfg(test)]
mod job_tests {
    use super::*;

    fn until_halted(halt: &dyn Fn() -> bool) -> (String, Ran) {
        while !halt() {
            std::thread::sleep(Duration::from_millis(5));
        }
        (format!("Shell \"x\" → {HALTED}"), Ran::said(HALTED.into()))
    }

    #[test]
    fn a_job_ends_by_itself_or_is_stopped() {
        let job = Job::start(|_| ("done".into(), Ran::said("exit 0".into())), || false);
        assert_eq!(job.wait(Duration::from_secs(5)).unwrap().1.text(), "exit 0");

        let job = Job::start(until_halted, || false);
        assert!(job.wait(Duration::from_millis(30)).is_none(), "it goes on");
        let (summary, ran) = job.stop("another shell call replaced it");
        assert_eq!(ran.text(), "Command stopped: another shell call replaced it");
        assert!(!summary.contains(HALTED), "{summary}");
    }

    #[test]
    fn pausing_stops_a_job() {
        let paused = Arc::new(AtomicBool::new(false));
        let p = paused.clone();
        let job = Job::start(until_halted, move || p.load(Ordering::SeqCst));
        paused.store(true, Ordering::SeqCst);
        assert_eq!(job.wait(Duration::from_secs(5)).unwrap().1.text(), HALTED);
    }

    /// The log line cuts a long command, and what opens under it is all of it.
    #[test]
    fn a_cut_command_can_be_read_whole() {
        let dir = std::env::temp_dir().join(format!("cube-whole-{}", std::process::id()));
        let t = Tools::new(dir.clone(), true).unwrap();
        let command = |cmd: &str| t.ready(cmd, TIMEOUT, None).run(&|| true).1.command;
        let long = format!("cd /tmp\n{}ls", "echo hello; ".repeat(20));
        assert_eq!(command(&long), Some(long.clone()));
        assert_eq!(command("ls"), None, "the line has it all");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_job_whose_thread_fails_says_so() {
        let job = Job::start(|_| panic!("on purpose"), || false);
        assert!(job.wait(Duration::from_secs(5)).unwrap().1.text().contains("failed inside Cube"));
    }
}

#[cfg(all(test, unix))]
mod process_tests {
    use super::*;

    fn shell_command(cmd: &str, timeout: f64, name: &str) -> (String, Duration) {
        halted_command(cmd, timeout, name, None)
    }

    /// As `shell_command`, halted once `after` has passed.
    fn halted_command(cmd: &str, timeout: f64, name: &str, after: Option<Duration>) -> (String, Duration) {
        let dir = std::env::temp_dir().join(format!("cube-{name}-{}", std::process::id()));
        let t = Tools::new(dir.clone(), false).unwrap();
        let start = Instant::now();
        let out = t.runner().run_shell(cmd, timeout, &|| after.is_some_and(|a| start.elapsed() > a)).text();
        let elapsed = start.elapsed();
        let _ = std::fs::remove_dir_all(dir);
        (out, elapsed)
    }

    #[test]
    fn stopping_a_job_ends_its_processes() {
        let job = Job::start(|halt| ("sleep".into(), run(Command::new("sleep").arg("38.25"), 30.0, halt)), || false);
        assert!(job.wait(Duration::from_millis(300)).is_none(), "it goes on");
        let start = Instant::now();
        let out = job.stop("another shell call replaced it").1.text();
        assert!(out.starts_with("Command stopped: another shell call replaced it"), "{out}");
        assert!(start.elapsed() < Duration::from_secs(5));
        assert_sleep_gone("38.25");
    }

    fn assert_sleep_gone(duration: &str) {
        let pattern = format!(r"(^|/)sleep {}$", duration.replace('.', "[.]"));
        let found = Command::new("pgrep").args(["-f", &pattern]).output().unwrap();
        assert_eq!(found.status.code(), Some(1), "sleep {duration}: {found:?}");
    }

    #[test]
    fn open_pipe_does_not_hide_partial_output() {
        use std::io::Write;
        use std::os::fd::OwnedFd;

        // Keep the writer open as if a process had left the group.
        let (reader, mut writer) = std::io::pipe().unwrap();
        writer.write_all(b"partial").unwrap();
        let mut child = Command::new("true").process_group(0).stderr(Stdio::piped()).spawn().unwrap();
        child.stdout = Some(OwnedFd::from(reader).into());
        let start = Instant::now();
        let out = collect(child, 10.0, &|| false, None).text();
        assert!(start.elapsed() < Duration::from_secs(3));
        assert!(out.contains("pipe stayed open") && out.contains("stdout:\npartial"), "{out}");
    }

    fn sleeping(duration: &str) -> bool {
        let pattern = format!(r"(^|/)sleep {}$", duration.replace('.', "[.]"));
        Command::new("pgrep").args(["-f", &pattern]).output().unwrap().status.success()
    }

    /// What Cube's commands started ends with Cube, killed outright or not,
    /// unless you said to leave it. This test binary plays every part: the
    /// test starts it as Cube (`CUBE_TEST_ENDS`), whose watcher starts it as
    /// `cube stop_left TOKEN`, which to a test binary is this test's name.
    #[test]
    fn stop_left() {
        #[cfg(target_os = "macos")]
        if let Some(token) = std::env::args().skip_while(|a| a != platform::left::STOP).nth(1).filter(|t| t.starts_with(|c: char| c.is_ascii_digit())) {
            return platform::left::stop(&token);
        }
        // A group of its own, and deaf to SIGTERM: out of reach of `stop`. The
        // command ends once it is: W closes when `sleep` starts.
        let detach = |s: &str| format!("perl -e 'pipe R, W; if (!fork) {{ setpgrp; $SIG{{TERM}} = \"IGNORE\"; exec \"sleep\", \"{s}\" }} close W; <R>' >/dev/null 2>&1");
        if let Ok(ends) = std::env::var("CUBE_TEST_ENDS") {
            let t = Tools::new(std::env::temp_dir().join(format!("cube-ends-{}", std::process::id())), false).unwrap();
            let [running, left] = [1, 2].map(|i| format!("4{i}.{ends}"));
            t.runner().run_shell(&detach(&left), 10.0, &|| false);
            println!("left {:?}", platform::session::left_running());
            if ends.starts_with('3') {
                platform::session::leave_running();
                std::process::exit(0);
            }
            t.runner().run_shell(&format!("sleep {running}"), 40.0, &|| false);
            return;
        }
        #[cfg(target_os = "linux")]
        if find("bwrap").is_none() {
            return;
        }
        std::thread::scope(|s| {
            for (way, signal) in [(1, libc::SIGKILL), (2, libc::SIGTERM), (3, 0)] {
                s.spawn(move || {
                    // This run's own, so two at once don't mistake each other's.
                    let ends = &format!("{way}{}", std::process::id());
                    let mut cube = Command::new(std::env::current_exe().unwrap())
                        .args(["--exact", "tools::process_tests::stop_left", "--nocapture"])
                        .env("CUBE_TEST_ENDS", ends)
                        .stdout(Stdio::piped())
                        .spawn()
                        .unwrap();
                    let [running, left] = [1, 2].map(|i| format!("4{i}.{ends}"));
                    let within = |secs: u64, done: &dyn Fn() -> bool| {
                        let end = Instant::now() + Duration::from_secs(secs);
                        while !done() && Instant::now() < end {
                            std::thread::sleep(Duration::from_millis(50));
                        }
                        done()
                    };
                    if signal != 0 {
                        assert!(within(10, &|| sleeping(&running)), "{ends}: the command runs");
                        unsafe { libc::kill(cube.id() as i32, signal) };
                    }
                    cube.wait().unwrap();
                    let mut said = String::new();
                    cube.stdout.take().unwrap().read_to_string(&mut said).unwrap();
                    let outlives = cfg!(target_os = "macos");
                    assert_eq!(said.contains(&format!("left [\"sleep {left}\"]")), outlives, "{ends}: {said}");
                    if signal != 0 {
                        assert!(within(6, &|| !sleeping(&running) && !sleeping(&left)), "{ends}: all stopped");
                    } else {
                        std::thread::sleep(Duration::from_secs(3));
                        assert_eq!(sleeping(&left), outlives, "left as told");
                        let _ = Command::new("pkill").args(["-9", "-f", &format!("^sleep {left}$")]).status();
                    }
                });
            }
        });
    }

    pub(super) fn background() {
        let (out, elapsed) = shell_command("echo hi; sleep 37.3 &", 10.0, "background");
        assert_sleep_gone("37.3");
        assert!(elapsed < Duration::from_secs(3), "{elapsed:?}");
        assert!(out.starts_with("exit 0\nBackground processes") && out.contains("stdout:\nhi\n"), "{out}");
    }

    pub(super) fn timeout() {
        let (out, elapsed) = shell_command("echo before; sleep 38.4; echo after", 1.0, "timeout");
        assert_sleep_gone("38.4");
        assert!((1.0..3.0).contains(&elapsed.as_secs_f64()), "{elapsed:?}");
        assert!(out.starts_with("Command stopped after the 1 s timeout") && out.contains("\nProcesses still running"), "{out}");
        assert!(out.contains("stdout:\nbefore\n") && !out.contains("\nafter"), "{out}");
    }

    pub(super) fn halted() {
        let (out, elapsed) = halted_command("echo before; sleep 39.5; echo after", 30.0, "halted", Some(Duration::from_millis(500)));
        assert_sleep_gone("39.5");
        assert!(elapsed < Duration::from_secs(3), "{elapsed:?}");
        assert!(out.starts_with("Command stopped: the user stopped Cube\nIts processes were stopped."), "{out}");
        assert!(out.contains("stdout:\nbefore\n") && !out.contains("\nafter"), "{out}");
    }

    pub(super) fn normal() {
        let (out, _) = shell_command("echo hi; echo err >&2; exit 7", 10.0, "normal");
        assert_eq!(out, "exit 7\nstdout:\nhi\n\nstderr:\nerr\n");
    }

    /// The end of a long output is where the error is, and a command that
    /// prints without end is held in bounded memory.
    pub(super) fn long_output() {
        let (out, _) = shell_command("seq 1 20000; echo 'error: last line' >&2; exit 1", 10.0, "long");
        assert!(out.starts_with("exit 1\nstdout:\n1\n2\n") && out.contains("bytes cut here"), "{out}");
        assert!(out.contains("\n20000\n") && out.ends_with("stderr:\nerror: last line\n"), "{out}");
        assert!(out.len() < SHOWN + 300, "{}", out.len());
        let (out, _) = shell_command("yes", 1.0, "endless");
        let shown = out.split_once("stdout:\n").map_or(0, |(_, o)| o.len());
        assert!(out.contains("timeout") && out.contains("bytes cut here") && shown < SHOWN + 300, "{shown}");
    }

    pub(super) fn progress_and_no_output() {
        let (out, _) = shell_command("for i in $(seq 1 900); do printf '\\r%d%%' $i; done; echo; echo ok", 10.0, "progress");
        assert_eq!(out, "exit 0\nstdout:\n900%\nok\n");
        let (out, _) = shell_command("true", 10.0, "quiet");
        assert_eq!(out, "exit 0\n(no output)");
    }

    /// Without a terminal a prompt fails at once. Meaningful only when the
    /// tests run in one (without one it always failed).
    pub(super) fn no_terminal() {
        let (out, elapsed) = shell_command("if read x </dev/tty; then echo read; else echo none; fi", 10.0, "tty");
        assert!(elapsed < Duration::from_secs(3) && out.contains("stdout:\nnone\n"), "{elapsed:?} {out}");
    }

    /// A command that can't say where it ended leaves the folder as it was.
    /// What the shell is asked to do at its end shows in nothing it prints.
    pub(super) fn telling_the_folder() {
        let dir = std::env::temp_dir().join(format!("cube-telling-{}", std::process::id()));
        let mut t = Tools::new(dir.clone(), true).unwrap();
        let mut sh = |cmd: &str| t.call(&json!({"command": cmd, "timeout_s": 1}), &|_| 'y', &|| false).1.unwrap().show(Some(&mut t), str::to_string);
        for cmd in ["cd /; exec true", "cd /; kill -9 $$", "cd /; sleep 36.5", "mkdir x; cd x; rmdir ../x"] {
            let out = sh(cmd);
            assert!(out.contains(&format!("starts in {}", dir.canonicalize().unwrap().display())), "{cmd}: {out}");
        }
        assert_eq!(sh("set -ex; (cd /; exit 3)").lines().next(), Some("exit 3"));
        assert_eq!(sh("set -x; true"), "exit 0\nstderr:\n+ true\n".replace("+ true", if cfg!(target_os = "macos") { "+zsh:1> true" } else { "+ true" }));
        assert!(sh("nosuch-command").contains(if cfg!(target_os = "macos") { "zsh:1:" } else { "line 1:" }), "line numbers are the command's");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Writes land outside the work dir: in home, and in the real temp dir.
    pub(super) fn writes_anywhere() {
        let probe = |dir: PathBuf| dir.join(format!(".cube-shell-write-{}", std::process::id()));
        let home = probe(std::env::var_os("HOME").unwrap().into());
        let temp = probe(std::env::temp_dir());
        let (out, _) = shell_command(&format!("echo hi > '{}' && echo hi > '{}'", home.display(), temp.display()), 10.0, "anywhere");
        let wrote = [&home, &temp].map(|p| std::fs::read_to_string(p).ok());
        let _ = std::fs::remove_file(&home);
        let _ = std::fs::remove_file(&temp);
        assert_eq!(wrote, [Some("hi\n".to_string()), Some("hi\n".to_string())], "{out}");
    }
}

#[cfg(all(test, target_os = "linux"))]
mod linux_tests {
    use super::*;

    #[test]
    fn stops_background_processes_on_exit() {
        if find("bwrap").is_none() {
            return;
        }
        process_tests::background();
    }

    #[test]
    fn stops_grandchildren_on_timeout() {
        if find("bwrap").is_none() {
            return;
        }
        process_tests::timeout();
    }

    #[test]
    fn stops_grandchildren_when_halted() {
        if find("bwrap").is_none() {
            return;
        }
        process_tests::halted();
    }

    #[test]
    fn preserves_output_and_exit_code() {
        if find("bwrap").is_none() {
            return;
        }
        process_tests::normal();
    }

    #[test]
    fn writes_anywhere() {
        if find("bwrap").is_none() {
            return;
        }
        process_tests::writes_anywhere();
    }

    #[test]
    fn output_is_shown_from_both_ends() {
        if find("bwrap").is_none() {
            return;
        }
        process_tests::long_output();
        process_tests::progress_and_no_output();
    }

    #[test]
    fn prompts_find_no_terminal() {
        if find("bwrap").is_none() {
            return;
        }
        process_tests::no_terminal();
    }

    #[test]
    fn a_folder_that_is_not_told_stays() {
        if find("bwrap").is_none() {
            return;
        }
        process_tests::telling_the_folder();
    }
}

/// The files a command touched, through the same bwrap as every command.
#[cfg(all(test, target_os = "linux"))]
mod files_tests {
    use super::*;

    /// Run `cmd` in a folder where `setup` ran first: what the audit log gets
    /// of that folder's files, and what the model reads. Files elsewhere vary:
    /// a program on PATH can be a script, which is read.
    fn touched(name: &str, setup: &str, cmd: &str) -> Option<(Value, String)> {
        find("bwrap")?;
        let dir = std::env::temp_dir().join(format!("cube-files-{name}-{}", std::process::id()));
        let t = Tools::new(dir.clone(), false).unwrap();
        assert!(Command::new("sh").args(["-c", setup]).current_dir(&t.workdir).status().unwrap().success());
        let mut ran = t.runner().run_shell(cmd, 10.0, &|| false);
        let mut log = ran.files.take().unwrap().log;
        let here = format!("{}/", t.workdir.display());
        for paths in log.as_object_mut().unwrap().values_mut().filter_map(Value::as_array_mut) {
            *paths = paths.iter().filter_map(|p| p.as_str()?.strip_prefix(&here).map(Value::from)).collect();
        }
        log.as_object_mut().unwrap().retain(|_, v| v != &json!([]));
        let _ = std::fs::remove_dir_all(dir);
        Some((log, ran.text()))
    }

    #[test]
    fn a_file_is_listed_by_what_came_of_it() {
        let setup = "mkdir -p d/in real; ln -s real link; for f in in old over gone d/in/f real/x same; do echo a >$f; done";
        let cmd = "cat in >new; sed -i s/a/b/ old; echo c >over; rm gone; mv d e; echo b >>link/x; echo tmp >t; rm t; : >>same; cat missing; (cd real && echo 1 >'ü 1')";
        let Some((log, _)) = touched("kinds", setup, cmd) else { return };
        assert_eq!(log, json!({
            "changed": ["old", "over", "real/x"],
            "created": ["e/", "new", "real/ü 1"],
            "deleted": ["d/", "gone"],
            "read": ["in"],
        }));
    }

    /// Whatever opens the file: a script in another language, many at once, or
    /// a process that is stopped with the command.
    #[test]
    fn what_a_command_starts_is_followed_too() {
        let cmd = "perl -e 'open F, \">\", \"by-perl\"'; seq 40 | xargs -P8 -I{} sh -c 'echo {} >t{}; rm t{}'; sh -c 'echo x >late; exec sleep 41.75' & while ! [ -s late ]; do sleep 0.01; done";
        let Some((log, out)) = touched("started", "true", cmd) else { return };
        assert_eq!(log, json!({"created": ["by-perl", "late"]}));
        assert!(out.starts_with("exit 0\nBackground processes"), "{out}");
    }

    /// io_uring would open files unseen, so programs are told it isn't there.
    #[test]
    fn io_uring_is_off() {
        let call = platform::files::IO_URING_SETUP;
        let Some((_, out)) = touched("uring", "true", &format!("perl -e '$b = \"\\0\" x 120; print syscall({call}, 4, $b), \" \", $!{{ENOSYS}} ? \"none\" : \"other\"'")) else { return };
        assert!(out.contains("stdout:\n-1 none"), "{out}");
    }

    /// A command runs whether or not it can be followed: one in a command that
    /// is followed can't be (its filter takes no second listener).
    #[test]
    fn a_command_that_cannot_be_followed_still_runs() {
        if std::env::var_os("CUBE_TEST_FOLLOWED").is_some() {
            let mut ran = run(Command::new("sh").args(["-c", "echo ran"]), 10.0, &|| false);
            println!("inner {:?} {}", ran.touched.take().unwrap(), ran.text());
            return;
        }
        let me = std::env::current_exe().unwrap();
        let cmd = format!("CUBE_TEST_FOLLOWED=1 '{}' --exact tools::files_tests::a_command_that_cannot_be_followed_still_runs --nocapture", me.display());
        let Some((_, out)) = touched("nested", "true", &cmd) else { return };
        assert!(out.contains("inner Err(") && out.contains("exit 0\nstdout:\nran\n"), "{out}");
    }
}

#[cfg(all(test, target_os = "linux"))]
mod linux_shell_tests {
    use super::*;

    #[test]
    fn shell_is_found_and_startup_files_are_skipped() {
        assert!(Path::new(&shell().path).is_file(), "{}", shell().path.display());
        if find("bwrap").is_none() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("cube-rc-{}", std::process::id()));
        let t = Tools::new(dir.clone(), false).unwrap();
        let mut c = t.runner().command("echo \"[${BASH_ENV-}${ENV-}]\"").unwrap();
        let out = run(&mut c, 10.0, &|| false).text();
        assert!(out.starts_with("exit 0") && out.contains("[]"), "BASH_ENV and ENV unset: {out}");
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[cfg(all(test, target_os = "macos"))]
mod macos_tests {
    use super::*;

    #[test]
    fn stops_background_processes_on_exit() {
        process_tests::background();
    }

    #[test]
    fn stops_grandchildren_on_timeout() {
        process_tests::timeout();
    }

    #[test]
    fn stops_grandchildren_when_halted() {
        process_tests::halted();
    }

    #[test]
    fn preserves_output_and_exit_code() {
        process_tests::normal();
    }

    #[test]
    fn writes_anywhere() {
        process_tests::writes_anywhere();
    }

    #[test]
    fn output_is_shown_from_both_ends() {
        process_tests::long_output();
        process_tests::progress_and_no_output();
    }

    #[test]
    fn prompts_find_no_terminal() {
        process_tests::no_terminal();
    }

    #[test]
    fn a_folder_that_is_not_told_stays() {
        process_tests::telling_the_folder();
    }

    #[test]
    fn user_zsh_startup_files_are_skipped() {
        let dir = std::env::temp_dir().join(format!("cube-rc-{}", std::process::id()));
        let zdot = dir.join("zdot");
        std::fs::create_dir_all(&zdot).unwrap();
        std::fs::write(zdot.join(".zshenv"), "echo LOADED_ZSHENV\n").unwrap();
        let t = Tools::new(dir.join("work"), false).unwrap();
        let mut c = t.runner().command("echo ran").unwrap();
        c.env("ZDOTDIR", &zdot);
        let out = run(&mut c, 10.0, &|| false).text();
        assert!(out.starts_with("exit 0") && out.contains("ran") && !out.contains("LOADED_ZSHENV"), "{out}");
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A command reaches a server on this machine, as the user's own would.
    #[test]
    fn commands_have_the_network() {
        #[cfg(target_os = "linux")]
        if find("bwrap").is_none() {
            return;
        }
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let dir = std::env::temp_dir().join(format!("cube-net-{}", std::process::id()));
        let t = Tools::new(dir.clone(), false).unwrap();
        // The backlog takes the connection: nothing has to accept it.
        let connect = if cfg!(windows) {
            format!("(New-Object Net.Sockets.TcpClient('127.0.0.1', {port})).Connected")
        } else {
            format!("perl -MIO::Socket::INET -e 'print IO::Socket::INET->new(\"127.0.0.1:{port}\") ? \"True\" : \"failed: $@\"'")
        };
        let out = t.runner().run_shell(&connect, 20.0, &|| false).text();
        let _ = std::fs::remove_dir_all(dir);
        assert!(out.starts_with("exit 0") && out.contains("True"), "{out}");
    }

    /// `cd` lasts, approvals show where a command would run, and the model
    /// hears of each move.
    #[test]
    fn a_command_starts_where_the_last_one_ended() {
        #[cfg(target_os = "linux")]
        if find("bwrap").is_none() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("cube-folder's {}", std::process::id()));
        let mut t = Tools::new(dir.clone(), false).unwrap();
        let (work, sub) = (t.workdir.clone(), t.workdir.join("a b"));
        let asked = std::cell::RefCell::new(String::new());
        let sh = |t: &mut Tools, cmd: &str| {
            let ask = |q: &str| { *asked.borrow_mut() = q.into(); 'y' };
            let ran = t.call(&json!({"command": cmd}), &ask, &|| false).1.unwrap();
            (ran.show(Some(t), str::to_string).replace('\r', ""), asked.borrow().clone())
        };
        let moved = |to: &Path| format!("The next command starts in {}", to.display());

        let (out, asked_in) = sh(&mut t, if cfg!(windows) { "mkdir 'a b' | Out-Null; cd 'a b'" } else { "mkdir 'a b'; cd 'a b'" });
        assert!(out.starts_with("exit 0") && out.contains(&moved(&sub)), "{out}");
        assert!(asked_in.contains(&format!("Working directory · {}\n", work.display())), "{asked_in}");
        let (out, asked_in) = sh(&mut t, "echo hi > here.txt");
        assert!(sub.join("here.txt").exists() && !out.contains("next command"), "stays, and says nothing: {out}");
        assert!(asked_in.contains(&format!("Working directory · {}\n", sub.display())), "{asked_in}");
        // A failed command moves too, and its exit code is its own.
        let (out, _) = sh(&mut t, "cd ..; ls nowhere");
        assert!(!out.starts_with("exit 0") && out.contains(&moved(&work)), "{out}");
        assert_eq!(std::fs::read_dir(&work).unwrap().count(), 1, "nothing of Cube's stays behind");

        // Its folder is gone: not run in another one.
        sh(&mut t, "cd 'a b'");
        std::fs::remove_dir_all(&sub).unwrap();
        let (out, _) = sh(&mut t, "echo hi > elsewhere.txt");
        assert!(out.starts_with("Not run") && out.contains(&moved(&work)) && !work.join("elsewhere.txt").exists(), "{out}");
        let (out, _) = sh(&mut t, "echo hi > elsewhere.txt");
        assert!(out.starts_with("exit 0") && work.join("elsewhere.txt").exists(), "{out}");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The first command starts where Cube was told to, and the model hears
    /// of the work dir as the place for temporary files.
    #[test]
    fn the_first_command_starts_where_cube_did() {
        let (scratch, here) = (Path::new("/scratch"), launched().unwrap());
        let said = |start: &Path| schema(start, scratch)["function"]["description"].as_str().unwrap().to_string();
        assert!(said(&here).contains(&format!("The first starts in {}, where the user started Cube. Put temporary files in /scratch instead.", here.display())));
        assert!(said(Path::new("/other")).contains("The first starts in /other, which the user chose."));
        assert!(said(scratch).contains("The first starts in /scratch, an empty directory"));

        #[cfg(target_os = "linux")]
        if find("bwrap").is_none() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("cube-start-{}", std::process::id()));
        let start = dir.join("project");
        std::fs::create_dir_all(&start).unwrap();
        let mut t = Tools::later(dir.join("work"), true).starting_in(Some(start.clone()));
        assert_eq!((t.folder(), t.left_in()), (&*start, None), "nothing to go on in yet");
        let ran = t.call(&json!({"command": "echo hi > f.txt"}), &|_| 'n', &|| false).1.unwrap();
        ran.show(Some(&mut t), str::to_string);
        assert!(start.join("f.txt").exists() && t.left_in().is_some());
        assert_eq!(std::fs::read_dir(dir.join("work")).unwrap().count(), 0, "there, and empty");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn approval_once_session_or_no() {
        let dir = std::env::temp_dir().join(format!("cube-tools-{}", std::process::id()));
        let mut t = Tools::new(dir.clone(), false).unwrap();
        // Windows PowerShell 5.1 has no `&&`.
        let write = if cfg!(windows) { "Set-Content f.txt hi; Get-Content f.txt" } else { "echo hi > f.txt && cat f.txt" };
        let args = json!({"command": write});
        let (summary, result) = t.call(&args, &|_| 'n', &|| false);
        assert!(result.is_none() && summary.ends_with("skipped") && !dir.join("f.txt").exists());
        let (_, result) = t.call(&args, &|_| 's', &|| false);
        let result = result.unwrap().text();
        assert!(result.starts_with("exit 0") && result.contains("hi"), "{result}");
        assert!(t.session_approved, "'s' trusts the rest of the session");
        let (_, result) = t.call(&json!({"command": "echo again"}), &|_| panic!("not asked again"), &|| false);
        assert!(result.unwrap().text().contains("again"));
        // Stopped by then: approved, but not started.
        let (_, result) = t.call(&json!({"command": "echo late > late.txt"}), &|_| 'y', &|| true);
        assert_eq!(result.unwrap().text(), format!("{HALTED}: it was not run"));
        assert!(!dir.join("late.txt").exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Bad arguments go back to the model without asking you, and what it
    /// asked for that the tool doesn't do is said.
    #[test]
    fn unusable_arguments_are_reported_not_asked_about() {
        let dir = std::env::temp_dir().join(format!("cube-args-{}", std::process::id()));
        let mut t = Tools::new(dir.clone(), false).unwrap();
        for args in [json!({}), json!({"command": "  "}), json!({"script": "echo hi"}), json!({"command": ["echo", "hi"]}), json!({"command": "echo hi", "timeout_s": "soon"})] {
            let (summary, result) = t.call(&args, &|q| panic!("asked: {q}"), &|| false);
            assert!(result.unwrap().text().starts_with("Not run: ") && summary.contains("not run"), "{args}");
        }
        let (_, result) = t.call(&json!({"cmd": "echo hi", "timeout_s": "20", "workdir": "/x"}), &|_| 'y', &|| false);
        let result = result.unwrap().text();
        assert_eq!(result.replace('\r', ""), "exit 0\nIgnored, not arguments of `shell`: workdir.\nstdout:\nhi\n");
        let _ = std::fs::remove_dir_all(dir);
        assert_eq!(read_args(&json!({"command": "x", "timeout_s": 9999})), Ok(("x", 600.0)));
        assert_eq!(read_args(&json!({"command": "x"})), Ok(("x", 30.0)));
    }

    #[test]
    fn an_approval_shows_what_runs() {
        let dir = std::env::temp_dir().join(format!("cube-shown-{}", std::process::id()));
        let mut t = Tools::new(dir.clone(), false).unwrap();
        let asked = std::cell::RefCell::new(String::new());
        let ask = |q: &str| { *asked.borrow_mut() = q.into(); 'n' };
        t.call(&json!({"command": "rm -rf x\r\u{1b}[2Kecho \u{202e}safe\n\tls é", "timeout_s": 300}), &ask, &|| false);
        let q = asked.borrow();
        assert!(q.ends_with("Time limit · 300 s\n\nrm -rf x\\u{d}\\u{1b}[2Kecho \\u{202e}safe\n\tls é"), "{q}");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Whichever stream is long, the other is whole; both long, stderr has a third.
    #[test]
    fn the_streams_share_the_room() {
        let text = |n: usize| Text { head: "x".repeat(n), ..Text::default() };
        let ok = |o, e| Ran::new(Some("exit 0".into()), 30.0, false, text(o), text(e)).text();
        let stderr = |r: &str| r.split_once("\nstderr:\n").unwrap().1.len();
        assert_eq!(stderr(&ok(2 * SHOWN, 1500)), 1500);
        assert!(!ok(500, SHOWN - 600).contains("cut here"));
        assert!((SHOWN / 3..SHOWN / 3 + 200).contains(&stderr(&ok(2 * SHOWN, 2 * SHOWN))));
    }

    /// The cut would lose a key's BEGIN line and show the rest of the key.
    #[test]
    fn a_secret_is_hidden_before_the_cut() {
        let key = format!("-----BEGIN OPENSSH PRIVATE KEY-----\n{}-----END OPENSSH PRIVATE KEY-----\n", "c2VjcmV0\n".repeat(SHOWN / 9));
        let out = Text { head: "log\n".repeat(SHOWN / 4) + &key + "after\n", ..Text::default() };
        let dir = std::env::temp_dir().join(format!("cube-saved-{}", std::process::id()));
        let mut t = Tools::new(dir.clone(), false).unwrap();
        let mut transcript = cube_llm::transcript::Transcript::new("", cube_llm::Ttl::Short);
        let ran = Ran::new(Some("exit 0".into()), 30.0, false, out, Text::default());
        crate::agent::note_shell(&mut transcript, &crate::security::Guard::new(&crate::config::Config::default().rules()), "Shell".into(), Some(ran), Some(&mut t));
        let seen = format!("{transcript:?}");
        assert!(!seen.contains("c2VjcmV0") && seen.contains("[redacted]") && seen.contains("after"), "{seen}");
        let file = t.saved.files[0].clone();
        assert!(seen.contains(&file.file_name().unwrap().to_string_lossy().into_owned()), "{seen}");
        let whole = std::fs::read_to_string(&file).unwrap();
        assert!(!whole.contains("c2VjcmV0") && whole.contains("[redacted]") && whole.ends_with("after\n"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
        }
        for _ in 0..SAVED_MAX {
            t.saved.write(&dir, "stdout", "x").unwrap();
        }
        assert!(!file.exists() && std::fs::read_dir(&dir).unwrap().count() == SAVED_MAX, "the oldest went");
        drop(t);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "the files end with the session");
        let _ = std::fs::remove_dir_all(dir);
    }
}
