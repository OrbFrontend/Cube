//! Lab 71: which files did a shell command read and change? Runs a command
//! the way Cube's `shell` does on Linux (the same bwrap arguments and PID 1
//! script, copied from cube-core `tools.rs`) in one of these modes:
//!   plain       as today
//!   strace      strace inside the namespace, around the command
//!   strace-out  strace around bwrap
//!   strace-d    strace inside, detached (-D)
//!   notify      a seccomp filter whose opens, renames, ... wait for this
//!               process to look at them (SECCOMP_RET_USER_NOTIF)
//!   notify-noring  notify, and io_uring answers "not supported"
//! Usage: file-trace run MODE [-t SECS] COMMAND   what one command touched
//!        file-trace suite DIR [MODE..]           cases with known answers
//!        file-trace bench DIR REPEATS COMMAND    wall time per mode
//! Paths are printed: run it on throwaway folders. x86_64 only.
mod notify;
mod strace;
mod suite;

use std::collections::BTreeMap;
use std::io::Read;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Mode { Plain, Strace, StraceOut, StraceD, Notify, NotifyNoRing }

impl Mode {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "plain" => Self::Plain, "strace" => Self::Strace, "strace-out" => Self::StraceOut,
            "strace-d" => Self::StraceD, "notify" => Self::Notify, "notify-noring" => Self::NotifyNoRing, _ => return None,
        })
    }
    pub fn name(self) -> &'static str {
        match self { Self::Plain => "plain", Self::Strace => "strace", Self::StraceOut => "strace-out", Self::StraceD => "strace-d", Self::Notify => "notify", Self::NotifyNoRing => "notify-noring" }
    }
}

/// What tells one state of a file from another.
#[derive(Clone, PartialEq, Debug)]
pub struct Stamp { ino: u64, size: u64, mtime: (i64, i64), dir: bool }

pub fn stamp(p: &Path) -> Option<Stamp> {
    let m = std::fs::symlink_metadata(p).ok()?;
    Some(Stamp { ino: m.ino(), size: m.size(), mtime: (m.mtime(), m.mtime_nsec()), dir: m.is_dir() })
}

#[derive(Default, Debug)]
pub struct Seen {
    pub read: bool,
    pub write: bool,
    /// Before the first write; None: not looked at (strace is too late to).
    pub before: Option<Option<Stamp>>,
    /// What was in it then, if it was small.
    pub old: Option<Vec<u8>>,
}

/// Every path the command opened, made, moved or removed.
#[derive(Default, Debug)]
pub struct Log {
    pub seen: BTreeMap<PathBuf, Seen>,
    pub events: usize,
    /// Calls whose path couldn't be read.
    pub blind: usize,
    /// It set up io_uring, whose opens no system call filter sees.
    pub uring: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum What { Read, Created, Changed, Deleted, /// strace can't tell created from changed.
    Wrote, /// Opened for writing, and the same after.
    Same }

impl Log {
    pub fn result(&self) -> BTreeMap<PathBuf, What> {
        let mut out = BTreeMap::new();
        for (p, s) in &self.seen {
            let after = stamp(p);
            let what = if !s.write { What::Read } else {
                match (&s.before, &after) {
                    (Some(None), Some(_)) => What::Created,
                    (Some(None), None) => continue, // a temporary file
                    (Some(Some(_)), None) => What::Deleted,
                    (Some(Some(b)), Some(a)) if b.dir && a.dir => continue,
                    (Some(b), a) if b == a => if s.read { What::Read } else { What::Same },
                    (Some(_), Some(_)) => What::Changed,
                    (None, Some(_)) => What::Wrote,
                    (None, None) => What::Deleted, // or temporary
                }
            };
            if what == What::Read && !after.as_ref().is_none_or(|a| !a.dir) { continue; }
            out.insert(p.clone(), what);
        }
        out
    }
}

/// Lines added and removed, moves not counted.
fn lines(old: &[u8], new: &[u8]) -> (usize, usize) {
    let mut n = std::collections::HashMap::<&[u8], i64>::new();
    for l in new.split(|b| *b == b'\n') { *n.entry(l).or_default() += 1; }
    for l in old.split(|b| *b == b'\n') { *n.entry(l).or_default() -= 1; }
    (n.values().filter(|v| **v > 0).sum::<i64>() as usize, -n.values().filter(|v| **v < 0).sum::<i64>() as usize)
}

pub fn system(p: &Path) -> bool {
    ["/usr", "/lib", "/lib64", "/bin", "/sbin", "/etc", "/proc", "/sys", "/dev", "/run", "/opt", "/nix", "/snap", "/var/lib", "/var/cache"].iter().any(|d| p.starts_with(d))
}

/// `p` without `.` and `..`. A `..` after a link goes where the kernel goes.
pub fn clean(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if let Ok(real) = out.canonicalize() { out = real; }
                out.pop();
            }
            c => out.push(c),
        }
    }
    out
}

/// Where a path leads: links in its folder followed, its own link only if `follow`.
pub fn real(p: &Path, follow: bool) -> PathBuf {
    if follow && let Ok(r) = p.canonicalize() { return r; }
    match (p.parent().and_then(|d| d.canonicalize().ok()), p.file_name()) {
        (Some(d), Some(n)) => d.join(n),
        _ => p.into(),
    }
}

pub struct Ran { pub status: String, pub stopped: bool, pub out: String, pub wall: Duration, pub log: Log }

pub fn run(mode: Mode, cmd: &str, dir: &Path, timeout: f64) -> Ran {
    // cube-core tools.rs `command`.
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
    let logfile = std::env::temp_dir().join(format!("file-trace-{}.log", std::process::id()));
    let _ = std::fs::remove_file(&logfile);
    let tracer = strace::args(&logfile, mode == Mode::StraceD);
    let w = dir.display().to_string();
    let bwrap = ["bwrap", "--bind", "/", "/", "--dev", "/dev", "--proc", "/proc", "--chdir", &w,
        "--die-with-parent", "--new-session", "--unshare-pid", "--as-pid-1", "--", "/usr/bin/bash", "-c", init].map(String::from);
    let mut argv: Vec<String> = Vec::new();
    if mode == Mode::StraceOut { argv.extend(tracer.clone()); }
    argv.extend(bwrap);
    if matches!(mode, Mode::Strace | Mode::StraceD) { argv.extend(tracer); }
    argv.extend(["/usr/bin/bash", "-c", cmd].map(String::from));
    argv[0] = format!("/usr/bin/{}", argv[0].trim_start_matches("/usr/bin/"));

    let mut c = Command::new(&argv[0]);
    c.args(&argv[1..]).current_dir(dir).env_remove("BASH_ENV").env_remove("ENV").process_group(0);
    let listener = matches!(mode, Mode::Notify | Mode::NotifyNoRing).then(|| notify::install(&mut c, mode == Mode::NotifyNoRing));
    let (ours, its) = UnixStream::pair().unwrap();
    let start = Instant::now();
    let mut child = c.stdin(Stdio::from(OwnedFd::from(its))).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().expect("spawn");
    drop(c);
    let watch = listener.map(notify::Watch::start);

    let mut so = child.stdout.take().unwrap();
    let mut se = child.stderr.take().unwrap();
    let mut fds = [&so as &dyn AsRawFd, &se].map(|p| libc::pollfd { fd: p.as_raw_fd(), events: libc::POLLIN, revents: 0 });
    let mut out = Vec::new();
    let mut pump = || {
        if unsafe { libc::poll(fds.as_mut_ptr(), 2, 5) } > 0 {
            let mut buf = [0; 16384];
            for (i, p) in [&mut so as &mut dyn Read, &mut se].into_iter().enumerate() {
                if fds[i].revents == 0 { continue; }
                match p.read(&mut buf) { Ok(n) if n > 0 => out.extend_from_slice(&buf[..n]), _ => fds[i].fd = -1 }
            }
        }
        fds.iter().any(|f| f.fd >= 0)
    };
    let status = loop {
        match child.try_wait().unwrap() {
            Some(s) => break Some(s),
            None if start.elapsed().as_secs_f64() > timeout => break None,
            None => { pump(); }
        }
    };
    // `stop` and `stop_namespace`.
    let pid = child.id() as i32;
    if status.is_none() {
        let mut pids = vec![pid];
        for _ in 0..2 { // strace-out has one more process on the way
            pids = pids.iter().flat_map(|p| std::fs::read_to_string(format!("/proc/{p}/task/{p}/children")).unwrap_or_default().split_whitespace().filter_map(|p| p.parse().ok()).collect::<Vec<i32>>()).collect();
            for p in &pids { unsafe { libc::kill(*p, libc::SIGKILL) }; }
            if mode != Mode::StraceOut { break; }
        }
    }
    let killed = unsafe { libc::killpg(pid, libc::SIGKILL) } == 0;
    let stopped = if status.is_none() { let _ = child.wait(); true } else {
        ours.set_nonblocking(true).unwrap();
        killed || matches!((&ours).read(&mut [0]), Ok(1))
    };
    let end = Instant::now() + Duration::from_secs(1);
    while pump() && Instant::now() < end {}
    let wall = start.elapsed();
    let log = match watch { Some(w) => w.finish(), None if mode != Mode::Plain => strace::parse(&logfile, dir), None => Log::default() };
    let _ = std::fs::remove_file(&logfile);
    let status = match status { None => "timed out".into(), Some(s) => match s.code() { Some(c) => format!("exit {c}"), None => format!("signal {}", s.signal().unwrap_or(0)) } };
    Ran { status, stopped, out: String::from_utf8_lossy(&out).into_owned(), wall, log }
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let a: Vec<&str> = a.iter().map(String::as_str).collect();
    match a.as_slice() {
        ["run", mode, rest @ ..] => {
            let (t, cmd) = match rest { ["-t", t, cmd] => (t.parse().unwrap(), *cmd), [cmd] => (30.0, *cmd), _ => panic!("usage") };
            let r = run(Mode::parse(mode).expect("mode"), cmd, &std::env::current_dir().unwrap(), t);
            print!("{}", r.out);
            println!("-- {} · stopped {} · {:.0?} · {} events · {} blind · io_uring {}", r.status, r.stopped, r.wall, r.log.events, r.log.blind, r.log.uring);
            let all = r.log.result();
            for (p, w) in all.iter().filter(|(p, _)| !system(p)) {
                let d = r.log.seen[p].old.as_ref().filter(|_| *w == What::Changed).and_then(|o| Some(lines(o, &std::fs::read(p).ok()?)));
                println!("{w:?} {}{}", p.display(), d.map_or(String::new(), |(a, b)| format!(" +{a} -{b}")));
            }
            println!("-- and {} system files", all.keys().filter(|p| system(p)).count());
        }
        ["suite", dir, modes @ ..] => suite::suite(Path::new(dir), modes),
        ["bench", dir, n, cmd] => suite::bench(Path::new(dir), n.parse().unwrap(), cmd),
        _ => eprintln!("usage: file-trace run|suite|bench (see main.rs)"),
    }
}
