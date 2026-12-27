//! What shell commands leave running. A command's own processes end with it,
//! but one that detaches itself (a daemon, `setsid`) leaves its process group
//! and lives on, past Cube too: macOS has no job object or PID namespace to
//! hold it.
//!
//! What it can't leave is the sandbox: every descendant inherits it. Each Cube
//! denies a service name of its own there (`rule`), and `sandbox_check` tells
//! who has that denial. An app a command opens is started by launchd, outside
//! the sandbox, so it is never taken for one (an environment marker is
//! inherited by those apps, and hidden for system programs: lab 63).
//!
//! `guard` starts a shell that waits for Cube to end, however it ends (SIGKILL
//! included), then runs `cube stop_left`, which stops them all.

use std::collections::BTreeSet;
use std::ffi::{CString, c_char, c_int};
use std::io::Write;
use std::os::unix::process::CommandExt;
use std::process::{ChildStdin, Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use libc::{F_GETFD, F_SETFD, FD_CLOEXEC, PROC_PIDLISTFDS, SIGKILL, SIGTERM, fcntl, getdtablesize, getpgid, getpid, kill, proc_fdinfo, proc_listallpids, proc_pidinfo, setsid};

unsafe extern "C" {
    fn sandbox_check(pid: c_int, operation: *const c_char, filter: c_int, ...) -> c_int;
}

/// How long processes get to end by themselves after SIGTERM.
const GRACE: Duration = Duration::from_secs(2);

/// The hidden command `guard`'s shell runs once Cube is gone. Not `stop-left`:
/// a test binary stands in for `cube` and takes it as the name of a test.
pub const STOP: &str = "stop_left";

/// This Cube's own name, never used again: no other Cube's commands have it.
fn token() -> &'static str {
    static TOKEN: OnceLock<String> = OnceLock::new();
    TOKEN.get_or_init(|| {
        let started = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
        format!("{}-{}", std::process::id(), started.as_nanos())
    })
}

/// The lines of a command's sandbox profile that mark it as this Cube's. The
/// second name says that it isn't just any sandbox: where everything is closed
/// (`sandbox`), it has to be opened.
pub fn rule() -> String {
    format!("(deny mach-lookup (global-name \"cube.shell.{0}\"))\n(allow mach-lookup (global-name \"cube.shell.{0}.other\"))\n", token())
}

/// Every process with `token`'s denial.
fn marked(token: &str) -> BTreeSet<i32> {
    // An app in a sandbox of its own is denied any name: ours allows this one.
    let [ours, other] = ["", ".other"].map(|end| CString::new(format!("cube.shell.{token}{end}")).expect("no NUL"));
    let denied = |pid: i32, name: &CString| {
        const GLOBAL_NAME: c_int = 2;
        const NO_REPORT: c_int = 0x4000_0000;
        unsafe { sandbox_check(pid, c"mach-lookup".as_ptr(), GLOBAL_NAME | NO_REPORT, name.as_ptr()) == 1 }
    };
    // Room for more than there are: some start in between.
    let mut pids = vec![0i32; unsafe { proc_listallpids(std::ptr::null_mut(), 0) }.max(0) as usize + 256];
    let n = unsafe { proc_listallpids(pids.as_mut_ptr().cast(), size_of_val(&pids[..]) as c_int) };
    pids.truncate(n.max(0) as usize);
    pids.into_iter().filter(|&p| p > 0 && denied(p, &ours) && !denied(p, &other)).collect()
}

fn parent(pid: i32) -> Option<i32> {
    // proc_bsdshortinfo: pid, ppid, … (64 bytes).
    let mut info = [0u32; 16];
    const SHORT: c_int = 13;
    let size = size_of_val(&info) as c_int;
    (unsafe { proc_pidinfo(pid, SHORT, 0, info.as_mut_ptr().cast(), size) } == size).then_some(info[1] as i32)
}

/// Start `c` in a session of its own, with none of Cube's files open but the
/// three it is given. macOS makes a pipe and marks it to close in children in
/// two steps, so a child that another thread starts in between keeps it open
/// for as long as it runs, and whoever waits for that pipe to end waits as
/// long: for the watcher's, until Cube ends.
pub fn apart(c: &mut Command) {
    // SAFETY: between fork and exec only plain system calls run, on memory of
    // the child's own.
    unsafe { c.pre_exec(|| if setsid() < 0 { Err(std::io::Error::last_os_error()) } else { close_rest(); Ok(()) }) };
}

/// Mark all but stdin, stdout and stderr to close when the program starts. Not
/// closed at once: the standard library reports through one if it can't start.
fn close_rest() {
    const ROOM: usize = 1024;
    let mark = |fd: c_int| unsafe {
        let flags = fcntl(fd, F_GETFD);
        if fd > 2 && flags >= 0 && flags & FD_CLOEXEC == 0 {
            fcntl(fd, F_SETFD, flags | FD_CLOEXEC);
        }
    };
    let mut open = [proc_fdinfo { proc_fd: 0, proc_fdtype: 0 }; ROOM];
    let n = unsafe { proc_pidinfo(getpid(), PROC_PIDLISTFDS, 0, open.as_mut_ptr().cast(), size_of_val(&open) as c_int) };
    let n = n.max(0) as usize / size_of::<proc_fdinfo>();
    if (1..ROOM).contains(&n) {
        open.iter().take(n).for_each(|f| mark(f.proc_fd));
    } else {
        // Not told, or more than there is room for: all there can be.
        (3..unsafe { getdtablesize() }).for_each(mark);
    }
}

/// Cube's end of the pipe its watcher reads: gone with Cube.
static WATCHER: Mutex<Option<ChildStdin>> = Mutex::new(None);

/// Before each command: have the watcher that stops what is left once Cube is
/// gone. A shell waits, not `cube`, so `killall cube` doesn't take it along.
pub fn guard() -> Result<(), String> {
    let mut watcher = WATCHER.lock().unwrap();
    if watcher.is_some() {
        return Ok(());
    }
    let cube = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut c = Command::new("/bin/sh");
    // A line means they stay; the end of the pipe, that Cube is gone.
    c.args(["-c", r#"trap "" HUP INT QUIT TERM; read -r leave || exec "$0" "$@""#]).arg(cube).args([STOP, token()]);
    c.current_dir("/").stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null());
    // Out of the terminal's session, which may end with Cube.
    apart(&mut c);
    *watcher = c.spawn().map_err(|e| e.to_string())?.stdin;
    Ok(())
}

/// What commands that have ended left running, as command lines. Not the one
/// Cube is running now: that ends with Cube anyway.
pub fn running() -> Vec<String> {
    if WATCHER.lock().unwrap().is_none() {
        return vec![]; // no command has run
    }
    let me = std::process::id() as i32;
    let left: Vec<String> = marked(token()).into_iter().filter(|&p| parent(unsafe { getpgid(p) }) != Some(me)).map(|p| p.to_string()).collect();
    if left.is_empty() {
        return left;
    }
    let ps = Command::new("/bin/ps").args(["-ww", "-o", "command=", "-p", &left.join(",")]).output();
    let lines: Vec<String> = ps.map(|o| String::from_utf8_lossy(&o.stdout).lines().map(|l| l.replace(char::is_control, " ")).collect()).unwrap_or_default();
    // Still there but not described: say so rather than nothing.
    if lines.is_empty() { left.into_iter().map(|p| format!("process {p}")).collect() } else { lines }
}

/// Leave them running when Cube ends.
pub fn leave() {
    if let Some(w) = WATCHER.lock().unwrap().as_mut() {
        let _ = w.write_all(b"leave\n");
    }
}

/// `cube stop_left TOKEN`: ask every process of that Cube's commands to end,
/// and end those that haven't after `GRACE`.
pub fn stop(token: &str) {
    let start = Instant::now();
    let mut asked = BTreeSet::new();
    let mut none = 0;
    // Twice none: one can be between its fork and its sandbox.
    while none < 2 && start.elapsed() < GRACE * 2 {
        let left = marked(token);
        none = if left.is_empty() { none + 1 } else { 0 };
        for pid in left {
            if start.elapsed() > GRACE {
                unsafe { kill(pid, SIGKILL) };
            } else if asked.insert(pid) {
                unsafe { kill(pid, SIGTERM) };
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::os::fd::FromRawFd;

    /// A pipe another thread has made but not yet marked, as `pipe` leaves it.
    #[test]
    fn a_child_keeps_no_pipe_of_another_thread() {
        let mut ends = [0; 2];
        assert_eq!(unsafe { libc::pipe(ends.as_mut_ptr()) }, 0);
        let [mut from, to] = ends.map(|fd| unsafe { std::fs::File::from_raw_fd(fd) });
        let mut c = Command::new("/bin/sleep");
        c.arg("60").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        apart(&mut c);
        let mut child = c.spawn().unwrap();
        drop(to);
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || tx.send(from.read(&mut [0]).unwrap()));
        let read = rx.recv_timeout(Duration::from_secs(20));
        let runs = child.try_wait().unwrap().is_none();
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(runs && read == Ok(0), "{runs} {read:?}");
        // One that can't start still says so.
        let mut none = Command::new("/nonexistent");
        apart(&mut none);
        assert_eq!(none.spawn().unwrap_err().kind(), std::io::ErrorKind::NotFound);
    }
}
