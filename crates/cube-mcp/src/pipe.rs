//! A server that Cube starts: a program that takes one JSON message a line and
//! answers so. What it writes to stderr is its log, kept for when it fails.
//!
//! It ends when its input does. That is also what happens when Cube is killed.

use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value;

/// How long a server has to end by itself.
const ENDS: Duration = Duration::from_secs(1);
/// Kept of its log.
const LOG: usize = 4096;

pub(crate) struct Pipe {
    child: Child,
    /// To a thread that writes: a server that doesn't read would hold up Cube.
    input: Option<Sender<Vec<u8>>>,
    /// Closed once the server closes its output.
    pub output: Receiver<Value>,
    log: Arc<Mutex<Vec<u8>>>,
}

impl Pipe {
    /// Start `command` in `folder` with the variables `env` and no others.
    pub fn start(command: &str, args: &[String], env: Vec<(OsString, OsString)>, folder: &Path) -> Result<Self, String> {
        let program = program(command, &env, folder).ok_or_else(|| missing(command))?;
        let mut c = Command::new(&program);
        c.args(args).env_clear().envs(env.iter().map(|(k, v)| (k, v))).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        // npx and uvx start programs next to them.
        if let Some(own) = program.parent() {
            let path = env.iter().find(|(k, _)| k.eq_ignore_ascii_case("PATH")).map(|(_, v)| v.clone()).unwrap_or_default();
            let dirs = std::env::split_paths(&path).chain([own.to_path_buf()]);
            if let Ok(path) = std::env::join_paths(dirs) {
                c.env("PATH", path);
            }
        }
        c.current_dir(folder);
        // Cube's own would send it to the project after all.
        #[cfg(unix)]
        c.env("PWD", folder).env_remove("OLDPWD");
        #[cfg(unix)]
        {
            // Ctrl+C in Cube's terminal isn't for it, and it is stopped with what it started.
            use std::os::unix::process::CommandExt;
            c.process_group(0);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            c.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = c.spawn().map_err(|e| format!("{} didn’t start: {e}", program.display()))?;
        let (mut stdin, stdout, mut stderr) = (child.stdin.take().expect("piped"), child.stdout.take().expect("piped"), child.stderr.take().expect("piped"));
        let (input, lines) = channel::<Vec<u8>>();
        std::thread::spawn(move || {
            while let Ok(line) = lines.recv() {
                if stdin.write_all(&line).and_then(|()| stdin.flush()).is_err() {
                    break;
                }
            }
        });
        let (tx, output) = channel();
        std::thread::spawn(move || {
            let mut out = BufReader::new(stdout);
            let mut line = vec![];
            loop {
                line.clear();
                match out.by_ref().take(super::LARGEST).read_until(b'\n', &mut line) {
                    Ok(0) | Err(_) => return,
                    // A server that prints something else besides is forgiven.
                    Ok(_) => {
                        if let Ok(v) = serde_json::from_slice::<Value>(&line)
                            && tx.send(v).is_err()
                        {
                            return;
                        }
                    }
                }
            }
        });
        let log = Arc::new(Mutex::new(vec![]));
        let keep = log.clone();
        std::thread::spawn(move || {
            let mut part = [0; 1024];
            while let Ok(n @ 1..) = stderr.read(&mut part) {
                let mut log = keep.lock().unwrap_or_else(|e| e.into_inner());
                log.extend_from_slice(&part[..n]);
                let over = log.len().saturating_sub(LOG);
                log.drain(..over);
            }
        });
        Ok(Self { child, input: Some(input), output, log })
    }

    pub fn send(&self, message: &Value) {
        if let Some(input) = &self.input {
            let _ = input.send(format!("{message}\n").into_bytes());
        }
    }

    pub fn alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    /// How it ended, with the last lines of its log.
    pub fn end(&mut self) -> String {
        // Its output can close a moment before it ends.
        let until = Instant::now() + ENDS;
        while self.alive() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        let how = match self.child.try_wait() {
            Ok(Some(status)) => format!("the server ended ({status})"),
            _ => "the server closed its output".into(),
        };
        // The thread that reads it may be behind.
        std::thread::sleep(Duration::from_millis(20));
        let log = self.log();
        if log.is_empty() { how } else { format!("{how}. Its last words:\n{log}") }
    }

    /// The last lines it logged.
    pub fn log(&self) -> String {
        let log = self.log.lock().unwrap_or_else(|e| e.into_inner());
        let text = String::from_utf8_lossy(&log).into_owned();
        let lines: Vec<&str> = text.lines().map(str::trim_end).filter(|l| !l.is_empty()).collect();
        lines[lines.len().saturating_sub(12)..].join("\n")
    }

    #[cfg(all(test, unix))]
    pub fn group(&self) -> i32 {
        self.child.id() as i32
    }

    #[cfg(unix)]
    fn signal(&self, signal: i32) {
        // SAFETY: plain call. The child leads its group and isn't reaped yet, so the number is still its own.
        unsafe { libc::killpg(self.child.id() as i32, signal) };
    }
}

impl Drop for Pipe {
    fn drop(&mut self) {
        self.input = None;
        let gone = |p: &mut Self, within: Duration| {
            let until = Instant::now() + within;
            while p.alive() {
                if Instant::now() >= until {
                    return false;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            true
        };
        if gone(self, ENDS) {
            return;
        }
        #[cfg(unix)]
        {
            self.signal(libc::SIGTERM);
            if gone(self, ENDS / 2) {
                return;
            }
            self.signal(libc::SIGKILL);
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The program `command` names: from PATH, then from where installers put
/// theirs, as an app started from a desktop often has a shorter PATH.
fn program(command: &str, env: &[(OsString, OsString)], folder: &Path) -> Option<PathBuf> {
    let var = |name: &str| env.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.clone());
    let home = var(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from).unwrap_or_default();
    let named = match command.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None => PathBuf::from(command),
    };
    // Windows finds .exe by itself, but npx is npx.cmd.
    let endings: &[&str] = if cfg!(windows) && named.extension().is_none() { &[".exe", ".cmd", ".bat"] } else { &[""] };
    let there = |p: &Path| endings.iter().map(|e| PathBuf::from(format!("{}{e}", p.display()))).find(|p| runs(p));
    if named.components().count() > 1 {
        return there(&folder.join(&named));
    }
    let usual = [home.join(".local/bin"), home.join(".cargo/bin"), home.join(".bun/bin"), "/opt/homebrew/bin".into(), "/usr/local/bin".into(), "/usr/bin".into()];
    let path = var("PATH").unwrap_or_default();
    std::env::split_paths(&path).chain(usual).filter(|d| d.is_absolute()).find_map(|d| there(&d.join(&named)))
}

fn runs(p: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    p.is_file()
}

fn missing(command: &str) -> String {
    let get = match command {
        "uvx" | "uv" => ". It comes with uv: https://docs.astral.sh/uv/",
        "npx" | "node" | "npm" => ". It comes with Node.js: https://nodejs.org",
        "docker" => ". It comes with Docker: https://docs.docker.com/get-docker/",
        _ => "",
    };
    format!("{command} isn’t installed, or not where Cube looks{get}")
}
