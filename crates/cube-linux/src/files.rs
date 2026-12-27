//! Which files a command under bwrap reads and changes (lab 71). A seccomp
//! filter goes on bwrap before it starts, so everything it starts has it. A
//! call that opens a file for its content, or makes, moves or removes one,
//! waits until a thread here has read the path and looked at the file; then
//! it goes on in the kernel as if nothing had happened. So a file is seen as
//! it was before it is written.
//!
//! This is a record, not a guard: it refuses nothing and can be got around
//! (`sandbox` has the guard). The paths a command names are those of its
//! sandbox: the `Plan` says which files they are, and which attempts fail.
//! Not seen: what another process does for the command (systemd, Docker),
//! chmod and chown, 32-bit programs. io_uring opens files past any filter, so
//! it is answered "not supported" and programs use ordinary calls.
//!
//! strace was the other route: it keeps a command waiting for what it left in
//! the background, or breaks debuggers.

use std::collections::{BTreeMap, HashMap};
use std::ffi::{CString, OsString};
use std::io::Read;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::os::unix::net::UnixDatagram;
use std::os::unix::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, sync_channel};
use std::time::Duration;

pub use cube_frame::files::Touched;
use cube_frame::sandbox::{Place, Plan};

/// Files followed for one command: this many read, and as many again changed.
const MOST: usize = 10_000;
/// Attempts that failed, kept for one command.
const REFUSED: usize = 200;
/// The largest file whose lines are compared, and all of one command's.
const TEXT: u64 = 1 << 20;
const TEXTS: u64 = 16 << 20;
/// Looking at the files again once the command has ended. Not without a
/// limit: a dead network mount can hold it for good.
const LAST_LOOK: Duration = Duration::from_secs(2);

/// Folders whose files a program reads just by running.
const SYSTEM: [&str; 13] = ["/usr", "/lib", "/lib32", "/lib64", "/bin", "/sbin", "/etc", "/run", "/opt", "/nix", "/snap", "/var/lib", "/var/cache"];
/// Not files.
const KERNEL: [&str; 3] = ["/proc", "/sys", "/dev"];

/// A filter on a command that hasn't started, or why there is none.
pub struct Trace(Result<UnixDatagram, String>, Option<Arc<Plan>>);

impl Trace {
    /// Follow `bwrap` and what it runs. Where that isn't possible the command
    /// starts as it would have. `plan`: its sandbox, if it has one.
    pub fn on(bwrap: &mut Command, plan: Option<Arc<Plan>>) -> Self {
        // The filter needs no_new_privs, which takes a setuid program's away.
        if std::fs::metadata(bwrap.get_program()).is_ok_and(|m| m.mode() & libc::S_ISUID != 0) {
            return Self(Err("bwrap is setuid here".into()), None);
        }
        let Some(filter) = filter() else { return Self(Err("not on this processor".into()), None) };
        let (ours, its) = match UnixDatagram::pair() {
            Ok(p) => p,
            Err(e) => return Self(Err(e.to_string()), None),
        };
        // SAFETY: only system calls run between fork and exec, on memory that
        // was there before.
        unsafe { bwrap.pre_exec(move || install(&filter, its.as_raw_fd())) };
        Self(Ok(ours), plan)
    }

    /// Once the command has started. It waits at its first file until then.
    pub fn start(self) -> Watch {
        let Self(filter, plan) = self;
        Watch(filter.and_then(|s| listener(&s)).map(|listener| {
            let (tx, rx) = sync_channel(1);
            std::thread::spawn(move || drop(tx.send(follow(&listener, plan).touched())));
            rx
        }))
    }
}

pub struct Watch(Result<Receiver<Touched>, String>);

impl Watch {
    /// What the command touched, once all its processes are gone. Err says
    /// why that isn't known.
    pub fn finish(self) -> Result<Touched, String> {
        self.0?.recv_timeout(LAST_LOOK).map_err(|_| "looking at the files took too long".into())
    }
}

// ---- the filter -------------------------------------------------------------

const RECV: u64 = 0xC050_2100;
const SEND: u64 = 0xC018_2101;
const SET_FLAGS: u64 = 0x4008_2104;
/// Signals don't interrupt a call that waits here: Go sends itself many.
/// Linux 5.19.
const WAIT_KILLABLE: libc::c_ulong = 1 << 5;

#[cfg(target_arch = "x86_64")]
mod arch {
    pub const AUDIT: u32 = 0xC000_003E;
    /// Calls that open a file, and which argument has the flags.
    pub const OPENS: &[(i64, u32)] = &[(libc::SYS_openat, 2), (libc::SYS_open, 1)];
    /// The rest, but for those that every processor has (`super::PATHS`).
    pub const OLD: &[i64] = &[
        libc::SYS_creat, libc::SYS_rename, libc::SYS_renameat, libc::SYS_unlink, libc::SYS_rmdir,
        libc::SYS_mkdir, libc::SYS_link, libc::SYS_symlink,
    ];
}

#[cfg(target_arch = "aarch64")]
mod arch {
    pub const AUDIT: u32 = 0xC000_00B7;
    pub const OPENS: &[(i64, u32)] = &[(libc::SYS_openat, 2)];
    pub const OLD: &[i64] = &[libc::SYS_renameat];
}

#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
mod arch {
    pub const AUDIT: u32 = 0;
    pub const OPENS: &[(i64, u32)] = &[];
    pub const OLD: &[i64] = &[];
}

const PATHS: [i64; 7] = [
    libc::SYS_openat2, libc::SYS_truncate, libc::SYS_renameat2, libc::SYS_unlinkat, libc::SYS_mkdirat,
    libc::SYS_linkat, libc::SYS_symlinkat,
];

/// Answered "not supported": what it opens would go unseen.
pub const IO_URING_SETUP: i64 = libc::SYS_io_uring_setup;

/// Opened to list a folder, or for its place only: not for its content.
const NOT_CONTENT: i32 = libc::O_DIRECTORY | libc::O_PATH;

/// None on a processor whose call numbers aren't listed.
fn filter() -> Option<Vec<libc::sock_filter>> {
    let op = |code: u32, k: u32, jt: usize, jf: usize| libc::sock_filter { code: code as u16, jt: jt as u8, jf: jf as u8, k };
    let load = |at: u32| op(libc::BPF_LD | libc::BPF_W | libc::BPF_ABS, at, 0, 0);
    let equal = |k: u32, jt, jf| op(libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K, k, jt, jf);
    let ret = |k: u32| op(libc::BPF_RET | libc::BPF_K, k, 0, 0);
    if arch::OPENS.is_empty() {
        return None;
    }
    // `seccomp_data`: the call's number, the processor, then (at 16) its
    // arguments, 8 bytes each, low half first.
    let mut f = vec![load(4), equal(arch::AUDIT, 1, 0), ret(libc::SECCOMP_RET_ALLOW), load(0)];
    for (call, flags) in arch::OPENS {
        f.push(equal(*call as u32, 0, 4));
        f.push(load(16 + 8 * flags));
        f.push(op(libc::BPF_JMP | libc::BPF_JSET | libc::BPF_K, NOT_CONTENT as u32, 0, 1));
        f.push(ret(libc::SECCOMP_RET_ALLOW));
        f.push(ret(libc::SECCOMP_RET_USER_NOTIF));
    }
    for call in arch::OLD.iter().chain(&PATHS) {
        f.push(equal(*call as u32, 0, 1));
        f.push(ret(libc::SECCOMP_RET_USER_NOTIF));
    }
    f.push(equal(IO_URING_SETUP as u32, 0, 1));
    f.push(ret(libc::SECCOMP_RET_ERRNO | libc::ENOSYS as u32));
    f.push(ret(libc::SECCOMP_RET_ALLOW));
    Some(f)
}

/// Room for one descriptor in a message, aligned as its header needs.
type Control = [u64; 4];

/// In the child, before it becomes bwrap: put the filter on, and send Cube
/// the errno, with the filter's listener if that is 0. Fails, and with it the
/// command, only when the filter is on and nobody would answer it.
fn install(filter: &[libc::sock_filter], to: RawFd) -> std::io::Result<()> {
    // SAFETY: `prog`, `errno` and `control` outlive the calls that read them.
    unsafe {
        let prog = libc::sock_fprog { len: filter.len() as u16, filter: filter.as_ptr().cast_mut() };
        let fd = if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) == 0 {
            libc::syscall(libc::SYS_seccomp, libc::SECCOMP_SET_MODE_FILTER, libc::SECCOMP_FILTER_FLAG_NEW_LISTENER | WAIT_KILLABLE, &prog) as RawFd
        } else {
            -1
        };
        let mut errno = if fd < 0 { *libc::__errno_location() } else { 0 };
        let mut iov = libc::iovec { iov_base: (&raw mut errno).cast(), iov_len: 4 };
        let mut control: Control = [0; 4];
        let mut m: libc::msghdr = std::mem::zeroed();
        m.msg_iov = &mut iov;
        m.msg_iovlen = 1;
        if fd >= 0 {
            m.msg_control = control.as_mut_ptr().cast();
            m.msg_controllen = libc::CMSG_SPACE(4) as _;
            let h = libc::CMSG_FIRSTHDR(&m);
            (*h).cmsg_level = libc::SOL_SOCKET;
            (*h).cmsg_type = libc::SCM_RIGHTS;
            (*h).cmsg_len = libc::CMSG_LEN(4) as _;
            libc::CMSG_DATA(h).cast::<RawFd>().write_unaligned(fd);
        }
        if libc::sendmsg(to, &m, libc::MSG_NOSIGNAL) < 0 && fd >= 0 { Err(std::io::Error::last_os_error()) } else { Ok(()) }
    }
}

/// What `install` sent: it has by the time the command has started.
fn listener(from: &UnixDatagram) -> Result<OwnedFd, String> {
    let mut errno = 0i32;
    // SAFETY: the buffers outlive the call, and the descriptor is ours alone.
    unsafe {
        let mut iov = libc::iovec { iov_base: (&raw mut errno).cast(), iov_len: 4 };
        let mut control: Control = [0; 4];
        let mut m: libc::msghdr = std::mem::zeroed();
        m.msg_iov = &mut iov;
        m.msg_iovlen = 1;
        m.msg_control = control.as_mut_ptr().cast();
        m.msg_controllen = std::mem::size_of::<Control>() as _;
        if libc::recvmsg(from.as_raw_fd(), &mut m, libc::MSG_CMSG_CLOEXEC | libc::MSG_DONTWAIT) < 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        let h = libc::CMSG_FIRSTHDR(&m);
        if !h.is_null() {
            return Ok(OwnedFd::from_raw_fd(libc::CMSG_DATA(h).cast::<RawFd>().read_unaligned()));
        }
    }
    Err(match errno {
        libc::EINVAL => "it takes Linux 5.19".into(),
        libc::EBUSY => "Cube is itself run by something that follows it this way".into(),
        e => std::io::Error::from_raw_os_error(e).to_string(),
    })
}

// ---- the calls --------------------------------------------------------------

/// Look at every call the filter holds, until the last process that has the
/// filter is gone. Nothing here may panic: with the listener gone, the
/// command's calls would fail.
fn follow(listener: &OwnedFd, plan: Option<Arc<Plan>>) -> Log {
    let fd = listener.as_raw_fd();
    // Wake the caller on this CPU: faster for one process, from Linux 6.6.
    unsafe { libc::ioctl(fd, SET_FLAGS as _, 1u64) };
    let mut log = Log { plan, ..Log::default() };
    let mut ours: HashMap<u32, bool> = HashMap::new();
    loop {
        let mut p = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
        if unsafe { libc::poll(&mut p, 1, -1) } < 0 {
            continue;
        }
        if p.revents & libc::POLLIN == 0 {
            return log;
        }
        // SAFETY: both are plain numbers, of the size the kernel expects.
        let mut call: libc::seccomp_notif = unsafe { std::mem::zeroed() };
        if unsafe { libc::ioctl(fd, RECV as _, &mut call) } != 0 {
            continue; // the caller was killed meanwhile
        }
        if !*ours.entry(call.pid).or_insert_with(|| setup(call.pid)) {
            look(&mut log, &call);
        }
        let mut answer: libc::seccomp_notif_resp = unsafe { std::mem::zeroed() };
        answer.id = call.id;
        answer.flags = libc::SECCOMP_USER_NOTIF_FLAG_CONTINUE as u32;
        unsafe { libc::ioctl(fd, SEND as _, &mut answer) };
    }
}

/// Whether thread `tid` is bwrap or its namespace's PID 1, not the command.
fn setup(tid: u32) -> bool {
    let status = std::fs::read_to_string(format!("/proc/{tid}/status")).unwrap_or_default();
    let ids: Vec<&str> = status.lines().find_map(|l| l.strip_prefix("NSpid:")).unwrap_or("").split_whitespace().collect();
    ids.len() < 2 || ids[1..] == ["1"]
}

/// A folder's descriptor, a path's address, how it is used, and whether a
/// link at its end is followed.
type Target = (i32, u64, Use, bool);

#[derive(Clone, Copy, PartialEq)]
enum Use { Read, Write, Both }

fn look(log: &mut Log, call: &libc::seccomp_notif) {
    let a = call.data.args;
    let here = libc::AT_FDCWD;
    let write = |dir: u64, path: u64| (dir as i32, path, Use::Write, false);
    let opened = |flags: i32| match flags & libc::O_ACCMODE {
        libc::O_RDWR => Use::Both,
        libc::O_RDONLY if flags & (libc::O_CREAT | libc::O_TRUNC) == 0 => Use::Read,
        _ => Use::Write,
    };
    let targets: [Option<Target>; 2] = match i64::from(call.data.nr) {
        libc::SYS_openat => [Some((a[0] as i32, a[1], opened(a[2] as i32), true)), None],
        libc::SYS_openat2 => {
            let mut flags = [0; 8];
            if memory(call.pid, a[2], &mut flags) < 8 {
                return;
            }
            let flags = u64::from_ne_bytes(flags) as i32;
            if flags & NOT_CONTENT != 0 {
                return;
            }
            [Some((a[0] as i32, a[1], opened(flags), true)), None]
        }
        libc::SYS_truncate => [Some((here, a[0], Use::Write, true)), None],
        libc::SYS_unlinkat | libc::SYS_mkdirat => [Some(write(a[0], a[1])), None],
        libc::SYS_renameat | libc::SYS_renameat2 => [Some(write(a[0], a[1])), Some(write(a[2], a[3]))],
        libc::SYS_linkat => [Some(write(a[2], a[3])), None],
        libc::SYS_symlinkat => [Some(write(a[1], a[2])), None],
        #[cfg(target_arch = "x86_64")]
        nr => match nr {
            libc::SYS_open => [Some((here, a[0], opened(a[1] as i32), true)), None],
            libc::SYS_creat => [Some((here, a[0], Use::Write, true)), None],
            libc::SYS_unlink | libc::SYS_rmdir | libc::SYS_mkdir => [Some((here, a[0], Use::Write, false)), None],
            libc::SYS_rename => [Some((here, a[0], Use::Write, false)), Some((here, a[1], Use::Write, false))],
            libc::SYS_link | libc::SYS_symlink => [Some((here, a[1], Use::Write, false)), None],
            _ => return,
        },
        #[cfg(not(target_arch = "x86_64"))]
        _ => return,
    };
    for (dir, path, how, follow) in targets.into_iter().flatten() {
        // Unreadable when the process is being ended: then it opens nothing.
        if let Some(path) = path_at(call.pid, dir, path) {
            log.note(&path, how, follow);
        }
    }
}

/// Fill `to` from address `at` of thread `tid`: how many bytes came.
fn memory(tid: u32, at: u64, to: &mut [u8]) -> usize {
    let ours = libc::iovec { iov_base: to.as_mut_ptr().cast(), iov_len: to.len() };
    let its = libc::iovec { iov_base: at as *mut _, iov_len: to.len() };
    // SAFETY: writes only into `to`.
    usize::try_from(unsafe { libc::process_vm_readv(tid as i32, &ours, 1, &its, 1, 0) }).unwrap_or(0)
}

/// The path a call names, from the folder it is relative to.
fn path_at(tid: u32, dir: i32, mut at: u64) -> Option<PathBuf> {
    let mut path = Vec::new();
    loop {
        // To the end of the page: the next one may not be there.
        let mut page = [0; 4096];
        let n = memory(tid, at, &mut page[..4096 - (at % 4096) as usize]);
        if let Some(end) = page[..n].iter().position(|b| *b == 0) {
            path.extend_from_slice(&page[..end]);
            break;
        }
        if n == 0 || path.len() > libc::PATH_MAX as usize {
            return None;
        }
        path.extend_from_slice(&page[..n]);
        at += n as u64;
    }
    let path = PathBuf::from(OsString::from_vec(path));
    if path.is_absolute() || path.as_os_str().is_empty() {
        return Some(path).filter(|p| p.is_absolute());
    }
    let dir = if dir == libc::AT_FDCWD { "cwd".into() } else { format!("fd/{dir}") };
    Some(std::fs::read_link(format!("/proc/{tid}/{dir}")).ok()?.join(path))
}

// ---- the files --------------------------------------------------------------

/// What tells one state of a file from another.
#[derive(Clone, PartialEq)]
struct Stamp {
    file: (u64, u64),
    size: u64,
    time: (i64, i64),
    dir: bool,
    /// A regular file: opening anything else could wait, or do something.
    regular: bool,
}

impl Stamp {
    fn of(p: &Path) -> Option<Self> {
        let m = std::fs::symlink_metadata(p).ok()?;
        Some(Self { file: (m.dev(), m.ino()), size: m.size(), time: (m.mtime(), m.mtime_nsec()), dir: m.is_dir(), regular: m.is_file() })
    }
}

/// A file as it was before the command first wrote to it.
struct Before {
    stamp: Option<Stamp>,
    text: Option<Vec<u8>>,
}

#[derive(Default)]
struct Seen {
    read: bool,
    written: Option<Before>,
}

#[derive(Default)]
struct Log {
    /// The command's sandbox, if it has one.
    plan: Option<Arc<Plan>>,
    refused: BTreeMap<PathBuf, bool>,
    seen: BTreeMap<PathBuf, Seen>,
    /// Bytes of old text held.
    held: u64,
    missed: usize,
}

impl Log {
    fn note(&mut self, path: &Path, how: Use, follow: bool) {
        let within = |p: &Path, dirs: &[&str]| dirs.iter().any(|d| p.starts_with(d));
        if how == Use::Read && self.plan.is_some() && within(path, &SYSTEM) && !path.components().any(|c| c == Component::ParentDir) {
            return;
        }
        let path = match &self.plan {
            Some(plan) => match plan.find(path, follow) {
                (_, Place::Open { at, write }) if write || how == Use::Read => at,
                (path, Place::Open { .. } | Place::Shut) => {
                    if self.refused.len() < REFUSED {
                        *self.refused.entry(path).or_default() |= how != Use::Read;
                    }
                    return;
                }
                (_, Place::Own) => return,
            },
            None => {
                let path = clean(path);
                if within(&path, &KERNEL) || how == Use::Read && within(&path, &SYSTEM) {
                    return;
                }
                real(&path, follow)
            }
        };
        let stamp = Stamp::of(&path);
        let there = stamp.as_ref().is_some_and(|s| !s.dir);
        if how == Use::Read && !(there && readable(&path)) {
            return;
        }
        // A link can lead there too.
        if within(&path, &KERNEL) || how == Use::Read && within(&path, &SYSTEM) {
            return;
        }
        let room = if how == Use::Read { MOST } else { 2 * MOST };
        if self.seen.len() >= room && !self.seen.contains_key(&path) {
            self.missed += 1;
            return;
        }
        let mut text = None;
        let seen = self.seen.entry(path.clone()).or_default();
        // One opened for both and never written was still read.
        seen.read |= there && how != Use::Write;
        if how != Use::Read && seen.written.is_none() {
            if let Some(s) = stamp.as_ref().filter(|s| s.size <= TEXT && self.held + s.size <= TEXTS) {
                text = content(&path, s);
                self.held += text.as_ref().map_or(0, |t| t.len() as u64);
            }
            seen.written = Some(Before { stamp, text });
        }
    }

    /// Compare the files with what they were. Once the command has ended.
    fn touched(self) -> Touched {
        let mut t = Touched { missed: self.missed, refused: self.refused.into_iter().collect(), ..Touched::default() };
        let folder = |p: PathBuf, s: &Option<Stamp>| if s.as_ref().is_some_and(|s| s.dir) { p.join("") } else { p };
        for (path, seen) in self.seen {
            let Some(before) = seen.written else {
                t.read.push(path);
                continue;
            };
            let after = Stamp::of(&path);
            match (&before.stamp, &after) {
                (None, None) => {}
                (None, Some(_)) => t.created.push(folder(path, &after)),
                (Some(_), None) => t.deleted.push(folder(path, &before.stamp)),
                (Some(b), Some(a)) => {
                    let new = after.as_ref().filter(|s| before.text.is_some() && s.size <= TEXT).and_then(|s| content(&path, s));
                    if b == a || b.dir && a.dir || new.is_some() && new == before.text {
                        if seen.read {
                            t.read.push(path);
                        }
                    } else {
                        t.changed.push((path, before.text.zip(new).and_then(|(old, new)| lines(&old, &new))));
                    }
                }
            }
        }
        for made in [&mut t.created, &mut t.deleted] {
            // Sorted, so what a folder holds comes right after it.
            let mut next: Option<PathBuf> = None;
            for i in (0..made.len()).rev() {
                let holds = next.as_ref().is_some_and(|n| n.starts_with(&made[i]));
                next = Some(if holds { made.remove(i) } else { made[i].clone() });
            }
        }
        t
    }
}

/// `path` without `.` and `..`, which after a link goes up from where that leads.
fn clean(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out = out.canonicalize().unwrap_or(out);
                out.pop();
            }
            c => out.push(c),
        }
    }
    out
}

/// Where `path` leads: a link at its end is followed only if `follow`.
fn real(path: &Path, follow: bool) -> PathBuf {
    if follow && let Ok(p) = path.canonicalize() {
        return p;
    }
    match (path.parent().and_then(|d| d.canonicalize().ok()), path.file_name()) {
        (Some(dir), Some(name)) => dir.join(name),
        _ => path.into(),
    }
}

fn readable(path: &Path) -> bool {
    // SAFETY: `p` is a C string that outlives the call.
    CString::new(path.as_os_str().as_bytes()).is_ok_and(|p| unsafe { libc::access(p.as_ptr(), libc::R_OK) } == 0)
}

fn content(path: &Path, stamp: &Stamp) -> Option<Vec<u8>> {
    if !stamp.regular {
        return None;
    }
    // Not blocking: it could have become a pipe.
    let file = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW).open(path).ok()?;
    let mut text = Vec::new();
    file.take(TEXT + 1).read_to_end(&mut text).ok()?;
    Some(text)
}

/// Lines added and removed, where a moved line is neither. None for what
/// isn't text, or when no line differs.
fn lines(old: &[u8], new: &[u8]) -> Option<(usize, usize)> {
    if old.contains(&0) || new.contains(&0) {
        return None;
    }
    let mut count: HashMap<&[u8], isize> = HashMap::new();
    for (text, by) in [(new, 1), (old, -1)] {
        if !text.is_empty() {
            for line in text.strip_suffix(b"\n").unwrap_or(text).split(|b| *b == b'\n') {
                *count.entry(line).or_default() += by;
            }
        }
    }
    let sum = |sign: isize| count.values().map(|n| (n * sign).max(0) as usize).sum();
    Some((sum(1), sum(-1))).filter(|n| *n != (0, 0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_are_counted_like_a_diff_without_moves() {
        assert_eq!(lines(b"a\nb\nc\n", b"a\nB\nc\n"), Some((1, 1)));
        assert_eq!(lines(b"1\n2\n", b"one\n2\n3\n4"), Some((3, 1)));
        assert_eq!(lines(b"", b"\n\n"), Some((2, 0)));
        assert_eq!(lines(b"a\nb\n", b"b\na\n"), None, "only moved");
        assert_eq!(lines(b"a\n", b"a\0\n"), None, "not text");
    }

    #[test]
    fn a_dotdot_after_a_link_goes_where_the_kernel_goes() {
        let dir = std::env::temp_dir().join(format!("cube-clean-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("a/b")).unwrap();
        std::os::unix::fs::symlink(dir.join("a/b"), dir.join("link")).unwrap();
        let dir = dir.canonicalize().unwrap();
        let got = [clean(&dir.join("link/../f")), clean(&dir.join("./a/../f"))];
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(got, [dir.join("a/f"), dir.join("f")]);
    }
}
