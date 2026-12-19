//! The code tool (the pi lesson): the model can write and run code, not
//! only click. One tool, `shell`: reading and writing files, scripting apps
//! (`osascript` on macOS) and everything else go through it. Every call is
//! shown and approved (once / this session, or trusted for full auto), and
//! audited by the caller.
//!
//! No network (unless --net), writes only inside the work dir (+ temp),
//! reads anywhere. Timeout. macOS: zsh under a `sandbox-exec` profile.
//! Linux: bash (or POSIX sh where there is no bash) under `bwrap` (read-only
//! root, the work dir bound writable, a private /tmp, a new session so it
//! can't type into the terminal); without bwrap the tool refuses to run.
//! Windows: Windows PowerShell in an AppContainer (cube-windows `sandbox`):
//! no network unless allowed, writes only in the work dir, and reads limited
//! to system and program folders.
//!
//! The shell is Cube's choice, never the user's login shell: the model writes
//! one syntax, and the user's startup files (~/.zshenv, $BASH_ENV) stay out,
//! so a command behaves the same on every machine. The sandbox holds the shell's own
//! processes only: apps it asks to do something (Apple Events, `open`, the
//! session bus) are not sandboxed, so approval is the guard for those.

#[cfg(unix)]
use std::io::Read;
#[cfg(all(test, target_os = "linux"))]
use std::path::Path;
use std::path::PathBuf;
#[cfg(unix)]
use std::process::{Command, Stdio};
use std::sync::OnceLock;
#[cfg(unix)]
use std::time::Instant;
use std::time::Duration;

use serde_json::{Value, json};

pub struct Tools {
    pub workdir: PathBuf,
    pub allow_net: bool,
    /// Approved for the whole run (full auto, or "s" at a prompt).
    pub session_approved: bool,
}

/// The tool's name, as the model calls it.
pub const NAME: &str = "shell";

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
/// without profile scripts; started by the sandbox (`-EncodedCommand`).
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

pub fn schema(allow_net: bool) -> Value {
    let scripting = if cfg!(target_os = "macos") {
        " `osascript` scripts apps directly (AppleScript or JXA)."
    } else if cfg!(windows) {
        " Commands start in the working directory, mounted as the drive Work:. Files outside it and system folders can't be read."
    } else {
        ""
    };
    let network = if allow_net { "Network access enabled." } else { "Network access blocked." };
    json!({"type":"function","function":{"name":NAME,
        "description":format!("Run a sandboxed {} command. Write files in the working directory or temporary storage. {network}{scripting} Returns exit status and truncated stdout and stderr.", shell().name),
        "parameters":{"type":"object","required":["command"],"properties":{
            "command":{"type":"string"},"timeout_s":{"type":"number","description":"default 30, max 120"}}}}})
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

impl Tools {
    pub fn new(workdir: PathBuf, allow_net: bool, session_approved: bool) -> Result<Self, String> {
        std::fs::create_dir_all(&workdir).map_err(|e| format!("Could not create the shell working directory {}: {e}", workdir.display()))?;
        let workdir = workdir.canonicalize().map_err(|e| e.to_string())?;
        // Without the `\\?\` that canonicalize adds: approvals show this path.
        #[cfg(windows)]
        let workdir = cube_windows::sandbox::plain_path(&workdir);
        Ok(Self { workdir, allow_net, session_approved })
    }

    /// The log summary and the command's output. None means approval
    /// didn't come through.
    pub fn call(&mut self, args: &Value, ask: &dyn Fn(&str) -> char) -> (String, Option<String>) {
        let cmd = args["command"].as_str().unwrap_or("").to_string();
        if !self.session_approved {
            let q = format!("Run this shell command?\nWorking directory · {}\n\n{cmd}", self.workdir.display());
            match ask(&q) {
                'y' => {}
                's' => self.session_approved = true,
                _ => return (format!("Shell {cmd:?} → skipped"), None),
            }
        }
        let timeout = args["timeout_s"].as_f64().unwrap_or(30.0).clamp(1.0, 120.0);
        let r = self.run_shell(&cmd, timeout);
        (format!("Shell {:?} → {}", truncate(&cmd, 80), r.lines().next().unwrap_or("")), Some(r))
    }

    #[cfg(target_os = "macos")]
    fn profile(&self) -> String {
        let w = self.workdir.display();
        let net = if self.allow_net { "" } else { "(deny network*)\n(allow network* (local unix))\n" };
        format!(
            "(version 1)\n(allow default)\n{net}(deny file-write*)\n(allow file-write* (subpath \"{w}\") (subpath \"/private/var/folders\") (subpath \"/private/tmp\") (literal \"/dev/null\") (literal \"/dev/tty\") (literal \"/dev/stdout\") (literal \"/dev/stderr\"))\n"
        )
    }

    #[cfg(unix)]
    fn run_shell(&self, cmd: &str, timeout: f64) -> String {
        match self.command(cmd) {
            Ok(mut c) => run(&mut c, timeout),
            Err(e) => e,
        }
    }

    #[cfg(windows)]
    fn run_shell(&self, cmd: &str, timeout: f64) -> String {
        match cube_windows::sandbox::run(cmd, &self.workdir, self.allow_net, Duration::from_secs_f64(timeout)) {
            Ok(o) => report(o.code.map(|c| c.to_string()), timeout, &o.stdout, &o.stderr),
            Err(e) => e,
        }
    }

    /// The sandboxed shell running `cmd`, not yet started.
    #[cfg(target_os = "macos")]
    fn command(&self, cmd: &str) -> Result<Command, String> {
        let sh = shell();
        let mut c = Command::new("/usr/bin/sandbox-exec");
        c.args(["-p", &self.profile()]).arg(&sh.path).args(sh.args).arg(cmd).current_dir(&self.workdir);
        Ok(c)
    }

    /// bwrap arguments: read-only root, the work dir writable, private /tmp,
    /// no network unless allowed, a new session (no TIOCSTI into our tty).
    #[cfg(target_os = "linux")]
    fn sandbox_args(&self) -> Vec<String> {
        let w = self.workdir.display().to_string();
        let mut a: Vec<String> = ["--ro-bind", "/", "/", "--dev", "/dev", "--proc", "/proc", "--tmpfs", "/tmp", "--bind", &w, &w, "--chdir", &w, "--die-with-parent", "--new-session"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        if !self.allow_net {
            a.push("--unshare-net".into());
        }
        a
    }

    #[cfg(target_os = "linux")]
    fn command(&self, cmd: &str) -> Result<Command, String> {
        let Some(bwrap) = find("bwrap") else {
            return Err("Install bubblewrap (the bwrap command) to run shell commands, from your distribution's packages (Debian/Ubuntu: sudo apt install bubblewrap)".into());
        };
        let sh = shell();
        let mut c = Command::new(bwrap);
        c.args(self.sandbox_args()).arg("--").arg(&sh.path).args(sh.args).arg(cmd).current_dir(&self.workdir).env_remove("BASH_ENV").env_remove("ENV");
        Ok(c)
    }
}

/// Run with a timeout; report exit code, stdout, stderr.
#[cfg(unix)]
fn run(cmd: &mut Command, timeout: f64) -> String {
    let mut child = match cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn() {
        Ok(c) => c,
        Err(e) => return format!("Could not start the shell command: {e}"),
    };
    // Drain pipes on threads so a chatty process can't block on a full pipe.
    fn drain(mut r: impl Read + Send + 'static) -> std::thread::JoinHandle<String> {
        std::thread::spawn(move || {
            let mut s = String::new();
            let _ = r.read_to_string(&mut s);
            s
        })
    }
    let (to, te) = (drain(child.stdout.take().unwrap()), drain(child.stderr.take().unwrap()));
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) if start.elapsed().as_secs_f64() < timeout => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let (o, e) = (to.join().unwrap_or_default(), te.join().unwrap_or_default());
    report(status.map(|st| st.code().map(|c| c.to_string()).unwrap_or_else(|| "signal".into())), timeout, &o, &e)
}

/// What the model is shown: exit code (None: the timeout stopped it), then
/// stdout and stderr, cut with room for stderr however long stdout is.
fn report(code: Option<String>, timeout: f64, o: &str, e: &str) -> String {
    let code = match code {
        Some(c) => format!("exit {c}"),
        None => format!("Command stopped after the {timeout:.0} s timeout"),
    };
    format!("{code}\nstdout:\n{}\nstderr:\n{}", truncate(o, 2000), truncate(e, 1000))
}

#[cfg(all(test, target_os = "linux"))]
mod linux_tests {
    use super::*;

    #[test]
    fn shell_is_sandboxed() {
        if find("bwrap").is_none() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("cube-sbx-{}", std::process::id()));
        let t = Tools::new(dir.clone(), false, false).unwrap();
        let out = t.run_shell("echo hi > inside.txt && cat inside.txt", 10.0);
        assert!(out.contains("hi"), "work dir is writable: {out}");
        assert!(dir.join("inside.txt").exists());
        let home = std::env::var("HOME").unwrap();
        let probe = format!("{home}/.cube-sandbox-escape-{}", std::process::id());
        let out = t.run_shell(&format!("touch {probe}"), 10.0);
        assert!(!Path::new(&probe).exists(), "home is read-only: {out}");
        let out = t.run_shell("cat /proc/net/dev | tail -n +3 | cut -d: -f1 | tr -d ' '", 10.0);
        assert!(!out.contains("eth") && !out.contains("wl") && !out.contains("en"), "no network devices but lo: {out}");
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
        let t = Tools::new(dir.clone(), false, false).unwrap();
        let mut c = t.command("echo \"[${BASH_ENV-}${ENV-}]\"").unwrap();
        let out = run(&mut c, 10.0);
        assert!(out.starts_with("exit 0") && out.contains("[]"), "BASH_ENV and ENV unset: {out}");
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[cfg(all(test, target_os = "macos"))]
mod macos_tests {
    use super::*;

    #[test]
    fn user_zsh_startup_files_are_skipped() {
        let dir = std::env::temp_dir().join(format!("cube-rc-{}", std::process::id()));
        let zdot = dir.join("zdot");
        std::fs::create_dir_all(&zdot).unwrap();
        std::fs::write(zdot.join(".zshenv"), "echo LOADED_ZSHENV\n").unwrap();
        let t = Tools::new(dir.join("work"), false, false).unwrap();
        let mut c = t.command("echo ran").unwrap();
        c.env("ZDOTDIR", &zdot);
        let out = run(&mut c, 10.0);
        assert!(out.starts_with("exit 0") && out.contains("ran") && !out.contains("LOADED_ZSHENV"), "{out}");
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approval_once_session_or_no() {
        let dir = std::env::temp_dir().join(format!("cube-tools-{}", std::process::id()));
        let mut t = Tools::new(dir.clone(), false, false).unwrap();
        // Windows PowerShell 5.1 has no `&&`.
        let write = if cfg!(windows) { "Set-Content f.txt hi; Get-Content f.txt" } else { "echo hi > f.txt && cat f.txt" };
        let args = json!({"command": write});
        let (summary, result) = t.call(&args, &|_| 'n');
        assert!(result.is_none() && summary.ends_with("skipped") && !dir.join("f.txt").exists());
        let (_, result) = t.call(&args, &|_| 's');
        let result = result.unwrap();
        assert!(result.starts_with("exit 0") && result.contains("hi"), "{result}");
        assert!(t.session_approved, "'s' trusts the rest of the session");
        let (_, result) = t.call(&json!({"command": "echo again"}), &|_| panic!("not asked again"));
        assert!(result.unwrap().contains("again"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
