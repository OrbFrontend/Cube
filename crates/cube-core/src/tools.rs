//! The code tool (the pi lesson): the model can write and run code, not
//! only click. One tool, `shell`: reading and writing files, scripting apps
//! (`osascript` on macOS) and everything else go through it. Every call is
//! shown and approved (once / this session, or trusted for full auto), and
//! audited by the caller.
//!
//! Commands start in the work dir and read and write whatever the user can:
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
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, OnceLock};
#[cfg(unix)]
use std::time::Instant;
use std::time::Duration;

use platform::output::Text;
#[cfg(unix)]
use platform::output::{Output, settle_lines};
use serde_json::{Value, json};

pub struct Tools {
    pub workdir: PathBuf,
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
        let mut o = std::fs::OpenOptions::new();
        // Never through a file or link that is already there.
        o.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
        let mut f = o.open(&path)?;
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

/// Seconds a command gets, and the most it can ask for.
const TIMEOUT: f64 = 30.0;
const TIMEOUT_MAX: f64 = 600.0;

/// Bytes of output the model is shown: about 4k tokens.
const SHOWN: usize = 12_000;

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

/// The model is told where the user started Cube, often the project they mean:
/// from the empty work dir alone it searched all of home for it.
pub fn schema() -> Value {
    let scripting = if cfg!(target_os = "macos") { " `osascript` scripts apps directly (AppleScript or JXA)." } else { "" };
    let started = std::env::current_dir().map(|d| format!(" The user started Cube in {}.", d.display())).unwrap_or_default();
    json!({"type":"function","function":{"name":NAME,
        "description":format!("Run a command in a fresh {} shell. Commands share a working directory, initially empty unless chosen by the user.{started} Can read and write user files anywhere and access the network.{scripting} No terminal or input. Don't rely on background processes surviving. Returns exit status, stdout and stderr. Long output shows both ends and a path to the rest.", shell().name),
        "parameters":{"type":"object","required":["command"],"properties":{
            "command":{"type":"string","minLength":1},"timeout_s":{"type":"number","description":format!("1–{TIMEOUT_MAX}, default {TIMEOUT}")}}}}})
}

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
fn visible(cmd: &str) -> String {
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
        std::fs::create_dir_all(&workdir).map_err(|e| format!("Could not create the shell working directory {}: {e}", workdir.display()))?;
        let workdir = workdir.canonicalize().map_err(|e| e.to_string())?;
        // Without the `\\?\` that canonicalize adds: approvals show this path.
        #[cfg(windows)]
        let workdir = platform::shell::plain_path(&workdir);
        Ok(Self { workdir, session_approved, saved: Saved::default() })
    }

    /// The log summary and what came of the command. None means approval
    /// didn't come through. The command is stopped once `halt` holds (the
    /// user cancelled, paused or quit), as it is at its timeout.
    pub fn call(&mut self, args: &Value, ask: &dyn Fn(&str) -> char, halt: &dyn Fn() -> bool) -> (String, Option<Ran>) {
        match self.approve(args, ask) {
            Ok(ready) => {
                let (summary, ran) = ready.run(halt);
                (summary, Some(ran))
            }
            Err(not_run) => *not_run,
        }
    }

    /// The command of a call, approved and ready to run. Err: as `call`
    /// returns it, for one that doesn't run.
    pub fn approve(&mut self, args: &Value, ask: &dyn Fn(&str) -> char) -> Result<Ready, Box<(String, Option<Ran>)>> {
        let (cmd, timeout) = read_args(args).map_err(|e| Box::new(("Shell → not run, unusable arguments".to_string(), Some(Ran::said(e)))))?;
        if !self.session_approved {
            let limit = if timeout > TIMEOUT { format!("\nTime limit · {timeout:.0} s") } else { String::new() };
            let q = format!("Run this shell command?\nWorking directory · {}{limit}\n\n{}", self.workdir.display(), visible(cmd));
            match ask(&q) {
                'y' => {}
                's' => self.session_approved = true,
                _ => return Err(Box::new((format!("Shell {cmd:?} → skipped"), None))),
            }
        }
        Ok(Ready { cmd: cmd.into(), timeout, workdir: self.workdir.clone(), note: unknown_args(args) })
    }
}

/// An approved command. It needs nothing of `Tools`, so it can run on a
/// thread of its own (`Job`).
pub struct Ready {
    cmd: String,
    timeout: f64,
    workdir: PathBuf,
    /// What the model should know about its arguments.
    note: Option<String>,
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
        (summary, r)
    }

    /// The start of the command, for a log line.
    pub fn name(&self) -> String {
        truncate(&self.cmd, 80)
    }

    /// Everything allowed, and the mark that says whose command this is.
    #[cfg(target_os = "macos")]
    fn profile(&self) -> String {
        format!("(version 1)\n(allow default)\n{}", platform::left::rule())
    }

    #[cfg(unix)]
    fn run_shell(&self, cmd: &str, timeout: f64, halt: &dyn Fn() -> bool) -> Ran {
        match self.command(cmd) {
            Ok(mut c) => run(&mut c, timeout, halt),
            Err(e) => Ran::said(e),
        }
    }

    #[cfg(windows)]
    fn run_shell(&self, cmd: &str, timeout: f64, halt: &dyn Fn() -> bool) -> Ran {
        match platform::shell::run(cmd, &self.workdir, Duration::from_secs_f64(timeout), halt) {
            Ok(o) => Ran::new(o.code.map(|c| format!("exit {c}")), timeout, o.halted, o.stdout, o.stderr),
            Err(e) => Ran::said(e),
        }
    }

    /// The shell running `cmd`, not yet started.
    #[cfg(target_os = "macos")]
    fn command(&self, cmd: &str) -> Result<Command, String> {
        let sh = shell();
        let mut c = Command::new("/usr/bin/sandbox-exec");
        c.args(["-p", &self.profile()]).arg(&sh.path).args(sh.args).arg(cmd).current_dir(&self.workdir);
        Ok(c)
    }

    /// bwrap arguments: the root writable (the real /tmp too), the user's
    /// network, its own PIDs so a timeout can end them all, a new session (no
    /// TIOCSTI into our tty).
    #[cfg(target_os = "linux")]
    fn sandbox_args(&self) -> Vec<String> {
        let w = self.workdir.display().to_string();
        [
            "--bind", "/", "/", "--dev", "/dev", "--proc", "/proc",
            "--chdir", &w, "--die-with-parent", "--new-session", "--unshare-pid", "--as-pid-1",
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
        c.args(self.sandbox_args()).arg("--").arg(&sh.path).args(sh.args).arg(init).arg(&sh.path).args(sh.args).arg(cmd);
        c.current_dir(&self.workdir).env_remove("BASH_ENV").env_remove("ENV");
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
}

impl Ran {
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
        Self { status, output: Some((stdout, stderr)) }
    }

    /// Nothing ran, and this is why.
    fn said(why: String) -> Self {
        Self { status: why, output: None }
    }

    fn add(&mut self, line: &str) {
        self.status = format!("{}\n{line}", self.status);
    }

    /// The model's text: the status, then the output through `scrub`, in
    /// `SHOWN` bytes. A long stream gets what the other leaves, and stderr
    /// always has a third. One that is cut is saved, scrubbed, by `tools`.
    pub fn show(self, mut tools: Option<&mut Tools>, mut scrub: impl FnMut(&str) -> String) -> String {
        let mut r = self.status;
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
    /// What runs commands in the work dir.
    fn ready(&self) -> Ready {
        Ready { cmd: String::new(), timeout: TIMEOUT, workdir: self.workdir.clone(), note: None }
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
        let out = t.ready().run_shell(cmd, timeout, &|| after.is_some_and(|a| start.elapsed() > a)).text();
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
            t.ready().run_shell(&detach(&left), 10.0, &|| false);
            println!("left {:?}", platform::session::left_running());
            if ends.starts_with('3') {
                platform::session::leave_running();
                std::process::exit(0);
            }
            t.ready().run_shell(&format!("sleep {running}"), 40.0, &|| false);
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
        let (out, _) = shell_command("seq 1 5000; echo 'error: last line' >&2; exit 1", 10.0, "long");
        assert!(out.starts_with("exit 1\nstdout:\n1\n2\n") && out.contains("bytes cut here"), "{out}");
        assert!(out.contains("\n5000\n") && out.ends_with("stderr:\nerror: last line\n"), "{out}");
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
    fn starts_in_the_work_dir() {
        if find("bwrap").is_none() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("cube-workdir-{}", std::process::id()));
        let t = Tools::new(dir.clone(), false).unwrap();
        let out = t.ready().run_shell("echo hi > inside.txt && cat inside.txt", 10.0, &|| false).text();
        assert!(out.contains("hi"), "{out}");
        assert!(dir.join("inside.txt").exists());
        let _ = std::fs::remove_dir_all(dir);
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
        let mut c = t.ready().command("echo \"[${BASH_ENV-}${ENV-}]\"").unwrap();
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
    fn user_zsh_startup_files_are_skipped() {
        let dir = std::env::temp_dir().join(format!("cube-rc-{}", std::process::id()));
        let zdot = dir.join("zdot");
        std::fs::create_dir_all(&zdot).unwrap();
        std::fs::write(zdot.join(".zshenv"), "echo LOADED_ZSHENV\n").unwrap();
        let t = Tools::new(dir.join("work"), false).unwrap();
        let mut c = t.ready().command("echo ran").unwrap();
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
        let out = t.ready().run_shell(&connect, 20.0, &|| false).text();
        let _ = std::fs::remove_dir_all(dir);
        assert!(out.starts_with("exit 0") && out.contains("True"), "{out}");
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
        assert_eq!(stderr(&ok(50_000, 1500)), 1500);
        assert!(!ok(500, 11_400).contains("cut here"));
        assert!((4000..4200).contains(&stderr(&ok(50_000, 50_000))));
    }

    /// The cut would lose a key's BEGIN line and show the rest of the key.
    #[test]
    fn a_secret_is_hidden_before_the_cut() {
        let key = format!("-----BEGIN OPENSSH PRIVATE KEY-----\n{}-----END OPENSSH PRIVATE KEY-----\n", "c2VjcmV0\n".repeat(700));
        let out = Text { head: "log\n".repeat(3000) + &key + "after\n", ..Text::default() };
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
