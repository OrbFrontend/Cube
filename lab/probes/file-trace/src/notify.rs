//! The seccomp route. The filter goes on bwrap before it starts, so all its
//! descendants have it. Each call it picks waits until `Watch` has read the
//! path and looked at the file, then goes on as if nothing happened.
use std::collections::HashMap;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixDatagram;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread::JoinHandle;

use crate::{Log, clean, real, stamp, system};

const RECV: libc::c_ulong = 0xC050_2100;
const SEND: libc::c_ulong = 0xC018_2101;
const SET_FLAGS: libc::c_ulong = 0x4008_2104;
/// Signals don't interrupt a call that is being looked at (Linux 5.19).
const WAIT_KILLABLE: libc::c_ulong = 1 << 5;
const ARCH_X86_64: u32 = 0xC000_003E;
const URING_SETUP: i64 = 425;

fn filter(noring: bool) -> Vec<libc::sock_filter> {
    const LD: u16 = (libc::BPF_LD | libc::BPF_W | libc::BPF_ABS) as u16;
    const JEQ: u16 = (libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K) as u16;
    const JSET: u16 = (libc::BPF_JMP | libc::BPF_JSET | libc::BPF_K) as u16;
    const JA: u16 = (libc::BPF_JMP | libc::BPF_JA) as u16;
    const RET: u16 = (libc::BPF_RET | libc::BPF_K) as u16;
    let op = |code, k, jt, jf| libc::sock_filter { code, jt, jf, k };
    let simple = [libc::SYS_openat2, libc::SYS_creat, libc::SYS_truncate, libc::SYS_rename, libc::SYS_renameat, libc::SYS_renameat2,
        libc::SYS_unlink, libc::SYS_unlinkat, libc::SYS_rmdir, libc::SYS_mkdir, libc::SYS_mkdirat, libc::SYS_link, libc::SYS_linkat,
        libc::SYS_symlink, libc::SYS_symlinkat, URING_SETUP];
    let n = simple.len() as u8;
    // After the list: allow, ld arg1, ja, ld arg2, test, allow, notify
    let mut f = vec![op(LD, 4, 0, 0), op(JEQ, ARCH_X86_64, 0, n + 3), op(LD, 0, 0, 0),
        op(JEQ, libc::SYS_open as u32, n + 2, 0), op(JEQ, libc::SYS_openat as u32, n + 3, 0)];
    for (i, s) in simple.iter().enumerate() {
        f.push(op(JEQ, *s as u32, n - i as u8 + 5, 0));
    }
    f.push(op(RET, libc::SECCOMP_RET_ALLOW, 0, 0));
    f.push(op(LD, 16 + 8, 0, 0)); // open's flags
    f.push(op(JA, 1, 0, 0));
    f.push(op(LD, 16 + 16, 0, 0)); // openat's flags
    // Listing a folder and O_PATH aren't reading a file.
    f.push(op(JSET, (libc::O_DIRECTORY | libc::O_PATH) as u32, 0, 1));
    f.push(op(RET, libc::SECCOMP_RET_ALLOW, 0, 0));
    f.push(op(RET, libc::SECCOMP_RET_USER_NOTIF, 0, 0));
    if noring {
        // The last of the list, io_uring_setup, goes to a refusal instead.
        f[4 + simple.len()].jt += 1;
        f.push(op(RET, libc::SECCOMP_RET_ERRNO | libc::ENOSYS as u32, 0, 0));
    }
    f
}

/// Put the filter on `c`; its listener comes over the socket.
pub fn install(c: &mut Command, noring: bool) -> UnixDatagram {
    let (ours, its) = UnixDatagram::pair().unwrap();
    let mut prog = filter(noring);
    unsafe {
        // Only system calls between fork and exec.
        c.pre_exec(move || {
            let p = libc::sock_fprog { len: prog.len() as u16, filter: prog.as_mut_ptr() };
            if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0 { return Err(std::io::Error::last_os_error()); }
            let fd = libc::syscall(libc::SYS_seccomp, libc::SECCOMP_SET_MODE_FILTER, libc::SECCOMP_FILTER_FLAG_NEW_LISTENER | WAIT_KILLABLE, &p) as RawFd;
            if fd < 0 { return Err(std::io::Error::last_os_error()); }
            let mut byte = 0u8;
            let mut iov = libc::iovec { iov_base: (&raw mut byte).cast(), iov_len: 1 };
            let mut ctl = [0u64; 4];
            let mut m: libc::msghdr = std::mem::zeroed();
            m.msg_iov = &mut iov;
            m.msg_iovlen = 1;
            m.msg_control = ctl.as_mut_ptr().cast();
            m.msg_controllen = libc::CMSG_SPACE(4) as usize;
            let h = libc::CMSG_FIRSTHDR(&m);
            (*h).cmsg_level = libc::SOL_SOCKET;
            (*h).cmsg_type = libc::SCM_RIGHTS;
            (*h).cmsg_len = libc::CMSG_LEN(4) as usize;
            libc::CMSG_DATA(h).cast::<RawFd>().write_unaligned(fd);
            if libc::sendmsg(its.as_raw_fd(), &m, 0) != 1 { return Err(std::io::Error::last_os_error()); }
            Ok(())
        });
    }
    ours
}

fn listener(s: &UnixDatagram) -> OwnedFd {
    unsafe {
        let mut byte = 0u8;
        let mut iov = libc::iovec { iov_base: (&raw mut byte).cast(), iov_len: 1 };
        let mut ctl = [0u64; 4];
        let mut m: libc::msghdr = std::mem::zeroed();
        m.msg_iov = &mut iov;
        m.msg_iovlen = 1;
        m.msg_control = ctl.as_mut_ptr().cast();
        m.msg_controllen = 32;
        assert_eq!(libc::recvmsg(s.as_raw_fd(), &mut m, libc::MSG_CMSG_CLOEXEC), 1, "no listener");
        OwnedFd::from_raw_fd(libc::CMSG_DATA(libc::CMSG_FIRSTHDR(&m)).cast::<RawFd>().read_unaligned())
    }
}

pub struct Watch(JoinHandle<Log>);

impl Watch {
    pub fn start(s: UnixDatagram) -> Self {
        let fd = listener(&s);
        Self(std::thread::spawn(move || watch(fd)))
    }
    /// The listener hangs up when the last process with the filter is gone.
    pub fn finish(self) -> Log { self.0.join().unwrap() }
}

fn watch(fd: OwnedFd) -> Log {
    let raw = fd.as_raw_fd();
    unsafe { libc::ioctl(raw, SET_FLAGS, 1u64) }; // wake on the same CPU (Linux 6.6)
    let mut log = Log::default();
    let mut ours: HashMap<u32, bool> = HashMap::new();
    loop {
        let mut p = libc::pollfd { fd: raw, events: libc::POLLIN, revents: 0 };
        if unsafe { libc::poll(&mut p, 1, -1) } < 0 { continue; }
        if p.revents & libc::POLLIN == 0 { return log; }
        let mut n: libc::seccomp_notif = unsafe { std::mem::zeroed() };
        if unsafe { libc::ioctl(raw, RECV, &mut n) } != 0 { continue; }
        // bwrap and the namespace's PID 1 aren't the command.
        if !*ours.entry(n.pid).or_insert_with(|| setup(n.pid)) { note(&mut log, &n); }
        let mut r: libc::seccomp_notif_resp = unsafe { std::mem::zeroed() };
        r.id = n.id;
        r.flags = libc::SECCOMP_USER_NOTIF_FLAG_CONTINUE as u32;
        unsafe { libc::ioctl(raw, SEND, &mut r) };
    }
}

fn setup(tid: u32) -> bool {
    let s = std::fs::read_to_string(format!("/proc/{tid}/status")).unwrap_or_default();
    let ns: Vec<&str> = s.lines().find_map(|l| l.strip_prefix("NSpid:")).unwrap_or("").split_whitespace().collect();
    ns.len() < 2 || ns.last() == Some(&"1")
}

/// A path in the caller's memory, read up to its NUL a page at a time.
fn string(tid: u32, addr: u64) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    let mut out = Vec::new();
    let mut at = addr as usize;
    while out.len() < libc::PATH_MAX as usize {
        let mut buf = [0u8; 4096];
        let len = 4096 - at % 4096;
        let l = libc::iovec { iov_base: buf.as_mut_ptr().cast(), iov_len: len };
        let r = libc::iovec { iov_base: at as *mut _, iov_len: len };
        let n = unsafe { libc::process_vm_readv(tid as i32, &l, 1, &r, 1, 0) };
        if n <= 0 { return None; }
        let got = &buf[..n as usize];
        if let Some(end) = got.iter().position(|b| *b == 0) {
            out.extend_from_slice(&got[..end]);
            return Some(std::ffi::OsString::from_vec(out).into());
        }
        out.extend_from_slice(got);
        at += n as usize;
    }
    None
}

fn full(tid: u32, dirfd: i32, path: PathBuf) -> Option<PathBuf> {
    if path.is_absolute() { return Some(path); }
    let base = if dirfd == libc::AT_FDCWD { format!("/proc/{tid}/cwd") } else { format!("/proc/{tid}/fd/{dirfd}") };
    Some(std::fs::read_link(base).ok()?.join(path))
}

fn note(log: &mut Log, n: &libc::seccomp_notif) {
    log.events += 1;
    let a = n.data.args;
    let cwd = libc::AT_FDCWD;
    let nr = n.data.nr as i64;
    if nr == URING_SETUP { log.uring = true; return; }
    let wants = |f: u64| f as i32 & (libc::O_WRONLY | libc::O_RDWR | libc::O_CREAT | libc::O_TRUNC) != 0;
    // (folder, path, written, its own link followed)
    let targets: Vec<(i32, u64, bool, bool)> = match nr {
        libc::SYS_open => vec![(cwd, a[0], wants(a[1]), true)],
        libc::SYS_openat => vec![(a[0] as i32, a[1], wants(a[2]), true)],
        libc::SYS_openat2 => {
            let mut how = 0u64;
            let l = libc::iovec { iov_base: (&raw mut how).cast(), iov_len: 8 };
            let r = libc::iovec { iov_base: a[2] as *mut _, iov_len: 8 };
            unsafe { libc::process_vm_readv(n.pid as i32, &l, 1, &r, 1, 0) };
            if how as i32 & (libc::O_DIRECTORY | libc::O_PATH) != 0 { return; }
            vec![(a[0] as i32, a[1], wants(how), true)]
        }
        libc::SYS_creat | libc::SYS_truncate => vec![(cwd, a[0], true, true)],
        libc::SYS_unlink | libc::SYS_rmdir | libc::SYS_mkdir => vec![(cwd, a[0], true, false)],
        libc::SYS_unlinkat | libc::SYS_mkdirat => vec![(a[0] as i32, a[1], true, false)],
        libc::SYS_rename => vec![(cwd, a[0], true, false), (cwd, a[1], true, false)],
        libc::SYS_renameat | libc::SYS_renameat2 => vec![(a[0] as i32, a[1], true, false), (a[2] as i32, a[3], true, false)],
        libc::SYS_link | libc::SYS_symlink => vec![(cwd, a[1], true, false)],
        libc::SYS_linkat => vec![(a[2] as i32, a[3], true, false)],
        libc::SYS_symlinkat => vec![(a[1] as i32, a[2], true, false)],
        _ => return,
    };
    for (dirfd, addr, write, follow) in targets {
        let Some(p) = string(n.pid, addr).and_then(|p| if p.as_os_str().is_empty() { None } else { full(n.pid, dirfd, p) }) else {
            log.blind += 1;
            if std::env::var_os("FILE_TRACE_WHY").is_some() { eprintln!("unread: call {nr} dirfd {dirfd} path {:?}", string(n.pid, addr)); }
            continue
        };
        look(log, &p, write, follow);
    }
}

fn readable(p: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    std::ffi::CString::new(p.as_os_str().as_bytes()).is_ok_and(|c| unsafe { libc::access(c.as_ptr(), libc::R_OK) } == 0)
}

fn look(log: &mut Log, p: &Path, write: bool, follow: bool) {
    let p = clean(p);
    if system(&p) {
        // Counted only; still a write if it is one.
        if !write { if p.exists() { log.seen.entry(p).or_default().read = true; } return; }
    }
    let p = real(&p, follow);
    let now = stamp(&p);
    if !write && (now.as_ref().is_none_or(|s| s.dir) || !readable(&p)) { return; }
    let s = log.seen.entry(p.clone()).or_default();
    if write {
        s.write = true;
        if s.before.is_none() {
            if now.as_ref().is_some_and(|n| !n.dir && n.size <= 1 << 20) && p.is_file() { s.old = std::fs::read(&p).ok(); }
            s.before = Some(now);
        }
    } else if !s.write || !matches!(s.before, Some(None)) {
        s.read = true;
    }
}
