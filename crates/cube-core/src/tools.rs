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
//! What a command may do is up to `access` (SANDBOX.md, labs 80 to 82): it
//! works in its folder without asking, and names what it needs beyond it
//! (`needs`). Limits without a way to ask were there before and were taken out
//! again (lab 56). One that can't be held to them doesn't run. Linux: bash (or
//! POSIX sh where there is no bash) in bwrap. macOS: zsh under `sandbox-exec`.
//! Windows: Windows PowerShell with a restricted token, in a job (cube-windows
//! `shell`). It limits files and variables there, but not the network, so
//! each command asks as well, unless the user turns that off.
//!
//! In YOLO mode a command is held to nothing and in no sandbox, on Linux and
//! macOS alike: a child of Cube's with a session of its own (lab 88).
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
use std::os::unix::process::ExitStatusExt;
#[cfg(any(target_os = "linux", all(test, unix)))]
use std::os::unix::process::CommandExt;
use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::Arc;
#[cfg(unix)]
use std::time::Instant;
use std::time::Duration;

use platform::files::Touched;
use platform::sandbox::{Place, Plan};
use platform::output::Text;
#[cfg(unix)]
use platform::output::{Output, settle_lines};
use serde_json::{Value, json};

use crate::access::{self, Access, Level, Need, Privilege};
use crate::ambient::{ApprovalScope, NEXT_FOLDER};
use crate::changes::{self, Effect};
use crate::files::Files;
use crate::proxy::Gate;
use crate::scripts::{self, Script};
use crate::secrets::Secret;

pub struct Tools {
    /// For temporary files, the model's and Cube's own. Commands start here
    /// only when there is nowhere else.
    pub workdir: PathBuf,
    /// Where the next command starts. The model is told when it changes.
    folder: PathBuf,
    /// A command has run, so the model counts on `folder`.
    used: bool,
    /// It was told of another one (`take_moved`).
    moved: bool,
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
    [NAME, VIEW, crate::edit::EDIT].contains(&name)
}

/// The tools that come with the shell, and aren't settings.
pub fn beside_shell(access: &Access) -> [Value; 2] {
    [crate::edit::schema(access), view_schema()]
}

/// Seconds a command gets, and the most it can ask for.
const TIMEOUT: f64 = 30.0;
const TIMEOUT_MAX: f64 = 600.0;

/// Bytes of output the model is shown: about 10k tokens.
pub(crate) const SHOWN: usize = 30_000;

/// Linux: bash wherever it is (NixOS has no /bin/bash), else POSIX sh
/// (Alpine and other minimal systems). Non-interactive bash reads only
/// $BASH_ENV and sh only $ENV; the command is started without both.
#[cfg(target_os = "linux")]
fn shell() -> (&'static str, &'static Path) {
    use platform::sandbox::program as find;
    use std::sync::OnceLock;
    static SHELL: OnceLock<(&str, PathBuf)> = OnceLock::new();
    let (name, path) = SHELL.get_or_init(|| match find("bash") {
        Some(path) => ("bash", path),
        None => ("sh", find("sh").unwrap_or_else(|| "/bin/sh".into())),
    });
    (name, path)
}

/// Where the user started Cube, or moved it to since (`Handle::work_in`): often
/// the project they mean. None when that folder is gone.
pub fn launched() -> Option<PathBuf> {
    std::env::current_dir().ok()
}

/// `start`: where the first command starts; `scratch`: the work dir;
/// `computer`: whether that tool is on. Off, nothing suggests scripting apps.
pub fn schema(start: &Path, scratch: &Path, access: &Access, computer: bool) -> Value {
    #[cfg(target_os = "linux")]
    let (shell, _) = shell();
    #[cfg(target_os = "macos")]
    let shell = "zsh";
    // Windows PowerShell 5.1 ships with Windows 10 and 11. cube-windows
    // starts it without profile scripts (-EncodedCommand).
    #[cfg(windows)]
    let shell = "Windows PowerShell";
    let scripting = if cfg!(target_os = "macos") {
        match access.levels.get(Privilege::Desktop) {
            _ if !computer => "",
            Level::Allow => " `osascript` scripts apps directly (AppleScript or JXA).",
            Level::Ask => " With `desktop` in `needs`, `osascript` scripts apps directly (AppleScript or JXA).",
            Level::Block => "",
        }
    } else if cfg!(windows) {
        " Text files are read as UTF-8. Write them with [IO.File]::WriteAllText and a full path: Set-Content, Out-File and > add a BOM."
    } else {
        ""
    };
    let folders = if start == scratch {
        format!("The first starts in {}, an empty directory for temporary files.", scratch.display())
    } else {
        format!("The first starts in {}. Put temporary files in {}.", start.display(), scratch.display())
    };
    let secret = if cfg!(windows) { "$env:CUBE_SECRET_…" } else { "$CUBE_SECRET_…" };
    let mut tool = json!({"type":"function","function":{"name":NAME,
        "description":format!("Run a command in a fresh {shell} shell. It starts in the directory the last command ended in, so `cd` lasts; variables don't. `{secret}` has a value only in commands that name it: if a script uses it, also name it in the command that runs the script. {folders} {}{scripting} No terminal or input. Don't rely on background processes surviving. Returns exit status, stdout and stderr. Long output shows both ends and a path to the rest.", access.facts(scratch)),
        "parameters":{"type":"object","required":["command"],"properties":{
            "command":{"type":"string","minLength":1},"timeout_s":{"type":"number","description":format!("1–{TIMEOUT_MAX}, default {TIMEOUT}")}}}}});
    if let Some(help) = access.needs_help(computer) {
        let args = &mut tool["function"]["parameters"]["properties"];
        // Texts, not objects: optional keys inside those come out garbled (lab 50).
        args["needs"] = json!({"type":"array","items":{"type":"string"},"description":help});
        args["why"] = json!({"type":"string","description":"Briefly explain to the user why the command needs these permissions."});
    }
    tool
}

/// What asks you for the password of `sudo -A`: a program of your choice, or
/// one that desktops come with. None: nothing can. A Mac's dialogs need no
/// DISPLAY, and it is rarely set there.
#[cfg(unix)]
fn askpass() -> Option<PathBuf> {
    let set = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty());
    if !cfg!(target_os = "macos") && set("DISPLAY").is_none() && set("WAYLAND_DISPLAY").is_none() {
        return None;
    }
    let named = |name: &str| set(name).map(PathBuf::from).filter(|p| p.is_file());
    named("SUDO_ASKPASS").or_else(|| named("SSH_ASKPASS")).or_else(|| ["ssh-askpass", "ksshaskpass"].into_iter().find_map(platform::sandbox::program))
}

/// What commands can do in YOLO mode, for the tool's description.
pub(crate) fn yolo_facts() -> String {
    if cfg!(windows) {
        return "Runs with all of the user's permissions, in no sandbox.".into();
    }
    #[cfg(unix)]
    let asks = if askpass().is_some() { " `sudo -A` asks the user for it in a dialog: leave time for that in `timeout_s`." } else { "" };
    #[cfg(not(unix))]
    let asks = "";
    format!("Runs with all of the user's permissions, in no sandbox: any file, /dev, services, the network and `sudo`. There is no terminal for sudo to read a password from.{asks} `sudo -S` reads it from stdin.")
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
    let known = |k: &str| ["command", "cmd", "timeout_s", "needs", "why"].contains(&k);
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

/// A path in an approval: on one line, whatever its name has in it, so it
/// can't pass for a line of Cube's.
pub(crate) fn visible_path(p: &Path) -> String {
    visible(&p.to_string_lossy()).replace('\n', "\\n")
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
        Self { folder: workdir.clone(), workdir, used: false, moved: false, access, own_tmp: false, saved: Saved::default() }
    }

    /// The same folders and access, for a look at what a call would meet.
    pub(crate) fn as_now(&self) -> Self {
        Self { workdir: self.workdir.clone(), folder: self.folder.clone(), used: self.used, moved: false, access: self.access.clone(), own_tmp: self.own_tmp, saved: Saved::default() }
    }

    /// Commands may do what `access` says.
    pub fn with(mut self, access: Access) -> Self {
        self.access = access;
        self
    }

    /// Whether the next call may ask you.
    pub fn may_ask(&self) -> bool {
        self.access.asks_always() || !self.access.unlimited()
    }

    /// The first command starts in `folder`, not in the work dir.
    pub fn starting_in(mut self, folder: Option<PathBuf>) -> Self {
        if let Some(f) = folder {
            self.folder = f;
        }
        self
    }

    pub(crate) fn make_workdir(&mut self) -> Result<(), String> {
        std::fs::create_dir_all(&self.workdir).map_err(|e| format!("Could not create the shell working directory {}: {e}", self.workdir.display()))?;
        // As approvals show it.
        let made = platform::sandbox::canonical(&self.workdir).map_err(|e| e.to_string())?;
        if self.folder == self.workdir {
            self.folder.clone_from(&made);
        }
        self.workdir = made;
        Ok(())
    }

    /// Keep a long result where commands can read it, until Cube quits.
    pub(crate) fn save(&mut self, name: &str, text: &str) -> Option<PathBuf> {
        self.make_workdir().ok()?;
        self.saved.write(&self.workdir, name, text).inspect_err(|e| eprintln!("Could not save the output: {e}")).ok()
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

    /// Whether the model was told that the next command starts in another
    /// folder. Once.
    pub(crate) fn take_moved(&mut self) -> bool {
        std::mem::take(&mut self.moved)
    }

    /// A command ended in `folder`, or None when it couldn't say. What the
    /// model should know about where the next one starts.
    fn follow(&mut self, folder: Option<PathBuf>) -> Option<String> {
        self.used = true;
        match folder {
            Some(f) if f == self.folder => None,
            Some(f) => {
                (self.folder, self.moved) = (f, true);
                Some(format!("{NEXT_FOLDER} {}", self.folder.display()))
            }
            None => Some(format!("{NEXT_FOLDER} {}: this one ended without saying where it was", self.folder.display())),
        }
    }

    /// The command of a call, approved and ready to run. Err: one that doesn't
    /// run, as its log summary and why. None there means approval didn't come
    /// through.
    pub fn approve(&mut self, args: &Value, ask: &Ask) -> Result<Ready, Box<(String, Option<Ran>)>> {
        let not_run = |summary: &str, why: String| Box::new((format!("Shell → not run, {summary}"), Some(Ran::said(why))));
        let (cmd, timeout) = read_args(args).map_err(|e| not_run("unusable arguments", e))?;
        let secrets = crate::secrets::named(cmd).map_err(|e| not_run("a secret is gone", format!("Not run: {e}")))?;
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
            (self.used, self.moved) = (true, true);
            let how = if can_enter(&gone) { "closed to commands" } else { "gone" };
            let why = format!("Not run: the working directory, {}, is {how}. {NEXT_FOLDER} {}", gone.display(), self.folder.display());
            return Err(not_run(&format!("its working directory is {how}"), why));
        }
        let scripts = self.scripts(cmd, base.as_ref());
        for s in &scripts {
            let at = visible_path(&s.at);
            let uses = crate::secrets::named(&s.text).map_err(|e| not_run("a secret is gone", format!("Not run: in {at}, {e}")))?;
            // Empty there, it is a wrong password at best.
            if let Some(one) = uses.iter().find(|u| secrets.iter().all(|s| s.name != u.name)) {
                let (var, how) = if cfg!(windows) { ("$env:", "$null = $env:") } else { ("$", "export ") };
                let why = format!("Not run: {at} uses {var}{0}, which would be empty: it has a value only if the command itself names it. Start the command with `{how}{0}`. The user is asked each time.", one.name);
                return Err(not_run("a script uses a secret that the command doesn’t name", why));
            }
        }
        let mut note = unknown_args(args);
        let about = {
            let limit = if timeout > TIMEOUT { format!("\nTime limit: {timeout:.0} s") } else { String::new() };
            format!("Working directory: {}{limit}\n\n{}", visible_path(&self.folder), visible(cmd))
        };
        let extra = self.access.to_ask(needs.clone(), base.as_ref());
        let question = if !secrets.is_empty() {
            // With all else it needs: it is one decision, and for this command only.
            let more = if extra.is_empty() { String::new() } else { format!("{}\nModel’s reason: {}\n", access::shown(&extra), why(args)) };
            let to: Vec<String> = scripts.iter().map(|s| visible_path(&s.at)).collect();
            let to = if to.is_empty() { String::new() } else { format!("Scripts it runs get them too: {}\n", to.join(", ")) };
            Some((ApprovalScope::Secret, format!("Let this command use your hidden secrets?\nSecrets: {}\nIt can save them or send them anywhere it can connect to.\n{to}{more}{about}", crate::secrets::shown(&secrets))))
        } else if !extra.is_empty() {
            // What it needs comes first: that is the decision.
            Some((ApprovalScope::Access, format!("Grant extra access to this command?\n{}\nModel’s reason: {}\n{about}", access::shown(&extra), why(args))))
        } else if self.access.asks_always() {
            Some((ApprovalScope::ShellCommand, format!("Run this shell command?\n{about}")))
        } else {
            None
        };
        if let Some((scope, q)) = question {
            match ask(scope, &q) {
                'y' => {}
                's' if scope != ApprovalScope::Secret => {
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
            // `desktop` leaves the folders that its sockets were mounted on.
            let theirs = |e: std::fs::DirEntry| [".X11-unix", ".ICE-unix"].iter().any(|n| e.file_name() == *n);
            if std::fs::read_dir(&was).is_ok_and(|d| d.flatten().any(|e| !theirs(e))) {
                let paths = if cfg!(target_os = "macos") {
                    "$TMPDIR and `~` point to your usual folders"
                } else if cfg!(windows) {
                    "$env:TEMP is the user's own"
                } else {
                    "/tmp is the system temporary folder"
                };
                let moved = format!("Outside the sandbox, {paths}. Earlier temporary files are in {}.", was.display());
                note = Some(note.map_or(String::new(), |n| n + "\n") + &moved);
            }
        }
        Ok(Ready { secrets, ..self.ready(cmd, timeout, note, base, plan, &needs) })
    }

    /// The scripts that `cmd` runs, of those it can read.
    fn scripts(&self, cmd: &str, plan: Option<&Plan>) -> Vec<Script> {
        let read = |path: &Path| {
            let at = match plan {
                None => platform::sandbox::canonical(path).ok()?,
                Some(plan) => match access::find(plan, path).1 {
                    Place::Open { at, .. } => at,
                    _ => return None,
                },
            };
            scripts::text(access::open_there(&at).ok()?)
        };
        scripts::run_by(cmd, &self.folder, &|named, folder| self.access.path(named, folder), &read)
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
        let plan = self.access.plan(&[], &self.workdir).map_err(failed)?;
        let missing = || failed(format!("there is no file {shown}"));
        // Where a command would find it: that may be a private folder.
        let (at, question) = match &plan {
            None if !path.is_file() => return Err(missing()),
            None => (path, self.image_question(&shown)),
            Some(plan) => match access::find(plan, &path).1 {
                Place::Open { at, .. } if at.is_file() => (at, self.image_question(&shown)),
                _ => {
                    let at = platform::sandbox::canonical(&path).map_err(|_| missing())?;
                    let need = json!({ "needs": [format!("read {}", at.display())] });
                    let needs = self.access.needs(&need, &self.folder, plan).map_err(failed)?;
                    if !at.is_file() {
                        return Err(missing());
                    }
                    let extra = self.access.to_ask(needs, Some(plan));
                    let question = (!extra.is_empty()).then(|| (ApprovalScope::Access, format!("{}\n\n{}", access::shown(&extra), visible_path(&at))));
                    (at, question)
                }
            },
        };
        if let Some((scope, detail)) = question {
            match ask(scope, &format!("Show this image to the model?\n{detail}")) {
                'y' => {}
                's' => self.access.grant(),
                _ => return Err(NotShown::Declined(shown)),
            }
        }
        let image = if plan.is_some() {
            // The one that was looked at, whatever its folders lead to by now.
            access::open_there(&at).map_err(|e| e.to_string()).and_then(crate::images::read_open)
        } else {
            crate::images::read(&at)
        };
        let jpeg = image.map_err(|e| failed(format!("{shown}: {e}")))?;
        Ok((shown, jpeg))
    }

    fn image_question(&self, shown: &str) -> Option<(ApprovalScope, String)> {
        self.access.asks_always().then(|| (ApprovalScope::ShellCommand, format!("\n{}", shown.replace('\n', "\\n"))))
    }

    /// A path as the shell would take it: from its folder, `~` as home.
    pub(crate) fn path_of(&self, named: &str) -> PathBuf {
        let temp: &[&str] = if cfg!(target_os = "macos") { &["$TMPDIR/"] } else if cfg!(windows) { &["$env:TEMP\\", "$env:TEMP/", "%TEMP%\\"] } else { &[] };
        if !self.access.unlimited() && let Some(rest) = temp.iter().find_map(|t| named.strip_prefix(t)) {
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
            let asks = self.access.levels.get(Privilege::Network) == Level::Ask;
            let (ask, open) = if asks { (self.access.ask_host.clone(), self.access.granted.clone()) } else { (None, Arc::default()) };
            Gate::new(self.access.also.hosts.iter().cloned().chain(hosts).collect(), ask, open)
        });
        #[cfg(unix)]
        let named = needs.iter().any(|n| matches!(n, Need::Network(_)));
        Ready {
            cmd: cmd.into(), timeout, folder: self.folder.clone(), told, note, gate, secrets: vec![], quiet: Arc::default(),
            #[cfg(unix)]
            named,
            #[cfg(unix)]
            yolo: self.access.yolo && plan.is_none(),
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
    /// The variables you allowed it, besides those of `plan`.
    secrets: Vec<Arc<Secret>>,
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
    /// It starts in no sandbox at all.
    #[cfg(unix)]
    yolo: bool,
    /// How long it has only waited, in ms, also while it runs. It stays 0 where
    /// Cube can't tell (macOS, Windows).
    pub(crate) quiet: Arc<AtomicU64>,
}

/// How a call asks you: what about, the question, and one of the scope's keys.
pub type Ask<'a> = dyn Fn(ApprovalScope, &str) -> char + 'a;

/// What the model hears after session-wide shell approval.
pub(crate) const GRANTED: &str = "The user granted all shell permissions set to Ask for this session. Blocked permissions stay blocked. Later commands need no `needs`.";

/// The model's reason for its needs, on one line that can't pass for others.
pub(crate) fn why(args: &Value) -> String {
    let said = visible(args["why"].as_str().unwrap_or("")).split_whitespace().collect::<Vec<_>>().join(" ");
    if said.is_empty() { "No reason provided".into() } else { said.chars().take(200).collect() }
}

/// Whether a command held to `plan` can start in `folder`, as it sees it.
fn enter(plan: Option<&Plan>, folder: &Path) -> bool {
    match plan.map(|p| access::find(p, folder).1) {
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
/// code, so it is kept; `exit` and an uncaught `throw` say nothing. No cmdlet
/// for the folder: the first one from a module takes 20 ms.
#[cfg(windows)]
fn telling(cmd: &str, to: &Path) -> String {
    let to = to.to_string_lossy().replace('\'', "''");
    format!("{cmd}\n$CubeOk = $?\n[IO.File]::WriteAllText('{to}', $ExecutionContext.SessionState.Path.CurrentFileSystemLocation.ProviderPath)\nif (-not $CubeOk) {{ exit 1 }}")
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

    /// What came of the command that began at `from`, with where it ended and
    /// the files it touched.
    fn ended(&self, cmd: &str, from: u64, mut ran: Ran) -> Ran {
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
        let temporary = |p: &Path| p.starts_with(&self.private) || self.told.parent().is_some_and(|w| p.starts_with(w));
        if ran.output.is_some() {
            // The other agents' work dirs too.
            let session = self.told.parent().and_then(access::session_of);
            let ours = |p: &Path| temporary(p) || session.as_ref().is_some_and(|s| p.starts_with(s));
            // Following it misses some: permissions, and what it had others do.
            let seen = ran.touched.as_ref().and_then(|t| t.as_ref().ok()).is_some_and(|t| changes::changed(t, &ours));
            let connected = self.gate.as_ref().is_some_and(|g| g.used());
            ran.effect = if seen { Effect::Changed } else { Effect::held_to(self.plan.as_deref(), connected, from, &ours) };
        }
        if let Some(touched) = ran.touched.take() {
            // Not the command's own: the note it left for Cube.
            let mut own = HashSet::new();
            let touched = touched.map(|mut t| {
                t.created.retain(|p| *p != self.told);
                self.as_seen(t, &mut own)
            });
            let temporary = |p: &Path| own.contains(p) || temporary(p);
            let work = self.limits.as_ref().map(|a| a.work_folder().unwrap_or_default());
            let held = work.as_deref().zip(self.base.as_ref().or(self.plan.as_deref()));
            ran.files = Some(Files::new(touched, cmd, ran.ended_in.as_deref().unwrap_or(&self.folder), held, &temporary));
        }
        if let Some(line) = self.limited(&ran) {
            ran.add(&line);
        }
        ran.started_in = Some(self.folder.clone());
        ran
    }

    fn home(&self) -> PathBuf {
        self.limits.as_ref().and_then(|a| a.places.home.clone()).unwrap_or_default()
    }

    /// Files in its private folders by the paths it knows them by, which go in
    /// `own`: yours may have another file there.
    fn as_seen(&self, mut t: Touched, own: &mut HashSet<PathBuf>) -> Touched {
        let home = self.home();
        let mut seen = |p: &mut PathBuf| {
            if self.plan.is_none() {
                return;
            }
            if let Some(yours) = access::as_yours(p, &self.private, &home) {
                own.insert(yours.clone());
                *p = yours;
            }
        };
        t.changed.iter_mut().for_each(|(p, _)| seen(p));
        [&mut t.created, &mut t.deleted, &mut t.read].into_iter().flatten().for_each(seen);
        t
    }

    /// What the model hears of the sandbox: the hosts Cube's proxy refused, and
    /// that a command which failed was held to it. What else it lacked is for
    /// the model to read in the errors. Cube guessed at it from them, and could
    /// be made to say what a file's text says.
    fn limited(&self, ran: &Ran) -> Option<String> {
        let access = self.limits.as_ref()?;
        ran.output.as_ref()?;
        let asks = access.needs_help(false).is_some();
        let (hosts, asked) = self.gate.as_ref().map(|g| g.refused()).unwrap_or_default();
        let mut lines = vec![];
        if !hosts.is_empty() {
            let more = hosts.len().saturating_sub(5);
            let named = hosts[..hosts.len() - more].join(", ") + &if more > 0 { format!(" and {more} more") } else { String::new() };
            lines.push(if asked {
                format!("The user didn't allow this command to reach {named}.")
            } else if asks && access.levels.get(Privilege::Network) == Level::Ask {
                format!("Blocked by Cube's sandbox: network {named}. Ask for it with `needs` if the task requires it.")
            } else {
                format!("Blocked by Cube's sandbox: network {named}. The user's settings don't let commands ask for it.")
            });
        }
        lines.extend(self.gate.iter().flat_map(|g| g.trouble()).map(|why| format!("Cube's proxy for this command: {why}.")));
        if lines.is_empty() && ran.status.starts_with("exit ") && !ran.status.starts_with("exit 0") {
            lines.push(if asks { "It ran in Cube's sandbox. If it lacked access, ask for that with `needs`." } else { "It ran in Cube's sandbox." }.into());
        }
        (!lines.is_empty()).then(|| lines.join("\n"))
    }

    /// The start of the command, for a log line.
    pub fn name(&self) -> String {
        if self.cmd.len() <= NAMED {
            return self.cmd.clone();
        }
        let cut = self.cmd.floor_char_boundary(NAMED);
        format!("{}… [{} more bytes]", &self.cmd[..cut], self.cmd.len() - cut)
    }

    /// The whole command, as an approval shows it.
    pub fn shown(&self) -> String {
        visible(&self.cmd)
    }

    /// The same, for under a log line whose `name` leaves some out.
    pub fn whole(&self) -> Option<String> {
        (self.cmd.len() > NAMED).then(|| self.shown())
    }

    fn run_shell(&self, cmd: &str, timeout: f64, halt: &dyn Fn() -> bool) -> Ran {
        let from = crate::clock::now_ms();
        let told = telling(cmd, &self.told);
        #[cfg(unix)]
        let ran = {
            // An earlier command could have left a pipe there, for this one to wait on.
            let _ = std::fs::remove_file(&self.told);
            let launch = if self.yolo { Ok(self.unboxed(&told)) } else { self.command(&told) };
            launch.map(|c| run(c, timeout, halt, &self.quiet))
        };
        // No plan means no sandbox and no limits, as `unboxed` on the others:
        // so in YOLO mode, and with all of it allowed.
        #[cfg(windows)]
        let with = (!self.secrets.is_empty()).then(|| {
            // Without a plan: one that limits nothing, for its variables.
            let all = || Plan { rest: platform::sandbox::Rest::Write, env: std::env::vars_os().collect(), ..Plan::default() };
            let mut plan = self.plan.as_deref().cloned().unwrap_or_else(all);
            plan.env.extend(self.secrets.iter().map(|s| s.variable()).map(|(k, v)| (k.into(), v.into())));
            plan
        });
        #[cfg(windows)]
        let ran = platform::shell::run(with.as_ref().or(self.plan.as_deref()), &told, &self.folder, Duration::from_secs_f64(timeout), halt)
            .map(|o| {
                let mut ran = Ran::new(o.code.map(|c| format!("exit {c}")), timeout, o.halted, o.stdout, o.stderr);
                if o.stopped {
                    ran.add_stopped(o.halted, o.code.is_some());
                }
                ran
            });
        ran.map_or_else(|e| Ran::said(format!("Not run: {e}")), |ran| self.ended(cmd, from, ran))
    }

    /// The shell running `cmd` in no sandbox, not yet started: with Cube's own
    /// rights and all of /dev. bwrap has a /dev of its own, and takes away what
    /// sudo needs, as `Trace` and `sandbox-exec` do.
    #[cfg(unix)]
    fn unboxed(&self, cmd: &str) -> Launch {
        // Nothing holds its processes but their group, whose number is this
        // shell's. It ends them when Cube is gone: fd 0 is a socket whose other
        // end is Cube's. SIGTERM first, as in `stop`.
        let init = lifeline(r#"trap '' TERM; kill -s TERM -- "-$$"; sleep 2; kill -s KILL -- "-$$""#, "");
        #[cfg(target_os = "linux")]
        let (sh, start) = (shell().1, [shell().1.as_os_str(), "-c".as_ref()]);
        #[cfg(target_os = "macos")]
        let (sh, start) = (Path::new("/bin/sh"), ["/bin/zsh", "-f", "-c"]);
        let mut command = Command::new(sh);
        command.arg("-c").arg(&init).args(start).arg(cmd).current_dir(&self.folder);
        command.env_remove("BASH_ENV").env_remove("ENV").envs(self.secrets.iter().map(|s| s.variable()));
        if let Some(asks) = askpass() {
            command.env("SUDO_ASKPASS", asks);
        }
        Launch::new(command, None, None, false, true)
    }

    /// The shell running `cmd`, not yet started.
    #[cfg(target_os = "macos")]
    fn command(&self, cmd: &str) -> Result<Launch, String> {
        // Every macOS since 10.15 ships zsh. -f skips rc files except
        // /etc/zshenv, which can't be skipped and is absent by default.
        let start = ["/bin/zsh", "-f", "-c", cmd].map(Into::into);
        let mut boxed = platform::sandbox::command(self.plan.as_deref(), &start, &self.folder)?;
        boxed.command.envs(self.secrets.iter().map(|s| s.variable()));
        Ok(Launch::new(boxed.command, None, boxed.door.zip(self.gate.clone()), self.named, false))
    }

    #[cfg(target_os = "linux")]
    fn command(&self, cmd: &str) -> Result<Launch, String> {
        let (_, sh) = shell();
        // Run a small shell as PID 1. Its exit kills the namespace. On
        // timeout we kill it directly: --die-with-parent is only a backstop,
        // since AppArmor's bwrap profile (Ubuntu) clears it at exec.
        // kill -0 -1 checks for anyone else before the namespace goes away.
        // Signal leftovers on fd 0, a socket whose other end is Cube's. The
        // command itself gets /dev/null. The lifeline reads that socket too:
        // it ends when Cube does, however it does, and then so does everyone.
        let init = lifeline("kill -9 -1", "kill -0 -1 2>/dev/null && printf x >&3");
        let start = [sh.into(), "-c".into(), init.into(), sh.into(), "-c".into(), cmd.into()];
        let boxed = platform::sandbox::command(self.plan.as_deref(), &start, &self.folder)?;
        let mut command = boxed.command;
        // In its environment, not its arguments: those every user can read.
        command.env_remove("BASH_ENV").env_remove("ENV").envs(self.secrets.iter().map(|s| s.variable()));
        Ok(Launch::new(command, self.plan.clone(), boxed.door.zip(self.gate.clone()), self.named, false))
    }
}

/// A shell around the inner one: a background lifeline ends the group when
/// fd 0 (Cube's socket) closes, and the inner command's status is kept.
/// `kill` runs in the lifeline, `after` before exit.
#[cfg(unix)]
fn lifeline(kill: &str, after: &str) -> String {
    format!(r#"
        exec 3<&0
        {{ read x <&3; {kill}; }} >/dev/null 2>&1 &
        lifeline=$!
        "$0" "$@" </dev/null 3<&-
        status=$?
        {{ kill -9 $lifeline; wait $lifeline; }} 2>/dev/null
        {after}
        exit "$status"
    "#)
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
    /// It is in no sandbox (`Ready::unboxed`).
    yolo: bool,
}

#[cfg(unix)]
impl Launch {
    fn new(command: Command, plan: Option<Arc<Plan>>, network: Option<(platform::sandbox::Door, Arc<Gate>)>, named: bool, yolo: bool) -> Self {
        #[cfg(not(target_os = "linux"))]
        let _ = plan;
        Self {
            command,
            #[cfg(target_os = "linux")]
            plan,
            network,
            named,
            yolo,
        }
    }
}

/// Run until the timeout or `halt`, and stop the command's processes before returning.
#[cfg(unix)]
fn run(launch: Launch, timeout: f64, halt: &dyn Fn() -> bool, quiet: &AtomicU64) -> Ran {
    let mut cmd = launch.command;
    let yolo = launch.yolo;
    let (leftovers, stdin) = if cfg!(target_os = "linux") || yolo {
        match UnixStream::pair() {
            Ok((ours, its)) => (Some(ours), Stdio::from(std::os::fd::OwnedFd::from(its))),
            Err(e) => return Ran::said(format!("Could not create the shell status socket: {e}")),
        }
    } else {
        (None, Stdio::null())
    };
    // A group of its own, so `stop` ends the whole of it. On macOS and in YOLO
    // mode a session too: no terminal, so sudo and ssh say so instead of writing
    // a prompt over Cube's screen and waiting. Else bwrap's --new-session does that.
    #[cfg(target_os = "linux")]
    let trace = if yolo {
        // SAFETY: a plain system call between fork and exec.
        unsafe { cmd.pre_exec(|| if libc::setsid() < 0 { Err(std::io::Error::last_os_error()) } else { Ok(()) }) };
        // Following its files takes no_new_privs: no sudo.
        None
    } else {
        cmd.process_group(0);
        Some(platform::files::Trace::on(&mut cmd, launch.plan))
    };
    #[cfg(target_os = "macos")]
    if let Err(e) = platform::left::guard() {
        eprintln!("If Cube is killed, what this command started keeps running: {e}");
    }
    #[cfg(target_os = "macos")]
    platform::left::apart(&mut cmd);
    let child = cmd.stdin(stdin).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn();
    // It holds ends of pipes that are to close with the child.
    drop(cmd);
    match child {
        Ok(mut child) => {
            #[cfg(target_os = "linux")]
            let watch = trace.map(platform::files::Trace::start);
            let mut open = None;
            if let Some((door, gate)) = launch.network {
                match door.open().and_then(|l| l.map(|l| gate.serve(&l).map(|()| l).map_err(|e| e.to_string())).transpose()) {
                    Ok(listener) => open = listener.map(|l| (l, gate)),
                    // The door's end closes and the command starts, so first this.
                    Err(e) if launch.named => {
                        stop(&mut child, true, None, yolo);
                        return Ran::said(format!("Not run: {e}"));
                    }
                    Err(e) => eprintln!("{e}"),
                }
            }
            let ran = collect(child, timeout, halt, leftovers, open.as_ref().map(|(_, g)| &**g), yolo, quiet);
            if let Some((listener, gate)) = open {
                gate.end(&listener);
            }
            #[cfg(target_os = "linux")]
            let ran = match watch {
                Some(watch) => Ran { touched: Some(watch.finish()), ..ran }.or_no_sandbox(),
                None => ran,
            };
            ran
        }
        Err(e) => Ran::said(format!("Could not start the shell command: {e}")),
    }
}

#[cfg(unix)]
fn collect(mut child: Child, timeout: f64, halt: &dyn Fn() -> bool, leftovers: Option<UnixStream>, gate: Option<&Gate>, yolo: bool, quiet: &AtomicU64) -> Ran {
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
    #[cfg(target_os = "linux")]
    let mut looks = Quiet::of(child.id(), quiet);
    #[cfg(not(target_os = "linux"))]
    let _ = quiet;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) if start.elapsed().saturating_sub(waited()).as_secs_f64() < timeout => {
                halted = halt();
                if halted {
                    break None;
                }
                pump(false);
                #[cfg(target_os = "linux")]
                looks.look(waited());
            }
            _ => break None,
        }
    };

    let group = child.id();
    let stopped = stop(&mut child, status.is_none(), leftovers, yolo);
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
        ran.add_stopped(halted, status.is_some());
    }
    if open {
        ran.add("Stopped reading output because a pipe stayed open.");
    }
    if yolo && group_left(group as libc::pid_t) {
        ran.add(&format!("Some processes it started, as root or another user, could not be stopped and still run: process group {group}."));
    }
    ran
}

/// How long a command waited instead of working: it slept, or stood behind a
/// lock. It only looks, once a second (lab 93).
#[cfg(target_os = "linux")]
struct Quiet<'a> {
    pid: u32,
    /// The last look, and the CPU time used by then.
    at: Instant,
    used: Duration,
    /// How long it had waited for you by then: that doesn't count.
    asked: Duration,
    /// See `Ready::quiet`.
    time: &'a AtomicU64,
}

#[cfg(target_os = "linux")]
impl<'a> Quiet<'a> {
    fn of(pid: u32, time: &'a AtomicU64) -> Self {
        Self { pid, at: Instant::now(), used: Duration::ZERO, asked: Duration::ZERO, time }
    }

    fn look(&mut self, asked: Duration) {
        let past = self.at.elapsed();
        if past < Duration::from_secs(1) {
            return;
        }
        let used = platform::cpu::used(self.pid);
        // Less than before: a process ended that nobody waited for. What was
        // done meanwhile can't be told, so it isn't called waiting.
        if asked == self.asked && used.checked_sub(self.used).is_some_and(|new| new < past / 20) {
            self.time.fetch_add(past.as_millis() as u64, Ordering::Relaxed);
        }
        (self.at, self.used, self.asked) = (Instant::now(), used, asked);
    }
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

/// Whether process group `pgid` still has anyone, us not being allowed to
/// signal them included.
#[cfg(unix)]
fn group_left(pgid: libc::pid_t) -> bool {
    // SAFETY: signal 0 only asks.
    unsafe { libc::killpg(pgid, 0) == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM) }
}

/// How long what a command in no sandbox left gets to end by itself.
#[cfg(unix)]
const GRACE: Duration = Duration::from_secs(2);

/// Whether `pgid` is empty within `GRACE`. A waited-for child counts as
/// one of them, so it is reaped first.
#[cfg(unix)]
fn wait_gone(child: &mut Child, pgid: libc::pid_t) -> bool {
    let end = Instant::now() + GRACE;
    loop {
        let _ = child.try_wait();
        if !group_left(pgid) {
            return true;
        }
        if Instant::now() >= end {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// End the process group of `child`, and say whether there was anyone but it.
/// We can't signal what sudo runs as root, but sudo passes SIGTERM on. Killed
/// at once, it would leave that running (lab 88).
#[cfg(unix)]
fn stop(child: &mut Child, timed_out: bool, leftovers: Option<UnixStream>, yolo: bool) -> bool {
    let pgid = child.id() as libc::pid_t;
    if yolo {
        // SAFETY: plain calls. The group is the child's own (`setsid`).
        let signal = |s| unsafe { libc::killpg(pgid, s) == 0 };
        let any = signal(libc::SIGTERM);
        if any && !wait_gone(child, pgid) && signal(libc::SIGKILL) {
            wait_gone(child, pgid);
        }
        if timed_out {
            let _ = child.kill();
            let _ = child.wait();
        }
        return any;
    }
    // After a normal exit the shell is reaped, so a successful kill
    // means there were other processes in its group.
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
    /// Whether it changed any, or anything else.
    pub(crate) effect: Effect,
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
        Self { status: why, output: None, started_in: None, ended_in: None, touched: None, files: None, effect: Effect::Nothing, command: None }
    }

    /// It ran, and said that it worked.
    pub(crate) fn worked(&self) -> bool {
        self.output.is_some() && self.status.lines().next() == Some("exit 0")
    }

    /// How it ended and the end of its errors, on one line.
    pub(crate) fn brief(&self) -> String {
        const MOST: usize = 500;
        let said = self.output.as_ref().map(|(_, e)| format!("{}{}", e.head, e.tail)).unwrap_or_default();
        let said = said.split_whitespace().collect::<Vec<_>>().join(" ");
        let said = &said[said.ceil_char_boundary(said.len().saturating_sub(MOST))..];
        let status = self.status.lines().next().unwrap_or("");
        if said.is_empty() { status.into() } else { format!("{status}, {}", visible(said)) }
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

    /// Processes of its were stopped: with it, or once it had `ended`.
    fn add_stopped(&mut self, halted: bool, ended: bool) {
        self.add(if halted {
            "Its processes were stopped."
        } else if ended {
            "Background processes the command started were stopped when it ended."
        } else {
            "Processes still running at the timeout were stopped."
        });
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

    /// In YOLO mode, with all else on Block and each command to be asked for.
    /// In a folder of its own each time: tests run at once.
    fn in_yolo() -> (crate::testing::Temp, Self) {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let (dir, mut t) = Self::in_temp(&format!("cube-yolo-{}", COUNT.fetch_add(1, Ordering::Relaxed)), false);
        let mut cfg = crate::config::Config { yolo: true, ask_commands: true, ..Default::default() };
        cfg.shell_access = crate::access::Levels::uniform(Level::Block);
        t.access = cfg.access(Arc::default());
        (dir, t)
    }

    /// What runs commands in the work dir, held to what is open by default
    /// where that is possible.
    #[cfg(unix)]
    fn runner(&self) -> Ready {
        let plan = self.access.plan(&[], &self.workdir).unwrap();
        self.ready("", TIMEOUT, None, plan.clone(), plan, &[])
    }
}

/// Whether to skip a test that takes bwrap. Never in CI: a broken sandbox
/// would pass there.
#[cfg(all(test, not(target_os = "linux")))]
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
    Launch::new(c, None, None, false, false)
}

#[cfg(all(test, unix))]
mod process_tests {
    use super::*;
    use crate::testing::Temp;

    /// Sooner than any `sleep` here ends, however busy the computer is.
    const SOON: Duration = Duration::from_secs(25);

    /// What the model reads of `cmd`, and how long it took. None where the
    /// sandbox can't be tested.
    fn shell_command(cmd: &str, timeout: f64, name: &str) -> Option<(String, Duration)> {
        halted_command(cmd, timeout, name, |_| false)
    }

    /// As `shell_command`, stopped once `halt` holds of its folder.
    fn halted_command(cmd: &str, timeout: f64, name: &str, halt: impl Fn(&Path) -> bool) -> Option<(String, Duration)> {
        if no_bwrap() {
            return None;
        }
        let (dir, t) = Tools::in_temp(&format!("cube-{name}"), false);
        let start = Instant::now();
        let out = t.runner().run_shell(cmd, timeout, &|| halt(&dir)).text();
        Some((out, start.elapsed()))
    }

    #[test]
    fn stopping_a_job_ends_its_processes() {
        let job = Job::start(|halt| ("sleep".into(), run(started("sleep", &[&own("38.2")]), 30.0, halt, &AtomicU64::new(0))), || false);
        assert!(job.wait(Duration::from_millis(300)).is_none(), "it goes on");
        let start = Instant::now();
        let out = job.stop("another shell call replaced it").1.text();
        assert!(out.starts_with("Command stopped: another shell call replaced it"), "{out}");
        assert!(start.elapsed() < SOON);
        assert_sleep_gone(&own("38.2"));
    }

    /// A duration of this run's own: two at once don't find each other's.
    fn own(duration: &str) -> String {
        format!("{duration}{}", std::process::id())
    }

    fn find_sleep(duration: &str) -> std::process::Output {
        let pattern = format!(r"(^|/)sleep {}$", duration.replace('.', "[.]"));
        Command::new("pgrep").args(["-f", &pattern]).output().unwrap()
    }

    fn assert_sleep_gone(duration: &str) {
        let found = find_sleep(duration);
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
        let out = collect(child, 10.0, &|| false, None, None, false, &AtomicU64::new(0)).text();
        assert!(start.elapsed() < SOON);
        assert!(out.contains("pipe stayed open") && out.contains("stdout:\npartial"), "{out}");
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
        let sleeping = |duration: &str| find_sleep(duration).status.success();
        // A group of its own, and deaf to SIGTERM: out of reach of `stop`. The
        // command ends once it is: W closes when `sleep` starts.
        let detach = |s: &str| format!("perl -e 'pipe R, W; if (!fork) {{ setpgrp; $SIG{{TERM}} = \"IGNORE\"; exec \"sleep\", \"{s}\" }} close W; <R>' >/dev/null 2>&1");
        if let Ok(ends) = std::env::var("CUBE_TEST_ENDS") {
            let (_dir, t) = Tools::in_temp("cube-ends", false);
            let [running, left] = [1, 2].map(|i| format!("4{i}.{ends}"));
            t.runner().run_shell(&detach(&left), 30.0, &|| false);
            println!("left {:?}", platform::session::left_running());
            if ends.starts_with('3') {
                platform::session::leave_running();
                std::process::exit(0);
            }
            t.runner().run_shell(&format!("sleep {running}"), 40.0, &|| false);
            return;
        }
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
                        assert!(within(30, &|| sleeping(&running)), "{ends}: the command runs");
                        unsafe { libc::kill(cube.id() as i32, signal) };
                    }
                    cube.wait().unwrap();
                    let mut said = String::new();
                    cube.stdout.take().unwrap().read_to_string(&mut said).unwrap();
                    let outlives = cfg!(target_os = "macos");
                    assert_eq!(said.contains(&format!("left [\"sleep {left}\"]")), outlives, "{ends}: {said}");
                    if signal != 0 {
                        assert!(within(20, &|| !sleeping(&running) && !sleeping(&left)), "{ends}: all stopped");
                    } else {
                        std::thread::sleep(Duration::from_secs(3));
                        assert_eq!(sleeping(&left), outlives, "left as told");
                        let _ = Command::new("pkill").args(["-9", "-f", &format!("^sleep {left}$")]).status();
                    }
                });
            }
        });
    }

    #[test]
    fn stops_background_processes_on_exit() {
        let Some((out, elapsed)) = shell_command(&format!("echo hi; sleep {} &", own("37.3")), 30.0, "background") else { return };
        assert_sleep_gone(&own("37.3"));
        assert!(elapsed < SOON, "{elapsed:?}");
        assert!(out.starts_with("exit 0\nBackground processes") && out.contains("stdout:\nhi\n"), "{out}");
    }

    #[test]
    fn stops_grandchildren_on_timeout() {
        let Some((out, elapsed)) = shell_command(&format!("echo before; sleep {}; echo after", own("38.4")), 3.0, "timeout") else { return };
        assert_sleep_gone(&own("38.4"));
        assert!(elapsed >= Duration::from_secs(3) && elapsed < SOON, "{elapsed:?}");
        assert!(out.starts_with("Command stopped after the 3 s timeout") && out.contains("\nProcesses still running"), "{out}");
        assert!(out.contains("stdout:\nbefore\n") && !out.contains("\nafter"), "{out}");
    }

    #[test]
    fn stops_grandchildren_when_halted() {
        // Once it has printed, however long it took to start.
        let cmd = format!("echo before; echo > printed; sleep {}; echo after", own("39.5"));
        let Some((out, elapsed)) = halted_command(&cmd, 30.0, "halted", |dir| dir.join("printed").exists()) else { return };
        assert_sleep_gone(&own("39.5"));
        assert!(elapsed < SOON, "{elapsed:?}");
        assert!(out.starts_with("Command stopped: the user stopped Cube\nIts processes were stopped."), "{out}");
        assert!(out.contains("stdout:\nbefore\n") && !out.contains("\nafter"), "{out}");
    }

    /// What the model reads of `cmd` in YOLO mode, with all else on Block:
    /// nobody is asked.
    fn yolo_command(cmd: &str, timeout: f64) -> String {
        let (_dir, mut t) = Tools::in_yolo();
        let args = json!({"command": cmd, "timeout_s": timeout});
        t.call(&args, &|_, q| panic!("asked: {q}"), &|| false).1.unwrap().text()
    }

    /// It has what Cube has, a terminal aside.
    #[test]
    fn yolo_is_in_no_sandbox() {
        let out = yolo_command("if read x </dev/tty; then echo read; else echo none; fi 2>/dev/null; exit 7", 30.0);
        assert_eq!(out, "exit 7\nstdout:\nnone\n");
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::fs::MetadataExt;
            let own = |p: &str| std::fs::read_link(p).unwrap().display().to_string();
            let status = std::fs::read_to_string("/proc/self/status").unwrap();
            let rights = |s: &str| s.lines().filter(|l| ["NoNewPrivs", "Seccomp:", "Groups", "CapBnd"].iter().any(|n| l.starts_with(n))).map(str::to_string).collect::<Vec<_>>();
            let out = yolo_command("cat /proc/self/status; readlink /proc/self/ns/pid /proc/self/ns/user /proc/self/ns/mnt; stat -c 'dev %d' /dev", 30.0);
            assert_eq!(rights(&out), rights(&status));
            for ns in ["pid", "user", "mnt"] {
                assert!(out.contains(&own(&format!("/proc/self/ns/{ns}"))), "{ns}: {out}");
            }
            assert!(out.contains(&format!("dev {}\n", std::fs::metadata("/dev").unwrap().dev())), "{out}");
        }
    }

    /// What it starts ends with it, also what is deaf to SIGTERM.
    #[test]
    fn yolo_leaves_nothing_running() {
        let (left, deaf, late) = (own("35.1"), own("35.2"), own("35.3"));
        let out = yolo_command(&format!("echo hi; sleep {left} & (trap '' TERM; exec sleep {deaf}) &"), 30.0);
        assert!(out.starts_with("exit 0\nBackground processes") && out.contains("stdout:\nhi\n"), "{out}");
        let start = Instant::now();
        let out = yolo_command(&format!("echo before; sleep {late}; echo after"), 1.0);
        assert!(out.starts_with("Command stopped after the 1 s timeout") && !out.contains("\nafter") && !out.contains("could not be stopped"), "{out}");
        assert!(start.elapsed() < SOON);
        [left, deaf, late].iter().for_each(|s| assert_sleep_gone(s));
    }

    /// Also when Cube is killed outright. This test binary is that Cube, too.
    #[test]
    fn yolo_ends_with_cube() {
        if let Ok(s) = std::env::var("CUBE_TEST_YOLO") {
            yolo_command(&format!("sleep {s}"), 40.0);
            return;
        }
        let s = own("36.1");
        let mut cube = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tools::process_tests::yolo_ends_with_cube"])
            .env("CUBE_TEST_YOLO", &s)
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let until = |runs: bool| {
            let end = Instant::now() + SOON;
            while find_sleep(&s).status.success() != runs {
                assert!(Instant::now() < end, "sleep {s} runs: {}", !runs);
                std::thread::sleep(Duration::from_millis(50));
            }
        };
        until(true);
        cube.kill().unwrap();
        cube.wait().unwrap();
        until(false);
    }

    /// By hand, where sudo takes no password or `SSH_ASKPASS` gives it: it
    /// works, and what it runs as root ends at the timeout (lab 88).
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "needs sudo that nobody has to answer"]
    fn yolo_runs_sudo() {
        assert_eq!(yolo_command("sudo -A id -u", 30.0), "exit 0\nstdout:\n0\n");
        let s = own("37.1");
        let out = yolo_command(&format!("sudo -A sleep {s}"), 2.0);
        assert!(out.starts_with("Command stopped after the 2 s timeout") && !out.contains("could not be stopped"), "{out}");
        assert_sleep_gone(&s);
        // One that can't be reached is told of.
        let out = yolo_command(&format!("sudo -A sh -c 'trap \"\" TERM; sleep {s} & exit' >/dev/null 2>&1"), 30.0);
        assert!(out.contains("could not be stopped"), "{out}");
        let group = out.split("process group ").nth(1).and_then(|g| g.split('.').next()).unwrap();
        let out = yolo_command(&format!("sudo -A kill -9 -- -{group}"), 30.0);
        assert!(out.starts_with("exit 0"), "{out}");
        assert_sleep_gone(&s);
    }

    #[test]
    fn preserves_output_and_exit_code() {
        let Some((out, _)) = shell_command("echo hi; echo err >&2; exit 7", 10.0, "normal") else { return };
        assert_eq!(out, "exit 7\nIt ran in Cube's sandbox. If it lacked access, ask for that with `needs`.\nstdout:\nhi\n\nstderr:\nerr\n");
    }

    /// Without a terminal a prompt fails at once. Meaningful only when the
    /// tests run in one (without one it always failed).
    #[test]
    fn prompts_find_no_terminal() {
        let Some((out, elapsed)) = shell_command("if read x </dev/tty; then echo read; else echo none; fi", 30.0, "tty") else { return };
        assert!(elapsed < SOON && out.contains("stdout:\nnone\n"), "{elapsed:?} {out}");
    }

    /// How long a command takes to start and end (lab 80). By hand:
    /// `cargo test --release -p cube-core latency -- --ignored --nocapture`.
    #[test]
    #[ignore = "a measurement, not a check"]
    fn latency() {
        let dir = Temp::new("cube-latency");
        let mut here = Access { works_in: launched(), ..Access::default() };
        here.places.frames = Some(dir.join("frames"));
        let asks = Access { ask_host: Some(Arc::new(|_, _| None)), ..here.clone() };
        let nothing = Access { granted: Arc::new(AtomicBool::new(true)), ..here.clone() };
        for (name, access) in [("no limits", nothing), ("limits", here), ("limits, may ask for a host", asks)] {
            let t = Tools::new(dir.to_path_buf(), false).unwrap().with(access).starting_in(launched());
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_image_is_shown_once_approved() {
        let (dir, mut t) = Tools::in_temp("cube-view", false);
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
    }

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

        // Pausing stops it too.
        let paused = Arc::new(AtomicBool::new(false));
        let p = paused.clone();
        let job = Job::start(until_halted, move || p.load(Ordering::SeqCst));
        paused.store(true, Ordering::SeqCst);
        assert_eq!(job.wait(Duration::from_secs(5)).unwrap().1.text(), HALTED);

        let job = Job::start(|_| panic!("on purpose"), || false);
        assert!(job.wait(Duration::from_secs(5)).unwrap().1.text().contains("failed inside Cube"));
    }

    /// `cd` lasts, approvals show where a command would run, and the model
    /// hears of each move.
    #[test]
    fn a_command_starts_where_the_last_one_ended() {
        if no_bwrap() {
            return;
        }
        let (_dir, mut t) = Tools::in_temp("cube-folder's x", false);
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
        assert!(asked_in.contains(&format!("Working directory: {}\n", work.display())), "{asked_in}");
        let (out, asked_in) = sh(&mut t, "echo hi > here.txt");
        assert!(sub.join("here.txt").exists() && !out.contains("next command"), "stays, and says nothing: {out}");
        assert!(asked_in.contains(&format!("Working directory: {}\n", sub.display())), "{asked_in}");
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
    }

    /// A command has a secret only when it names it and you allow that, each
    /// time, whatever is allowed for the session.
    #[test]
    fn a_secret_is_asked_for_each_time() {
        if no_bwrap() {
            return;
        }
        let key = format!("ghp_{}", crate::secrets::tests::made_up(200, 36));
        let hidden = crate::secrets::hide(&key).1.remove(0);
        let (var, all) = if cfg!(windows) { (format!("$env:{}", hidden.name), "Get-ChildItem env: | Out-String -Width 200") } else { (format!("${}", hidden.name), "env") };
        for granted in [false, true] {
            let (_dir, mut t) = Tools::in_temp(&format!("cube-secret-{granted}"), granted);
            t.access.asks_each = false;
            assert!(cfg!(windows) || t.access.unlimited() == granted, "in the sandbox, and out of it");
            let asked = std::cell::RefCell::new(vec![]);
            let sh = |t: &mut Tools, cmd: &str, says: char| {
                let ask = |scope: ApprovalScope, q: &str| {
                    assert!(scope == ApprovalScope::Secret && scope.key('s').is_none());
                    asked.borrow_mut().push(q.to_string());
                    says
                };
                t.call(&json!({"command": cmd}), &ask, &|| false).1.map(|r| r.show(Some(t), str::to_string))
            };
            let length = if cfg!(windows) { format!("{var}.Length") } else { format!("printf %s \"{var}\" | wc -c") };
            for no in ['n', 's'] {
                assert!(sh(&mut t, &length, no).is_none(), "declined");
            }
            for _ in 0..2 {
                let out = sh(&mut t, &length, 'y').unwrap();
                assert!(out.contains("40"), "{out}");
            }
            assert_eq!(asked.borrow().len(), 4, "every time");
            assert!(asked.borrow().iter().all(|q| q.contains("GitHub token") && q.contains(&hidden.name) && q.contains(&var) && !q.contains(&key)));
            // Unnamed, it isn't there, and nobody is asked.
            let out = sh(&mut t, all, 'n').unwrap();
            assert!(!out.contains(&hidden.name) && !out.contains(&key), "{out}");
            assert_eq!(asked.borrow().len(), 4);
            // What it prints, and where it goes, is hidden from the model.
            let ran = t.call(&json!({"command": format!("mkdir \"{var}\"; cd \"{var}\"; echo \"is {var}\"")}), &|_, _| 'y', &|| false).1.unwrap();
            let said = crate::agent::shell_lines(&crate::security::Guard::new(&[]), "Shell".into(), ran, Some(&mut t)).join("\n");
            assert!(said.contains(&format!("is {var}")) && said.contains("The next command starts in") && !said.contains(&key), "{said}");
            // Gone, it doesn't run with nothing in its place.
            let gone = if cfg!(windows) { "echo $env:CUBE_SECRET_OLD_2222" } else { "echo $CUBE_SECRET_OLD_2222" };
            assert!(sh(&mut t, gone, 'y').unwrap().contains("has no value"));
        }
    }

    /// A script gets one through the command that runs it. Not named there, it
    /// would be empty: a password helper once sent a blank password that way.
    #[cfg(unix)]
    #[test]
    fn a_script_gets_a_secret_only_if_the_command_names_it() {
        if no_bwrap() {
            return;
        }
        let key = format!("ghp_{}", crate::secrets::tests::made_up(201, 36));
        let name = crate::secrets::hide(&key).1.remove(0).name;
        for granted in [false, true] {
            let (dir, mut t) = Tools::in_temp(&format!("cube-scripts-{granted}"), granted);
            t.access.asks_each = false;
            let at = dir.display();
            crate::testing::write(&dir.join("ask.sh"), &format!("printf %s \"${name}\" | wc -c\n"));
            crate::testing::write(&dir.join("mac"), &format!("#!/bin/sh\nexport SSH_ASKPASS=\"{at}/ask.sh\"\nsh \"$SSH_ASKPASS\"\n"));
            crate::testing::write(&dir.join("old.sh"), "echo $CUBE_SECRET_OLD_2222\n");
            let asked = std::cell::RefCell::new(vec![]);
            let sh = |t: &mut Tools, cmd: &str| {
                let ask = |_: ApprovalScope, q: &str| {
                    asked.borrow_mut().push(q.to_string());
                    'y'
                };
                t.call(&json!({"command": cmd}), &ask, &|| false).1.unwrap().show(Some(t), str::to_string)
            };
            let run = format!("W={at}; sh \"$W/mac\"");
            let why = sh(&mut t, &run);
            assert!(why.starts_with("Not run: ") && why.contains(&format!("ask.sh uses ${name}")) && why.contains(&format!("`export {name}`")), "{why}");
            assert!(asked.borrow().is_empty(), "nothing to decide yet");
            let out = sh(&mut t, &format!("export {name}; {run}"));
            assert!(out.contains("40") && !out.contains("Not run"), "{out}");
            assert_eq!(asked.borrow().len(), 1);
            assert!(asked.borrow()[0].contains(&format!("Scripts it runs get them too: {at}/mac, {at}/ask.sh\n")), "{}", asked.borrow()[0]);
            // Only read, it needs none.
            let out = sh(&mut t, "cat ask.sh");
            assert!(out.contains("wc -c") && !out.contains("Not run"), "{out}");
            let out = sh(&mut t, "sh old.sh");
            assert!(out.starts_with("Not run: in ") && out.contains("has no value"), "{out}");
            assert_eq!(asked.borrow().len(), 1);
        }
    }

    #[test]
    fn approval_once_session_or_no() {
        let (dir, mut t) = Tools::in_temp("cube-tools", false);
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
    }

    /// On every OS: nothing holds a command, and nobody is asked, whatever
    /// Shell access says.
    #[test]
    fn yolo_has_no_plan() {
        let (_dir, mut t) = Tools::in_yolo();
        assert!(!t.may_ask());
        let ready = t.approve(&json!({"command": "echo hi"}), &|_, q| panic!("asked: {q}"));
        let ready = ready.unwrap_or_else(|e| panic!("not approved: {}", e.0));
        assert!(ready.plan.is_none() && ready.base.is_none() && ready.limits.is_none());
    }

    /// What the model reads of `cmd` in YOLO mode, with all else on Block:
    /// nobody is asked. On the others: `process_tests`.
    #[cfg(windows)]
    fn yolo_command(cmd: &str, timeout: f64) -> String {
        let (_dir, mut t) = Tools::in_yolo();
        let args = json!({"command": cmd, "timeout_s": timeout});
        t.call(&args, &|_, q| panic!("asked: {q}"), &|| false).1.unwrap().text().replace('\r', "")
    }

    /// It has Cube's own rights: none of its groups is taken away, and it can
    /// write to your registry, which the sandbox's token can't.
    #[cfg(windows)]
    #[test]
    fn yolo_is_in_no_sandbox() {
        let groups = "(& \"$env:SystemRoot\\System32\\whoami.exe\" /groups /fo csv /nh) -join \"`n\"";
        let own = std::process::Command::new("powershell").args(["-NoProfile", "-Command", groups]).output().unwrap();
        let own = String::from_utf8_lossy(&own.stdout).replace('\r', "");
        assert!(own.contains("S-1-5-32-545"), "{own}");
        assert_eq!(yolo_command(groups, 30.0), format!("exit 0\nstdout:\n{own}"));
        let out = yolo_command("$k = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Software', $true); $k.Name; $k.Close(); exit 7", 30.0);
        assert_eq!(out, "exit 7\nstdout:\nHKEY_CURRENT_USER\\Software\n");
    }

    /// How many `ping`s with this count run. The count is a run's own.
    #[cfg(windows)]
    fn pings(count: u32) -> usize {
        let ask = format!("@(Get-CimInstance Win32_Process -Filter \"Name='PING.EXE'\" | Where-Object CommandLine -match '-n {count} ').Count");
        let out = std::process::Command::new("powershell").args(["-NoProfile", "-Command", &ask]).output().unwrap();
        String::from_utf8_lossy(&out.stdout).trim().parse().unwrap()
    }

    /// What it starts ends with it, and the model is told, as on the others.
    #[cfg(windows)]
    #[test]
    fn yolo_leaves_nothing_running() {
        let own = 100_000 + std::process::id();
        assert_eq!(yolo_command("'hi'", 30.0), "exit 0\nstdout:\nhi\n", "nothing was left: nothing is said");
        let out = yolo_command(&format!("'hi'; Start-Process ping -ArgumentList '-n {own} 127.0.0.1' -WindowStyle Hidden"), 30.0);
        assert!(out.starts_with("exit 0\nBackground processes") && out.contains("stdout:\nhi\n"), "{out}");
        assert_eq!(pings(own), 0);
        let out = yolo_command(&format!("'before'; ping -n {own} 127.0.0.1 > $null; 'after'"), 3.0);
        assert!(out.starts_with("Command stopped after the 3 s timeout") && out.contains("were stopped") && !out.contains("\nafter"), "{out}");
        assert_eq!(pings(own), 0);
    }

    /// Also when Cube is killed outright. This test binary is that Cube, too.
    #[cfg(windows)]
    #[test]
    fn yolo_ends_with_cube() {
        if let Ok(count) = std::env::var("CUBE_TEST_YOLO") {
            yolo_command(&format!("ping -n {count} 127.0.0.1 > $null"), 40.0);
            return;
        }
        let own = 200_000 + std::process::id();
        let mut cube = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tools::tests::yolo_ends_with_cube"])
            .env("CUBE_TEST_YOLO", own.to_string())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let until = |runs: usize| {
            let end = std::time::Instant::now() + Duration::from_secs(25);
            while pings(own) != runs {
                assert!(std::time::Instant::now() < end, "ping -n {own}: not {runs}");
            }
        };
        until(1);
        cube.kill().unwrap();
        cube.wait().unwrap();
        until(0);
    }

    #[test]
    fn an_approval_shows_what_runs() {
        let (_dir, mut t) = Tools::in_temp("cube-shown", false);
        let asked = std::cell::RefCell::new(String::new());
        let ask = |_: ApprovalScope, q: &str| { *asked.borrow_mut() = q.into(); 'n' };
        t.call(&json!({"command": "rm -rf x\r\u{1b}[2Kecho \u{202e}safe\n\tls é", "timeout_s": 300}), &ask, &|| false);
        let q = asked.borrow();
        assert!(q.ends_with("Time limit: 300 s\n\nrm -rf x\\u{d}\\u{1b}[2Kecho \\u{202e}safe\n\tls é"), "{q}");
        assert_eq!(visible_path(Path::new("/srv/a\nTime limit: 1 s\r\u{202e}")), "/srv/a\\nTime limit: 1 s\\u{d}\\u{202e}");
        // Windows has no such names.
        #[cfg(unix)]
        {
            let odd = t.workdir.join("a\nNetwork: none");
            let mut t = Tools::new(odd, false).unwrap();
            t.call(&json!({"command": "ls"}), &|_, q| { assert!(q.contains("/a\\nNetwork: none\n\nls") && !q.contains("\nNetwork"), "{q}"); 'n' }, &|| false);
        }
    }

    /// The cut would lose a key's BEGIN line and show the rest of the key.
    #[test]
    fn a_secret_is_hidden_before_the_cut() {
        let key = format!("-----BEGIN OPENSSH PRIVATE KEY-----\n{}-----END OPENSSH PRIVATE KEY-----\n", "c2VjcmV0\n".repeat(SHOWN / 9));
        let out = Text { head: "log\n".repeat(SHOWN / 4) + &key + "after\n", ..Text::default() };
        let (dir, mut t) = Tools::in_temp("cube-saved", false);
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
        assert_eq!(crate::testing::mode(&file), 0o600);
        for _ in 0..SAVED_MAX {
            t.saved.write(&dir, "stdout", "x").unwrap();
        }
        assert!(!file.exists() && std::fs::read_dir(&*dir).unwrap().count() == SAVED_MAX, "the oldest went");
        drop(t);
        assert_eq!(std::fs::read_dir(&*dir).unwrap().count(), 0, "the files end with the session");
    }
}
