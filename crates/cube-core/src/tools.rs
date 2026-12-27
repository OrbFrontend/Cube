//! The code tool (the pi lesson): the model can write and run code, not
//! only click. One tool, `shell`: reading and writing files, scripting apps
//! (`osascript` on macOS) and everything else go through it. Every call is
//! shown and approved (once / this session, or trusted for full auto), and
//! audited by the caller.
//!
//! The first command starts where the user started Cube, each later one in the
//! folder the last one ended in: its shell writes that to a file as it exits
//! (lab 72). The work dir is the session's own, for temporary files.
//! Nothing else carries over.
//!
//! What a command may do is up to `access` (SANDBOX.md, lab 80). On Linux it is
//! held to that, by bwrap: it works in its folder without asking, and names
//! what it needs beyond it (`needs`). Limits without a way to ask were there
//! before and were taken out again (lab 56). One that can't be held to them
//! doesn't run, and without bwrap none does. On macOS and Windows commands do
//! whatever the user can, and each one asks. macOS: zsh under a `sandbox-exec`
//! profile that denies nothing and only marks it as Cube's (`platform::left`).
//! Linux: bash (or POSIX sh where there is no bash). Windows: Windows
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
use platform::sandbox::{Place, Plan};
use platform::output::Text;
#[cfg(unix)]
use platform::output::{Output, settle_lines};
use serde_json::{Value, json};

use crate::access::{self, Access, Level, Need, Privilege, Verdict};
use crate::ambient::ApprovalScope;
use crate::files::Files;
use crate::proxy::Gate;

pub struct Tools {
    /// For temporary files, the model's and Cube's own. Commands start here
    /// only when there is nowhere else.
    pub workdir: PathBuf,
    /// Where the next command starts. The model is told when it changes.
    folder: PathBuf,
    /// A command has run, so the model counts on `folder`.
    used: bool,
    /// What they may do, and what you allowed.
    pub access: Access,
    /// The commands before had a `/tmp` of their own.
    own_tmp: bool,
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
    use platform::sandbox::program as find;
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

/// Where the user started Cube, or moved it to since (`Handle::work_in`): often
/// the project they mean. None when that folder is gone.
pub fn launched() -> Option<PathBuf> {
    std::env::current_dir().ok()
}

/// `start`: where the first command starts; `scratch`: the work dir.
pub fn schema(start: &Path, scratch: &Path, access: &Access) -> Value {
    let scripting = if cfg!(target_os = "macos") {
        let desktop = access.levels.get(Privilege::Desktop);
        if access::limited().is_err() || desktop == Level::Allow {
            " `osascript` scripts apps directly (AppleScript or JXA)."
        } else if desktop == Level::Ask && access.policy != crate::agent::ApprovalPolicy::Never {
            " With `desktop` in `needs`, `osascript` scripts apps directly (AppleScript or JXA)."
        } else {
            ""
        }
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
    let mut tool = json!({"type":"function","function":{"name":NAME,
        "description":format!("Run a command in a fresh {} shell. It starts in the directory the last command ended in, so `cd` lasts; variables don't. {folders} {}{scripting} No terminal or input. Don't rely on background processes surviving. Returns exit status, stdout and stderr. Long output shows both ends and a path to the rest.", shell().name, access.facts(scratch)),
        "parameters":{"type":"object","required":["command"],"properties":{
            "command":{"type":"string","minLength":1},"timeout_s":{"type":"number","description":format!("1–{TIMEOUT_MAX}, default {TIMEOUT}")}}}}});
    if let Some(help) = access.needs_help() {
        let args = &mut tool["function"]["parameters"]["properties"];
        // Texts, not objects: optional keys inside those come out garbled (lab 50).
        args["needs"] = json!({"type":"array","items":{"type":"string"},"description":help});
        args["why"] = json!({"type":"string","description":"Briefly explain to the user why the command needs these permissions."});
    }
    tool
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
    let limited = access::limited().is_ok();
    let known = |k: &str| ["command", "cmd", "timeout_s"].contains(&k) || limited && ["needs", "why"].contains(&k);
    let unknown: Vec<&str> = args.as_object()?.keys().map(String::as_str).filter(|k| !known(k)).collect();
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
        let access = Access { granted: Arc::new(AtomicBool::new(session_approved)), ..Access::default() };
        Self { folder: workdir.clone(), workdir, used: false, access, own_tmp: false, saved: Saved::default() }
    }

    /// Commands may do what `access` says.
    pub fn with(mut self, access: Access) -> Self {
        self.access = access;
        self
    }

    /// Whether the next call may ask you.
    pub fn may_ask(&self) -> bool {
        self.access.asks_always() || self.access.policy != crate::agent::ApprovalPolicy::Never && !self.access.unlimited()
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
    pub fn approve(&mut self, args: &Value, ask: &Ask) -> Result<Ready, Box<(String, Option<Ran>)>> {
        let not_run = |summary: &str, why: String| Box::new((format!("Shell → not run, {summary}"), Some(Ran::said(why))));
        let (cmd, timeout) = read_args(args).map_err(|e| not_run("unusable arguments", e))?;
        // Also when only what goes next to it is gone.
        self.make_workdir().map_err(|e| not_run("no working directory", format!("Not run. {e}")))?;
        let closed = |e: String| not_run("Cube couldn’t start the sandbox", format!("Not run: {e}"));
        let base = self.access.plan(&[], &self.workdir).map_err(closed)?;
        let needs = match &base {
            Some(now) => self.access.needs(args, &self.folder, now).map_err(|e| not_run("requested access unavailable", format!("Not run: {e}")))?,
            None => vec![],
        };
        // Not run elsewhere instead: a relative path means another file there.
        if !enter(base.as_ref(), &self.folder) && (needs.is_empty() || !can_enter(&self.folder)) {
            let gone = std::mem::replace(&mut self.folder, self.workdir.clone());
            self.used = true;
            let how = if can_enter(&gone) { "closed to commands" } else { "gone" };
            let why = format!("Not run: the working directory, {}, is {how}. The next command starts in {}", gone.display(), self.folder.display());
            return Err(not_run(&format!("its working directory is {how}"), why));
        }
        let verdict = self.access.verdict(needs.clone()).map_err(|e| not_run("approval is off", format!("Not run: {e}")))?;
        let mut note = unknown_args(args);
        let about = {
            let limit = if timeout > TIMEOUT { format!("\nTime limit · {timeout:.0} s") } else { String::new() };
            format!("Working directory · {}{limit}\n\n{}", self.folder.display(), visible(cmd))
        };
        let question = match verdict {
            // What it needs comes first: that is the decision.
            Verdict::Ask(needs) => {
                let what = access::shown(&needs);
                Some((ApprovalScope::Access, format!("Grant extra access to this command?\n{what}\nModel’s reason · {}\n{about}", why(args))))
            }
            Verdict::Run if self.access.asks_always() => Some((ApprovalScope::ShellCommand, format!("Run this shell command?\n{about}"))),
            Verdict::Run => None,
        };
        if let Some((scope, q)) = question {
            match ask(scope, &q) {
                'y' => {}
                's' => {
                    self.access.grant();
                    if base.is_some() {
                        note = Some(note.map_or(String::new(), |n| n + "\n") + GRANTED);
                    }
                }
                _ => return Err(Box::new((format!("Shell {cmd:?} → skipped"), None))),
            }
        }
        let same = needs.is_empty() && !self.access.is_granted();
        let plan = if same { base.clone() } else { self.access.plan(&needs, &self.workdir).map_err(closed)? };
        if !enter(plan.as_ref(), &self.folder) {
            return Err(not_run("its working directory is closed", format!("Not run: commands can't open the working directory, {}. `cd` to another one, or name this one in `needs`", self.folder.display())));
        }
        if plan.is_some() {
            self.own_tmp = true;
        } else if self.own_tmp {
            // Once, if it stays that way.
            self.own_tmp = base.is_some() && !self.access.is_granted();
            let was = access::private(&self.workdir).join("tmp");
            if std::fs::read_dir(&was).is_ok_and(|mut d| d.next().is_some()) {
                let paths = if cfg!(target_os = "macos") { "$TMPDIR and `~` point to your usual folders" } else { "/tmp is the system temporary folder" };
                let moved = format!("Outside the sandbox, {paths}. Earlier temporary files are in {}.", was.display());
                note = Some(note.map_or(String::new(), |n| n + "\n") + &moved);
            }
        }
        Ok(self.ready(cmd, timeout, note, base, plan, &needs))
    }

    /// The image file a `view_image` call names, approved as a command that
    /// reads it is and fit for the model, with its path as shown to you. The
    /// security rules can't redact what is in it.
    pub fn view(&mut self, args: &Value, ask: &Ask) -> Result<(String, Arc<[u8]>), NotShown> {
        let failed = |why: String| NotShown::Failed(format!("Not shown: {why}"));
        let named = args["path"].as_str().unwrap_or("");
        if named.trim().is_empty() {
            return Err(failed(format!("`path` is missing. `{VIEW}` takes `path` (string).")));
        }
        let path = self.path_of(named);
        let shown = visible(&path.to_string_lossy());
        self.make_workdir().map_err(failed)?;
        let Some(plan) = self.access.plan(&[], &self.workdir).map_err(failed)? else { return self.view_any(&path, shown, ask) };
        // Where a command would find it: that may be a private folder.
        let (at, open) = match plan.find(&path, true).1 {
            Place::Open { at, .. } if at.is_file() => (at, true),
            _ => (path.canonicalize().map_err(|_| failed(format!("there is no file {shown}")))?, false),
        };
        if !open {
            let need = json!({ "needs": [format!("read {}", at.display())] });
            let needs = self.access.needs(&need, &self.folder, &plan).map_err(failed)?;
            if !at.is_file() {
                return Err(failed(format!("there is no file {shown}")));
            }
            if let Verdict::Ask(needs) = self.access.verdict(needs).map_err(failed)? {
                let q = format!("Show this image to the model?\n{}\n\n{}", access::shown(&needs), visible(&at.to_string_lossy()));
                match ask(ApprovalScope::Access, &q) {
                    'y' => {}
                    's' => self.access.grant(),
                    _ => return Err(NotShown::Declined(shown)),
                }
            }
        } else if self.access.asks_always() {
            match ask(ApprovalScope::ShellCommand, &format!("Show this image to the model?\n\n{shown}")) {
                'y' => {}
                's' => self.access.grant(),
                _ => return Err(NotShown::Declined(shown)),
            }
        }
        // The one that was looked at, whatever its folders lead to by now.
        let image = access::open_there(&at).map_err(|e| e.to_string()).and_then(crate::images::read_open);
        image.map(|jpeg| (shown.clone(), jpeg)).map_err(|e| failed(format!("{shown}: {e}")))
    }

    /// `view` where nothing is closed.
    fn view_any(&mut self, path: &Path, shown: String, ask: &Ask) -> Result<(String, Arc<[u8]>), NotShown> {
        // Before you are asked: there is nothing to approve.
        if !path.is_file() {
            return Err(NotShown::Failed(format!("Not shown: there is no file {shown}")));
        }
        if self.access.asks_always() {
            match ask(ApprovalScope::ShellCommand, &format!("Show this image to the model?\n\n{shown}")) {
                'y' => {}
                's' => self.access.grant(),
                _ => return Err(NotShown::Declined(shown)),
            }
        }
        match crate::images::read(path) {
            Ok(jpeg) => Ok((shown, jpeg)),
            Err(e) => Err(NotShown::Failed(format!("Not shown: {shown}: {e}"))),
        }
    }

    /// A path as the shell would take it: from its folder, `~` as home.
    fn path_of(&self, named: &str) -> PathBuf {
        if cfg!(target_os = "macos") && let Some(rest) = named.strip_prefix("$TMPDIR/") {
            return access::private(&self.workdir).join("tmp").join(rest);
        }
        self.access.path(named, &self.folder)
    }

    fn ready(&self, cmd: &str, timeout: f64, note: Option<String>, base: Option<Plan>, plan: Option<Plan>, needs: &[Need]) -> Ready {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let n = COUNT.fetch_add(1, Ordering::Relaxed);
        let told = self.workdir.join(format!(".cube-folder-{}-{n}", std::process::id()));
        let gate = plan.as_ref().filter(|p| matches!(p.net, platform::sandbox::Net::Door(_))).map(|_| {
            let hosts = needs.iter().filter_map(|n| if let Need::Network(h) = n { h.clone() } else { None });
            // Off in Settings, "s" at a prompt doesn't turn it on.
            let asks = self.access.levels.get(Privilege::Network) == Level::Ask && self.access.policy != crate::agent::ApprovalPolicy::Never;
            let (ask, open) = if asks { (self.access.ask_host.clone(), self.access.granted.clone()) } else { (None, Arc::default()) };
            Gate::new(self.access.also.hosts.iter().cloned().chain(hosts).collect(), ask, open)
        });
        #[cfg(unix)]
        let named = needs.iter().any(|n| matches!(n, Need::Network(_)));
        Ready {
            cmd: cmd.into(), timeout, folder: self.folder.clone(), told, note, gate,
            #[cfg(unix)]
            named,
            limits: plan.is_some().then(|| self.access.clone()),
            private: access::private(&self.workdir),
            base,
            plan: plan.map(Arc::new),
        }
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
    /// What it is held to; None: nothing.
    plan: Option<Arc<Plan>>,
    /// What the next one is, unless it asks for more.
    base: Option<Plan>,
    /// The settings `plan` is from.
    limits: Option<Access>,
    /// Where the files in its `/tmp` are.
    private: PathBuf,
    /// Its network, if that is up to Cube.
    gate: Option<Arc<Gate>>,
    /// It asked for the network: without, it doesn't run.
    #[cfg(unix)]
    named: bool,
}

/// How a call asks you: what about, the question, and one of the scope's keys.
pub type Ask<'a> = dyn Fn(ApprovalScope, &str) -> char + 'a;

/// What the model hears after session-wide shell approval.
const GRANTED: &str = "The user granted all shell permissions set to Ask for this session. Blocked permissions stay blocked. Later commands need no `needs`.";

/// The model's reason for its needs, on one line that can't pass for others.
fn why(args: &Value) -> String {
    let said = visible(args["why"].as_str().unwrap_or("")).split_whitespace().collect::<Vec<_>>().join(" ");
    if said.is_empty() { "No reason provided".into() } else { said.chars().take(200).collect() }
}

/// Whether a command held to `plan` can start in `folder`, as it sees it.
fn enter(plan: Option<&Plan>, folder: &Path) -> bool {
    match plan.map(|p| p.find(folder, true).1) {
        None => can_enter(folder),
        Some(Place::Open { at, .. }) => can_enter(&at),
        // A folder on the way to an open one: home, mostly.
        Some(Place::Own) => true,
        Some(Place::Shut) => false,
    }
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

/// Read what `telling` wrote, once. The command could write anything there: it
/// names a folder that has yet to be looked at.
fn told(at: &Path) -> Option<PathBuf> {
    // Not a link, or a pipe that would never end.
    let text = std::fs::symlink_metadata(at).ok()?.is_file().then(|| access::open_there(at).ok()).flatten().and_then(|f| {
        let mut text = vec![];
        std::io::Read::read_to_end(&mut std::io::Read::take(f, 64 * 1024), &mut text).ok()?;
        Some(text)
    });
    let _ = std::fs::remove_file(at);
    let text = text?;
    #[cfg(unix)]
    let folder = PathBuf::from(<std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(text.strip_suffix(b"\n").unwrap_or(&text)));
    #[cfg(windows)]
    let folder = PathBuf::from(String::from_utf8(text).ok()?);
    folder.is_absolute().then_some(folder)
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
        // It may have been removed while the shell was in it, or be closed to
        // the next command.
        let at = told(&self.told).map(|f| {
            // In the folder that stands for home, yours is meant.
            let yours = access::as_yours(&f, &self.private, &self.home()).filter(|y| cfg!(target_os = "macos") && enter(self.base.as_ref(), y));
            yours.unwrap_or(f)
        });
        ran.ended_in = at.filter(|f| {
            let open = enter(self.base.as_ref(), f);
            if !open && enter(self.plan.as_deref(), f) {
                ran.add(&format!("{} is closed to commands that don't ask for it.", f.display()));
            }
            open
        });
        let mut refused = None;
        if let Some(touched) = ran.touched.take() {
            // Not the command's own: the note it left for Cube.
            let touched = touched.map(|mut t| {
                t.created.retain(|p| *p != self.told);
                refused = Some(std::mem::take(&mut t.refused));
                self.as_seen(t)
            });
            let work = self.limits.as_ref().map(|a| a.work_folder().unwrap_or_default());
            let held = work.as_deref().zip(self.base.as_ref().or(self.plan.as_deref()));
            ran.files = Some(Files::new(touched, cmd, ran.ended_in.as_deref().unwrap_or(&self.folder), held));
        }
        if let Some(line) = self.blocked(&ran, refused.as_deref()) {
            ran.add(&line);
        }
        ran.started_in = Some(self.folder.clone());
        ran
    }

    fn home(&self) -> PathBuf {
        self.limits.as_ref().and_then(|a| a.places.home.clone()).unwrap_or_default()
    }

    /// Files in its private folders by the paths it knows them by.
    fn as_seen(&self, mut t: Touched) -> Touched {
        let home = self.home();
        let seen = |p: &mut PathBuf| {
            if self.plan.is_none() {
                return;
            }
            if let Some(yours) = access::as_yours(p, &self.private, &home) {
                *p = yours;
            }
        };
        t.changed.iter_mut().for_each(|(p, _)| seen(p));
        [&mut t.created, &mut t.deleted, &mut t.read].into_iter().flatten().for_each(seen);
        t
    }

    /// What the sandbox kept from the command, for the model: else it would
    /// take it for a fault of the file's, and try `sudo` or `chmod`. `refused`:
    /// the paths it tried, None where Cube can't tell. Programs try a lot that
    /// they don't need, so in a command that failed, what its errors speak of
    /// counts, or what is yours to see. Its output doesn't: that may be a
    /// file's text, which would speak to the model in Cube's voice.
    fn blocked(&self, ran: &Ran, refused: Option<&[(PathBuf, bool)]>) -> Option<String> {
        let (plan, access) = (self.plan.as_deref()?, self.limits.as_ref()?);
        let (_, err) = ran.output.as_ref()?;
        let failed = !ran.status.starts_with("exit 0");
        let said = [&err.head, &err.tail];
        let has = |words: &[&str]| said.iter().any(|t| words.iter().any(|w| t.contains(w)));
        let mut found: Vec<(Privilege, String)> = vec![];
        let mut add = |p: Privilege, need: String| {
            if !found.iter().any(|(_, n)| *n == need) {
                found.push((p, need));
            }
        };
        let mut own = vec![];
        let mut path = |p: &Path, write: bool| {
            if access.places.closed.iter().any(|c| p.starts_with(c)) {
                own.push(p.display().to_string());
            } else if !access::is_yours(p, write) {
                // Your OK would change nothing.
            } else if let Some(git) = access.git_of(p).filter(|_| write) {
                add(Privilege::Git, access.git_need(&git));
            } else if write {
                add(Privilege::Write, format!("write {}", p.display()));
            } else {
                add(Privilege::Read, format!("read {}", p.display()));
            }
        };
        // Paths in complaints. `refused` has none that a program only listed or
        // looked for before it opened it. Those count if they are folders, or
        // if the command names them: any text can end up in the errors. Where
        // Cube can't tell what was tried, they are all there is to go by.
        let tried = |p: &Path, write: bool| match refused {
            Some(all) => all.iter().any(|(q, w)| q == p && (*w || !write)) || !write && p.is_dir() || crate::files::names(&self.cmd, p),
            None => true,
        };
        // A file that isn't there: the closed folder it would be in.
        let there = |p: &Path| p.ancestors().find(|d| d.exists()).filter(|d| plan.at(d) == Place::Shut).map(Path::to_path_buf);
        let complaints = said.iter().flat_map(|t| t.lines()).filter(|l| l.len() < 4096 && COMPLAINTS.iter().any(|w| l.contains(w)));
        let (home, mut shared_tmp) = (self.home(), false);
        for line in complaints.take(50) {
            let changes = line.contains(COMPLAINTS[1]) || ["cannot create", "cannot touch", "cannot remove", "cannot move", "can't create"].iter().any(|w| line.contains(w));
            // Where Cube can't tell what was tried, a path may also be from where
            // it went: `cd sub && cat x`.
            let went = ran.ended_in.as_deref().filter(|f| cfg!(target_os = "macos") && *f != self.folder);
            let froms = std::iter::once(&*self.folder).chain(went);
            for (word, from) in froms.flat_map(|from| paths_in(line).into_iter().map(move |w| (w, from))) {
                let (p, place) = plan.find(&from.join(word), true);
                if line.contains(NOT_PERMITTED) {
                    // The same words for all: whether it was to be changed is a
                    // guess. What can be read, or isn't there, wasn't read.
                    let write = match place {
                        Place::Open { write, .. } => !write,
                        Place::Own | Place::Shut => std::fs::symlink_metadata(&p).is_err() || changing(line, &self.cmd, word),
                    };
                    let p = access::as_yours(&p, &self.private, &home).unwrap_or(p);
                    if matches!(place, Place::Open { write: true, .. }) || word.contains(' ') && !p.parent().is_some_and(Path::is_dir) {
                        continue;
                    }
                    if write && ["/tmp", "/private/tmp", "/var/tmp", "/private/var/tmp"].iter().any(|t| p.starts_with(t)) {
                        shared_tmp = true;
                    } else if let Some(p) = if write { Some(p) } else { there(&p) } {
                        path(&p, write);
                    }
                    continue;
                }
                // `open /a/b` is no name with a space in it.
                if word.contains(' ') && !p.parent().is_some_and(Path::is_dir) {
                    continue;
                }
                let write = match place {
                    Place::Shut => changes,
                    // `Own`: directly in home, which is there but closed.
                    Place::Open { write: false, .. } | Place::Own if line.contains(COMPLAINTS[1]) => true,
                    _ => continue,
                };
                if tried(&p, write) && let Some(p) = if write { Some(p) } else { there(&p) } {
                    path(&p, write);
                }
            }
        }
        for (p, write) in refused.unwrap_or_default() {
            let named = p.file_name().and_then(|n| n.to_str()).is_some_and(|n| said.iter().any(|t| t.contains(n)));
            let own = p.strip_prefix(&home).unwrap_or(p).iter().any(|n| n.as_encoded_bytes().starts_with(b"."));
            if failed
                && (named || !own && !p.starts_with("/run") && !p.starts_with("/var"))
                && let Some(p) = if *write { Some(p.clone()) } else { there(p) }
            {
                path(&p, *write);
            }
        }
        let (hosts, asked) = self.gate.as_ref().map(|g| g.refused()).unwrap_or_default();
        let mut line = String::new();
        if asked && !hosts.is_empty() {
            line = format!("The user didn't allow this command to reach {}.", hosts.join(", "));
        } else {
            hosts.iter().for_each(|h| add(Privilege::Network, format!("network {h}")));
        }
        let trouble = self.gate.as_ref().map(|g| g.trouble()).unwrap_or_default();
        const UNREACHED: [&str; 7] = ["ould not resolve host", "ame or service not known", "odename nor servname provided", "emporary failure in name resolution", "etwork is unreachable", "ENOTFOUND", "EAI_AGAIN"];
        if plan.net != platform::sandbox::Net::On {
            if hosts.is_empty() && failed && has(&UNREACHED) {
                add(Privilege::Network, "network HOST (or `network *` for programs that ignore proxy variables)".into());
            } else if failed && cfg!(target_os = "macos") && said.iter().flat_map(|t| t.lines()).any(refused_locally) {
                add(Privilege::Network, "network *".into());
            }
        }
        const NO_DESKTOP: [&str; 8] = ["annot open display", "an't open display", "ailed to connect to bus", "ailed to connect to user scope bus", "ould not connect to display", "annot autolaunch D-Bus", "docker.sock", "authentication agent"];
        if !plan.desktop && (failed && has(&NO_DESKTOP) || cfg!(target_os = "macos") && takes_desktop(&self.cmd, failed || !err.is_empty())) {
            add(Privilege::Desktop, "desktop".into());
        }
        let (off, open): (Vec<_>, Vec<_>) = found.into_iter().partition(|(p, _)| access.levels.get(*p) == Level::Block || access.policy == crate::agent::ApprovalPolicy::Never);
        let list = |all: Vec<(Privilege, String)>| {
            let more = all.len().saturating_sub(5);
            let named: Vec<String> = all.into_iter().take(5).map(|(_, n)| visible(&n).replace('\n', "\\n")).collect();
            named.join(", ") + &if more > 0 { format!(" and {more} more") } else { String::new() }
        };
        let mut say = |s: String| line = if line.is_empty() { s } else { format!("{line}\n{s}") };
        for why in trouble {
            say(format!("Cube's proxy for this command: {why}."));
        }
        if shared_tmp {
            say("Blocked by Cube's sandbox: /tmp is closed. Use $TMPDIR instead.".into());
        }
        if !open.is_empty() {
            say(format!("Blocked by Cube's sandbox: {}. Ask for it with `needs` if the task requires it.", list(open)));
        }
        if let Some(p) = own.first() {
            say(format!("Blocked by Cube's sandbox: {} is Cube's own and always closed.", visible(p).replace('\n', "\\n")));
        }
        if !off.is_empty() {
            say(format!("Blocked by Cube's sandbox: {}. The user's settings don't let commands ask for it.", list(off)));
        }
        Some(line).filter(|l| !l.is_empty())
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

    #[cfg(unix)]
    fn run_shell(&self, cmd: &str, timeout: f64, halt: &dyn Fn() -> bool) -> Ran {
        // An earlier command could have left a pipe there, for this one to wait on.
        let _ = std::fs::remove_file(&self.told);
        match self.command(&telling(cmd, &self.told)) {
            Ok(c) => self.ended(cmd, run(c, timeout, halt)),
            Err(e) => Ran::said(format!("Not run: {e}")),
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
    fn command(&self, cmd: &str) -> Result<Launch, String> {
        let sh = shell();
        let start: Vec<std::ffi::OsString> = [sh.path.as_os_str()].into_iter().chain(sh.args.iter().map(std::ffi::OsStr::new)).chain([cmd.as_ref()]).map(Into::into).collect();
        let boxed = platform::sandbox::command(self.plan.as_deref(), &start, &self.folder)?;
        Ok(Launch { command: boxed.command, network: boxed.door.zip(self.gate.clone()), named: self.named })
    }

    #[cfg(target_os = "linux")]
    fn command(&self, cmd: &str) -> Result<Launch, String> {
        let sh = shell();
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
        let start = |c: &str| [sh.path.as_os_str()].into_iter().chain(sh.args.iter().map(std::ffi::OsStr::new)).chain([c.as_ref()]).map(Into::into).collect::<Vec<std::ffi::OsString>>();
        let boxed = platform::sandbox::command(self.plan.as_deref(), &[start(init), start(cmd)].concat(), &self.folder)?;
        let mut command = boxed.command;
        command.env_remove("BASH_ENV").env_remove("ENV");
        Ok(Launch { command, plan: self.plan.clone(), network: boxed.door.zip(self.gate.clone()), named: self.named })
    }
}

/// What may be paths in a complaint: `ls: cannot open directory '/a b': …`,
/// `cat: x.txt: …`, `/usr/bin/bash: line 1: r.txt: …`, `[Errno 13] …: '/a'`.
fn paths_in(line: &str) -> Vec<&str> {
    let ends = |c: char| matches!(c, '\'' | '"' | '`' | ':' | ',' | '(' | ')' | '[' | ']' | '‘' | '’');
    let quoted = ['\'', '"', '`'].into_iter().flat_map(|q| line.split(q).skip(1).step_by(2));
    let mut parts: Vec<&str> = line.split(": ").collect();
    // The program that complains, and where in its script.
    if parts.len() > 2 && !parts[0].contains(' ') {
        parts.remove(0);
    }
    parts.retain(|p| !p.strip_prefix("line ").unwrap_or(p).bytes().all(|b| b.is_ascii_digit()));
    // Words of the message itself aren't paths.
    let words = parts.iter().flat_map(|p| p.split_whitespace()).filter(|w| w.contains(['/', '.']));
    let all = quoted.chain(parts.iter().copied().filter(|p| !p.contains('\'') && !COMPLAINTS.iter().any(|c| p.contains(c)))).chain(words);
    all.map(|w| w.trim_matches(ends)).filter(|w| !w.is_empty() && w.len() < 1024).collect()
}

/// How programs say that a path was refused, without the capital.
const COMPLAINTS: [&str; 5] = ["ermission denied", "ead-only file system", "o such file", NOT_PERMITTED, "o matches found"];

/// What a Mac says of anything its sandbox refuses.
const NOT_PERMITTED: &str = "peration not permitted";

/// Whether the command was to change what `line` complains about, `word`: going
/// by the program that complains, or a `>` before the path in the command.
fn changing(line: &str, cmd: &str, word: &str) -> bool {
    let program = line.split(':').next().unwrap_or("").rsplit('/').next().unwrap_or("");
    let name = word.rsplit('/').next().unwrap_or(word);
    let into = |part: &str| part.trim_start_matches(['>', '|', '&', ' ']).split([';', '|', '&', '\n', ' ']).next().is_some_and(|to| !name.is_empty() && to.trim_matches(['"', '\'', ')']).ends_with(name));
    ["touch", "mkdir", "rm", "rmdir", "mv", "ln", "tee", "chmod", "chflags", "truncate", "install", "unlink"].contains(&program) || cmd.split('>').skip(1).any(into)
}

/// Whether `line` says that an address on this computer was refused, which on a
/// Mac has the words of a file's.
fn refused_locally(line: &str) -> bool {
    (line.contains(NOT_PERMITTED) || line.contains("EPERM")) && ["onnect", "bind", "listen", "127.0.0.1", "::1", "localhost"].iter().any(|w| line.contains(w))
}

/// Whether `cmd` runs a program of a Mac's that is no use without the desktop.
/// Most don't say what is missing, some not even that anything is.
fn takes_desktop(cmd: &str, failed: bool) -> bool {
    let starts = cmd.split([';', '|', '&', '\n', '(', '`']).filter_map(|part| part.split_whitespace().next());
    starts.map(|p| p.rsplit('/').next().unwrap_or(p)).any(|p| {
        ["pbpaste", "pbcopy", "mdfind", "lsappinfo"].contains(&p) || failed && ["osascript", "open", "defaults", "security", "screencapture", "ssh-add", "docker", "shortcuts", "launchctl"].contains(&p)
    })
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

/// A command that is ready to start.
#[cfg(unix)]
struct Launch {
    command: Command,
    #[cfg(target_os = "linux")]
    plan: Option<Arc<Plan>>,
    /// Its way to the network, and who answers there.
    network: Option<(platform::sandbox::Door, Arc<Gate>)>,
    /// It doesn't go on without that.
    named: bool,
}

#[cfg(unix)]
impl From<Command> for Launch {
    fn from(command: Command) -> Self {
        Self {
            command,
            #[cfg(target_os = "linux")]
            plan: None,
            network: None,
            named: false,
        }
    }
}

/// Run until the timeout or `halt`, and stop the command's processes before returning.
#[cfg(unix)]
fn run(launch: Launch, timeout: f64, halt: &dyn Fn() -> bool) -> Ran {
    let mut cmd = launch.command;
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
    let trace = platform::files::Trace::on(&mut cmd, launch.plan);
    #[cfg(target_os = "macos")]
    if let Err(e) = platform::left::guard() {
        eprintln!("If Cube is killed, what this command started keeps running: {e}");
    }
    #[cfg(target_os = "macos")]
    unsafe {
        // Only setsid runs between fork and exec: it is async-signal-safe.
        cmd.pre_exec(|| if libc::setsid() < 0 { Err(std::io::Error::last_os_error()) } else { Ok(()) });
    }
    let child = cmd.stdin(stdin).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn();
    // It holds ends of pipes that are to close with the child.
    drop(cmd);
    match child {
        Ok(mut child) => {
            #[cfg(target_os = "linux")]
            let watch = trace.start();
            let mut open = None;
            if let Some((door, gate)) = launch.network {
                match door.open().and_then(|l| l.map(|l| gate.serve(&l).map(|()| l).map_err(|e| e.to_string())).transpose()) {
                    Ok(listener) => open = listener.map(|l| (l, gate)),
                    // The door's end closes and the command starts, so first this.
                    Err(e) if launch.named => {
                        stop(&mut child, true, None);
                        return Ran::said(format!("Not run: {e}"));
                    }
                    Err(e) => eprintln!("{e}"),
                }
            }
            let ran = collect(child, timeout, halt, leftovers, open.as_ref().map(|(_, g)| &**g));
            if let Some((listener, gate)) = open {
                gate.end(&listener);
            }
            #[cfg(target_os = "linux")]
            let ran = Ran { touched: Some(watch.finish()), ..ran }.or_no_sandbox();
            ran
        }
        Err(e) => Ran::said(format!("Could not start the shell command: {e}")),
    }
}

#[cfg(unix)]
fn collect(mut child: Child, timeout: f64, halt: &dyn Fn() -> bool, leftovers: Option<UnixStream>, gate: Option<&Gate>) -> Ran {
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let ends = ending(&child);
    let none = libc::pollfd { fd: -1, events: 0, revents: 0 };
    let mut fds = [poll_fd(&stdout), poll_fd(&stderr), ends.as_ref().map_or(none, poll_fd)];
    let (mut o, mut e) = (Output::default(), Output::default());
    let mut pump = |over: bool| {
        if over {
            fds[2].fd = -1;
        }
        // With its pipes closed it is about to end: where nothing tells when,
        // look again soon.
        let wait = if fds.iter().all(|fd| fd.fd < 0) { 1 } else { 20 };
        // Each pipe has just one reader. A ready read won't block.
        if unsafe { libc::poll(fds.as_mut_ptr(), 3, wait) } > 0 {
            drain(&mut stdout, &mut fds[0], &mut o);
            drain(&mut stderr, &mut fds[1], &mut e);
        }
        fds[..2].iter().any(|fd| fd.fd >= 0)
    };
    // The time it waited for you isn't its own.
    let waited = || gate.map_or(Duration::ZERO, Gate::waited);
    let start = Instant::now();
    let mut halted = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) if start.elapsed().saturating_sub(waited()).as_secs_f64() < timeout => {
                halted = halt();
                if halted {
                    break None;
                }
                pump(false);
            }
            _ => break None,
        }
    };

    let stopped = stop(&mut child, status.is_none(), leftovers);
    // A process that left the group may still have a pipe open.
    let end = Instant::now() + Duration::from_secs(1);
    let mut open = true;
    while open && Instant::now() < end {
        open = pump(true);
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

/// What becomes readable when `child` ends, where there is such a thing.
#[cfg(unix)]
fn ending(child: &Child) -> Option<std::os::fd::OwnedFd> {
    #[cfg(target_os = "linux")]
    {
        // SAFETY: a plain call; the descriptor it returns is ours alone.
        let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, child.id() as libc::pid_t, 0) };
        (fd >= 0).then(|| unsafe { std::os::fd::FromRawFd::from_raw_fd(fd as i32) })
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = child;
        None
    }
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
pub(crate) fn stop_namespace(bwrap: libc::pid_t) {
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

    /// bwrap itself gave up: the command never started.
    #[cfg(target_os = "linux")]
    fn or_no_sandbox(mut self) -> Self {
        if self.status.starts_with("exit 1") && self.output.as_ref().is_some_and(|(_, e)| e.head.starts_with("bwrap: ")) {
            self.status = "Not run: Cube couldn’t start the sandbox".into();
        }
        self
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
    pub(crate) fn call(&mut self, args: &Value, ask: &Ask, halt: &dyn Fn() -> bool) -> (String, Option<Ran>) {
        match self.approve(args, ask) {
            Ok(ready) => {
                let (summary, ran) = ready.run(halt);
                (summary, Some(ran))
            }
            Err(not_run) => *not_run,
        }
    }

    /// What runs commands in the work dir, held to what is open by default
    /// where that is possible.
    fn runner(&self) -> Ready {
        let plan = self.access.plan(&[], &self.workdir).unwrap();
        self.ready("", TIMEOUT, None, plan.clone(), plan, &[])
    }
}

/// Whether to skip a test that takes bwrap. Never in CI: a broken sandbox
/// would pass there.
#[cfg(all(test, target_os = "macos"))]
pub(crate) fn no_bwrap() -> bool {
    false
}
#[cfg(all(test, target_os = "linux"))]
pub(crate) fn no_bwrap() -> bool {
    if platform::sandbox::program("bwrap").is_some() {
        return false;
    }
    assert!(std::env::var_os("CI").is_none(), "bubblewrap is missing: the sandbox can't be tested");
    eprintln!("NOT TESTED: bubblewrap is missing");
    true
}

/// A program to run as a command is, in no sandbox.
#[cfg(all(test, unix))]
fn started(program: &str, args: &[&str]) -> Launch {
    let mut c = Command::new(program);
    c.args(args);
    c.into()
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
        let never = |_: ApprovalScope, q: &str| -> char { panic!("asked: {q}") };

        for args in [json!({}), named(" "), named("no.png"), named(".")] {
            assert!(matches!(t.view(&args, &never), Err(NotShown::Failed(_))), "{args}: nothing to approve");
        }
        let whole = t.folder().join("a.png").to_string_lossy().into_owned();
        assert_eq!(t.view(&named("a.png"), &|_, _| 'n'), Err(NotShown::Declined(whole.clone())));
        let (path, jpeg) = t.view(&named("a.png"), &|_, q| if q.contains(&whole) { 'y' } else { 'n' }).unwrap();
        assert!(path == whole && jpeg.starts_with(&[0xFF, 0xD8]));
        assert!(!t.access.is_granted());
        assert!(t.view(&named(&whole), &|_, _| 's').is_ok() && t.access.is_granted());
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
        let command = |cmd: &str| t.ready(cmd, TIMEOUT, None, None, None, &[]).run(&|| true).1.command;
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
        let job = Job::start(|halt| ("sleep".into(), run(started("sleep", &["38.25"]), 30.0, halt)), || false);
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
        let out = collect(child, 10.0, &|| false, None, None).text();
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
        if no_bwrap() {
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
        let mut sh = |cmd: &str| t.call(&json!({"command": cmd, "timeout_s": 1}), &|_, _| 'y', &|| false).1.unwrap().show(Some(&mut t), str::to_string);
        for cmd in ["cd /; exec true", "cd /; kill -9 $$", "cd /; sleep 36.5", "mkdir x; cd x; rmdir ../x"] {
            let out = sh(cmd);
            assert!(out.contains(&format!("starts in {}", dir.canonicalize().unwrap().display())), "{cmd}: {out}");
        }
        assert_eq!(sh("set -ex; (cd /; exit 3)").lines().next(), Some("exit 3"));
        assert_eq!(sh("set -x; true"), "exit 0\nstderr:\n+ true\n".replace("+ true", if cfg!(target_os = "macos") { "+zsh:1> true" } else { "+ true" }));
        assert!(sh("nosuch-command").contains(if cfg!(target_os = "macos") { "zsh:1:" } else { "line 1:" }), "line numbers are the command's");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// With everything allowed, writes land outside the work dir: in home, and in the real temp dir.
    pub(super) fn writes_anywhere() {
        let shell_command = |cmd: &str, timeout: f64, name: &str| {
            let dir = std::env::temp_dir().join(format!("cube-{name}-{}", std::process::id()));
            let out = Tools::new(dir.clone(), true).unwrap().runner().run_shell(cmd, timeout, &|| false).text();
            let _ = std::fs::remove_dir_all(dir);
            (out, ())
        };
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
        if no_bwrap() {
            return;
        }
        process_tests::background();
    }

    #[test]
    fn stops_grandchildren_on_timeout() {
        if no_bwrap() {
            return;
        }
        process_tests::timeout();
    }

    #[test]
    fn stops_grandchildren_when_halted() {
        if no_bwrap() {
            return;
        }
        process_tests::halted();
    }

    #[test]
    fn preserves_output_and_exit_code() {
        if no_bwrap() {
            return;
        }
        process_tests::normal();
    }

    #[test]
    fn writes_anywhere() {
        if no_bwrap() {
            return;
        }
        process_tests::writes_anywhere();
    }

    #[test]
    fn output_is_shown_from_both_ends() {
        if no_bwrap() {
            return;
        }
        process_tests::long_output();
        process_tests::progress_and_no_output();
    }

    #[test]
    fn prompts_find_no_terminal() {
        if no_bwrap() {
            return;
        }
        process_tests::no_terminal();
    }

    #[test]
    fn a_folder_that_is_not_told_stays() {
        if no_bwrap() {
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
        held(name, setup, cmd, false)
    }

    /// The same, with nothing closed to it if `anything`.
    fn held(name: &str, setup: &str, cmd: &str, anything: bool) -> Option<(Value, String)> {
        if no_bwrap() {
            return None;
        }
        let dir = std::env::temp_dir().join(format!("cube-files-{name}-{}", std::process::id()));
        let t = Tools::new(dir.clone(), anything).unwrap();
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
            let mut ran = run(started("sh", &["-c", "echo ran"]), 10.0, &|| false);
            println!("inner {:?} {}", ran.touched.take().unwrap(), ran.text());
            return;
        }
        let me = std::env::current_exe().unwrap();
        let cmd = format!("CUBE_TEST_FOLLOWED=1 '{}' --exact tools::files_tests::a_command_that_cannot_be_followed_still_runs --nocapture", me.display());
        let Some((_, out)) = held("nested", "true", &cmd, true) else { return };
        assert!(out.contains("inner Err(") && out.contains("exit 0\nstdout:\nran\n"), "{out}");
    }
}

#[cfg(all(test, target_os = "linux"))]
mod linux_shell_tests {
    use super::*;

    #[test]
    fn shell_is_found_and_startup_files_are_skipped() {
        assert!(Path::new(&shell().path).is_file(), "{}", shell().path.display());
        if no_bwrap() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("cube-rc-{}", std::process::id()));
        let t = Tools::new(dir.clone(), false).unwrap();
        let c = t.runner().command("echo \"[${BASH_ENV-}${ENV-}]\"").unwrap();
        let out = run(c, 10.0, &|| false).text();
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
        c.command.env("ZDOTDIR", &zdot);
        let out = run(c, 10.0, &|| false).text();
        assert!(out.starts_with("exit 0") && out.contains("ran") && !out.contains("LOADED_ZSHENV"), "{out}");
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// With everything allowed, a command reaches a server on this machine, as
    /// the user's own would.
    #[test]
    fn commands_have_the_network() {
        #[cfg(target_os = "linux")]
        if no_bwrap() {
            return;
        }
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let dir = std::env::temp_dir().join(format!("cube-net-{}", std::process::id()));
        let t = Tools::new(dir.clone(), true).unwrap();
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
        if no_bwrap() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("cube-folder's {}", std::process::id()));
        let mut t = Tools::new(dir.clone(), false).unwrap();
        let (work, sub) = (t.workdir.clone(), t.workdir.join("a b"));
        let asked = std::cell::RefCell::new(String::new());
        let sh = |t: &mut Tools, cmd: &str| {
            let ask = |_: ApprovalScope, q: &str| { *asked.borrow_mut() = q.into(); 'y' };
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
        let said = |start: &Path| schema(start, scratch, &Access::default())["function"]["description"].as_str().unwrap().to_string();
        assert!(said(&here).contains(&format!("The first starts in {}, where the user started Cube. Put temporary files in /scratch instead.", here.display())));
        assert!(said(Path::new("/other")).contains("The first starts in /other, which the user chose."));
        assert!(said(scratch).contains("The first starts in /scratch, an empty directory"));

        #[cfg(target_os = "linux")]
        if no_bwrap() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("cube-start-{}", std::process::id()));
        let start = dir.join("project");
        std::fs::create_dir_all(&start).unwrap();
        let mut t = Tools::later(dir.join("work"), true).starting_in(Some(start.clone()));
        assert_eq!((t.folder(), t.left_in()), (&*start, None), "nothing to go on in yet");
        let ran = t.call(&json!({"command": "echo hi > f.txt"}), &|_, _| 'n', &|| false).1.unwrap();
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
        let (summary, result) = t.call(&args, &|_, _| 'n', &|| false);
        assert!(result.is_none() && summary.ends_with("skipped") && !dir.join("f.txt").exists());
        let (_, result) = t.call(&args, &|_, _| 's', &|| false);
        let result = result.unwrap().text();
        assert!(result.starts_with("exit 0") && result.contains("hi"), "{result}");
        assert!(t.access.is_granted(), "'s' trusts the rest of the session");
        let (_, result) = t.call(&json!({"command": "echo again"}), &|_, _| panic!("not asked again"), &|| false);
        assert!(result.unwrap().text().contains("again"));
        // Stopped by then: approved, but not started.
        let (_, result) = t.call(&json!({"command": "echo late > late.txt"}), &|_, _| 'y', &|| true);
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
            let (summary, result) = t.call(&args, &|_, q| panic!("asked: {q}"), &|| false);
            assert!(result.unwrap().text().starts_with("Not run: ") && summary.contains("not run"), "{args}");
        }
        let (_, result) = t.call(&json!({"cmd": "echo hi", "timeout_s": "20", "workdir": "/x"}), &|_, _| 'y', &|| false);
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
        let ask = |_: ApprovalScope, q: &str| { *asked.borrow_mut() = q.into(); 'n' };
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

/// How long a command takes to start and end (lab 80). By hand:
/// `cargo test --release -p cube-core latency -- --ignored --nocapture`.
#[cfg(all(test, unix))]
mod latency_tests {
    use super::*;

    #[test]
    #[ignore = "a measurement, not a check"]
    fn latency() {
        let dir = std::env::temp_dir().join(format!("cube-latency-{}", std::process::id()));
        let mut here = Access { works_in: launched(), ..Access::default() };
        here.places.frames = Some(dir.join("frames"));
        let asks = Access { ask_host: Some(Arc::new(|_, _| None)), ..here.clone() };
        let nothing = Access { granted: Arc::new(AtomicBool::new(true)), ..here.clone() };
        for (name, access) in [("no limits", nothing), ("limits", here), ("limits, may ask for a host", asks)] {
            let t = Tools::new(dir.clone(), false).unwrap().with(access).starting_in(launched());
            for cmd in ["true", "git status --short", "echo $RANDOM$RANDOM > ../../target/cube-latency"] {
                let mut ms: Vec<[f64; 2]> = (0..200).map(|_| {
                    let start = Instant::now();
                    let runner = t.runner();
                    let planned = start.elapsed().as_secs_f64() * 1000.0;
                    let ran = runner.run_shell(cmd, 10.0, &|| false);
                    assert!(ran.status.starts_with("exit 0"), "{}", ran.text());
                    [start.elapsed().as_secs_f64() * 1000.0, planned]
                }).collect();
                ms.sort_by(|a, b| a[0].total_cmp(&b[0]));
                println!("{name:28} {cmd:20} median {:.1} ms · p90 {:.1} ms · plan {:.2} ms", ms[100][0], ms[180][0], ms[100][1]);
            }
        }
        let _ = std::fs::remove_file("../../target/cube-latency");
        let _ = std::fs::remove_dir_all(dir);
    }
}
