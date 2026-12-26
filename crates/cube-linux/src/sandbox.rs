//! Holds a shell command to a `Plan`, with bubblewrap (lab 80). The root is
//! built from nothing, so a folder nobody thought of isn't there.
//!
//! - `command` makes the `bwrap` command. What it can't make as asked is an
//!   Err, and bwrap itself starts nothing when one of its steps fails.
//! - The guard is a seccomp filter that bwrap puts on last, once all its own
//!   work is done, so it can't get in its way. The record of touched files
//!   (`files`) has a filter of its own, put on before bwrap starts. Where both
//!   have a say, the stricter answer counts, and the guard doesn't need the
//!   other one.
//! - The network is a socket that Cube itself holds in the command's network
//!   namespace (`Door`). So nothing of Cube's has to run in the sandbox to
//!   bridge the two, or be there to be found, stopped or taken over.

use std::ffi::OsString;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::{Duration, SystemTime};

pub use cube_frame::sandbox::{Limits, Net, Place, Plan, Point, Privilege, Rest, canonical, resolved};

/// All of them, wherever bwrap works. Where it doesn't, nothing runs.
pub fn limits() -> Limits {
    cube_frame::sandbox::all(Ok(()))
}

const MISSING: &str = "Install bubblewrap (the bwrap command) to run shell commands, from your distribution's packages (Debian/Ubuntu: sudo apt install bubblewrap)";

/// An executable on PATH, then in the usual system dirs (a desktop launcher
/// can start Cube with a short PATH).
pub fn program(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let fixed = ["/usr/bin", "/bin", "/usr/local/bin", "/run/current-system/sw/bin"].map(PathBuf::from);
    std::env::split_paths(&path)
        .filter(|d| d.is_absolute())
        .chain(fixed)
        .map(|d| d.join(name))
        .find(|p| std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.mode() & 0o111 != 0))
}

/// The bwrap to use, and its version.
fn bwrap() -> Result<(&'static Path, (u32, u32)), String> {
    static FOUND: OnceLock<(PathBuf, (u32, u32))> = OnceLock::new();
    if let Some((path, version)) = FOUND.get() {
        return Ok((path, *version));
    }
    // Not kept while it is missing: you may install it now.
    let path = program("bwrap").ok_or(MISSING)?;
    let said = Command::new(&path).arg("--version").output().map_err(|e| format!("Could not start {}: {e}", path.display()))?;
    let version = version(&String::from_utf8_lossy(&said.stdout)).ok_or_else(|| format!("Could not tell the version of {}", path.display()))?;
    let (path, version) = FOUND.get_or_init(|| (path, version));
    Ok((path, *version))
}

/// "bubblewrap 0.11.1"
fn version(said: &str) -> Option<(u32, u32)> {
    let mut numbers = said.split_whitespace().nth(1)?.split('.').map(|n| n.parse().ok());
    Some((numbers.next()??, numbers.next()??))
}

/// Whether changes to a folder can go elsewhere (`Point::Over`).
pub fn layers() -> bool {
    bwrap().is_ok_and(|(_, v)| v >= (0, 11))
}

/// A command that hasn't started.
pub struct Boxed {
    pub command: Command,
    /// To give it the network once it has.
    pub door: Option<Door>,
}

/// `run`, a program and its arguments, held to `plan`, in `folder`. Without a
/// plan it is held to nothing: only its processes are kept together.
pub fn command(plan: Option<&Plan>, run: &[OsString], folder: &Path) -> Result<Boxed, String> {
    let (path, version) = bwrap()?;
    let mut c = Command::new(path);
    let Some(plan) = plan else {
        c.args(["--bind", "/", "/", "--dev", "/dev", "--proc", "/proc"]);
        c.args(TOGETHER).arg("--chdir").arg(folder).arg("--").args(run).current_dir(folder);
        return Ok(Boxed { command: c, door: None });
    };
    // --perms, for what is there by name only.
    if version < (0, 5) {
        return Err(format!("Cube needs bubblewrap 0.5 or newer to limit commands, and this is {}.{}. Update it, or set everything in Settings › Shell access to Allow to run commands without limits", version.0, version.1));
    }
    let mut keep: Vec<OwnedFd> = vec![];
    let failed = |e: std::io::Error| format!("Could not set up the sandbox: {e}");

    // Its own user namespace: said, so that no setuid bwrap does without.
    c.args(["--unshare-user", "--unshare-ipc", "--unshare-uts"]).args(TOGETHER);
    if plan.net != Net::On {
        c.arg("--unshare-net");
    }
    let empty: OwnedFd = std::fs::File::open("/dev/null").map_err(failed)?.into();
    root(&mut c, plan, empty.as_raw_fd(), version, &mut keep)?;
    keep.push(empty);
    if plan.desktop {
        for d in ["/dev/dri", "/dev/snd"] {
            c.args(["--dev-bind-try", d, d]);
        }
    }

    // Sockets without a path belong to the network's namespace, X11's among them.
    let scoped = plan.net == Net::On && !plan.desktop;
    let landlock = scoped && landlock_scopes();
    let filter = guard(scoped && !landlock).ok_or("Cube can't limit commands on this processor")?;
    let filter = held(&filter).map_err(failed)?;
    c.arg("--seccomp").arg(filter.as_raw_fd().to_string());
    keep.push(filter);

    let door = if let Net::Door(port) = plan.net {
        let (told, tells) = std::io::pipe().map_err(failed)?;
        let (waits, go) = std::io::pipe().map_err(failed)?;
        c.arg("--info-fd").arg(tells.as_raw_fd().to_string());
        c.arg("--block-fd").arg(waits.as_raw_fd().to_string());
        keep.extend([tells.into(), waits.into()]);
        Some(Door { port, told, go })
    } else {
        None
    };
    c.arg("--chdir").arg(folder).arg("--").args(run);
    // Cube's own folder may be hidden: bwrap would start there otherwise.
    c.current_dir("/").env_clear().envs(plan.env.iter().map(|(k, v)| (k, v)));
    let fds: Vec<RawFd> = keep.iter().map(AsRawFd::as_raw_fd).collect();
    // SAFETY: only system calls run between fork and exec. `keep` moves into
    // the closure, so the descriptors live as long as the command.
    unsafe {
        c.pre_exec(move || {
            let _ = &keep;
            for fd in &fds {
                if libc::fcntl(*fd, libc::F_SETFD, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            if landlock { scope_sockets() } else { Ok(()) }
        });
    }
    Ok(Boxed { command: c, door })
}

/// Its own processes, which end with it, and a session of its own (no
/// TIOCSTI into our terminal).
const TOGETHER: [&str; 4] = ["--die-with-parent", "--new-session", "--unshare-pid", "--as-pid-1"];

/// Where what is there by name leads, for a file.
const SHUT: &str = "/.closed";

/// The arguments that make the plan's root. `empty`: a file with nothing in it.
/// `keep`: what has to stay open until it has started.
fn root(c: &mut Command, plan: &Plan, empty: RawFd, version: (u32, u32), keep: &mut Vec<OwnedFd>) -> Result<(), String> {
    // Folders over which nothing is mounted, to close to changes in the end.
    let mut last: Vec<&Path> = vec![];
    let mut made = false;
    match plan.points.get(Path::new("/")) {
        Some(Point::Real { at, write }) => _ = c.arg(if *write { "--bind" } else { "--ro-bind" }).arg(at).arg("/"),
        _ => match frame(plan) {
            Some(at) => {
                made = true;
                c.arg("--ro-bind").arg(at).arg("/");
            }
            None => {
                last.push(Path::new("/"));
                c.args(["--tmpfs", "/"]);
            }
        },
    }
    c.args(["--dev", "/dev", "--proc", "/proc"]);
    let mut shut_file = false;
    // Parents come before what is in them.
    for (path, point) in plan.points.iter().skip_while(|(p, _)| p.as_os_str() == "/") {
        let over = covers(plan, path);
        match point {
            Point::Real { at, write } => {
                let held = plan.held.contains(path).then(|| there(at)).transpose()?;
                if let Some(there) = held.filter(|_| version >= (0, 10)) {
                    c.arg(if *write { "--bind-fd" } else { "--ro-bind-fd" }).arg(there.as_raw_fd().to_string()).arg(path);
                    keep.push(there);
                } else {
                    c.arg(if *write { "--bind" } else { "--ro-bind" }).arg(at).arg(path);
                }
            }
            Point::Over { at, changes, scratch } => {
                if version < (0, 11) {
                    return Err("Could not set up the sandbox: this bubblewrap has no overlays".into());
                }
                c.arg("--overlay-src").arg(at).arg("--overlay").arg(changes).arg(scratch).arg(path);
            }
            // In the frame, or in what is there.
            _ if made && !over => {}
            Point::Link(_) if over => {}
            Point::Way | Point::Shut { dir: true } => {
                c.args(["--perms", if *point == Point::Way { "755" } else { "000" }]).arg(if over { "--tmpfs" } else { "--dir" }).arg(path);
                if over {
                    last.push(path);
                }
            }
            // A device can't be opened here: that is refused as for the rest.
            Point::Shut { dir: false } if over => {
                c.args(["--ro-bind", "/dev/null"]).arg(path);
            }
            Point::Shut { dir: false } => {
                shut_file = true;
                c.args(["--symlink", SHUT]).arg(path);
            }
            Point::Link(to) => {
                c.arg("--symlink").arg(to).arg(path);
            }
        }
    }
    if shut_file {
        c.args(["--perms", "000", "--file", &empty.to_string(), SHUT]);
    }
    // Not before everything has its place in them.
    for path in last {
        c.arg("--remount-ro").arg(path);
    }
    Ok(())
}

/// What is at `at`, a path without links, held open: another command could swap
/// a part of it for a link between a look at it and the mount. bwrap before
/// 0.10 takes only the path, which leaves it that moment.
fn there(at: &Path) -> Result<OwnedFd, String> {
    let failed = |e: std::io::Error| format!("Could not set up the sandbox: {}: {e}", at.display());
    let file = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_PATH | libc::O_NOFOLLOW).open(at).map_err(failed)?;
    if std::fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd())).map_err(failed)? != at {
        return Err(failed(std::io::Error::other("it was replaced meanwhile")));
    }
    Ok(file.into())
}

/// Whether `path` lies in a folder of the machine's, not in one made for the plan.
fn covers(plan: &Plan, path: &Path) -> bool {
    path.ancestors().skip(1).find_map(|a| plan.points.get(a)).is_some_and(|p| matches!(p, Point::Real { .. } | Point::Over { .. }))
}

/// Frames kept. One is needed for each combination of folders.
const FRAMES: usize = 40;

/// The folders, names and links of the plan, made once and mounted as they
/// are. bwrap can make them for each command, but every one is a call that the
/// record of touched files looks at: 80 names in a home folder cost 3 ms
/// (lab 80). None: there is no place for them, and bwrap does it.
fn frame(plan: &Plan) -> Option<PathBuf> {
    let all = plan.frames.as_ref()?;
    let parts: Vec<(&Path, &Point)> = plan.points.iter().map(|(p, point)| (p.as_path(), point)).filter(|(p, _)| !covers(plan, p)).collect();
    let mut told = Vec::new();
    for (path, point) in &parts {
        told.extend(path.as_os_str().as_bytes());
        told.push(0);
        match point {
            Point::Way => told.push(b'w'),
            Point::Shut { dir } => told.extend([b's', u8::from(*dir)]),
            Point::Link(to) => {
                told.push(b'l');
                told.extend(to.as_os_str().as_bytes());
            }
            // Something to put it on.
            Point::Real { at, .. } => told.extend([b'r', u8::from(at.is_dir())]),
            Point::Over { .. } => told.extend([b'r', 1]),
        }
        told.push(0);
    }
    let name = {
        use std::hash::{DefaultHasher, Hasher};
        let mut h = DefaultHasher::new();
        h.write(&told);
        format!("{:016x}", h.finish())
    };
    let (dir, list) = (all.join(&name), all.join(format!("{name}.list")));
    // The list is written last, and says that it is all there.
    if std::fs::read(&list).is_ok_and(|l| l == told) {
        // For `trim`: it is in use.
        let _ = std::fs::File::open(&list).and_then(|f| f.set_modified(SystemTime::now()));
        return Some(dir);
    }
    static COUNT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let new = all.join(format!("{name}.{}-{}", std::process::id(), COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    let done = build(&new, &parts).and_then(|()| {
        // Another command may have been faster.
        if std::fs::rename(&new, &dir).is_err() && !dir.is_dir() {
            return Err(std::io::Error::other("it could not be moved"));
        }
        std::fs::write(new.with_extension("list-new"), &told)?;
        std::fs::rename(new.with_extension("list-new"), &list)
    });
    if new.exists() {
        clear(&new);
    }
    trim(all, &name);
    done.ok().map(|()| dir)
}

fn build(new: &Path, parts: &[(&Path, &Point)]) -> std::io::Result<()> {
    use std::fs::{DirBuilder, File, Permissions, set_permissions};
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    let folder = |p: &Path, mode| {
        DirBuilder::new().mode(0o700).recursive(true).create(p)?;
        set_permissions(p, Permissions::from_mode(mode))
    };
    folder(new, 0o755)?;
    for d in ["proc", "dev"] {
        folder(&new.join(d), 0o755)?;
    }
    for (path, point) in parts {
        let at = new.join(path.strip_prefix("/").unwrap_or(path));
        let file = |mode| File::create(&at).and_then(|f| f.set_permissions(Permissions::from_mode(mode)));
        match point {
            Point::Way | Point::Over { .. } => folder(&at, 0o755)?,
            Point::Real { at: real, .. } if real.is_dir() => folder(&at, 0o755)?,
            Point::Real { .. } => file(0o644)?,
            Point::Shut { dir: true } => folder(&at, 0)?,
            Point::Shut { dir: false } => file(0)?,
            Point::Link(to) => std::os::unix::fs::symlink(to, &at)?,
        }
    }
    Ok(())
}

/// Remove a frame: some of its folders can't be looked into.
fn clear(dir: &Path) {
    use std::os::unix::fs::PermissionsExt;
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if e.file_type().is_ok_and(|t| t.is_dir()) {
            let _ = std::fs::set_permissions(e.path(), std::fs::Permissions::from_mode(0o700));
            clear(&e.path());
        } else {
            let _ = std::fs::remove_file(e.path());
        }
    }
    let _ = std::fs::remove_dir(dir);
}

/// Keep the newest frames, and any that a command can still be using: with its
/// folders removed, what is mounted on them would go too.
fn trim(all: &Path, but: &str) {
    let lists = std::fs::read_dir(all).into_iter().flatten().flatten().filter(|e| e.path().extension().is_some_and(|x| x == "list"));
    let mut lists: Vec<_> = lists.filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path()))).collect();
    lists.sort();
    let old = SystemTime::now() - Duration::from_secs(3600);
    for (_, list) in lists.iter().rev().skip(FRAMES).filter(|(used, l)| *used < old && l.file_stem().is_some_and(|n| n != but)) {
        let _ = std::fs::remove_file(list);
        clear(&list.with_extension(""));
    }
}

/// The sockets that programs on this machine listen on, under one of `dirs`.
/// Being able to read a folder must not be the way to the services in it.
pub fn sockets(dirs: &[&Path]) -> Vec<PathBuf> {
    let known = std::fs::read_to_string("/proc/net/unix").unwrap_or_default();
    let paths = known.lines().filter_map(|l| l.find(" /").map(|i| Path::new(&l[i + 1..])));
    let mut found: Vec<PathBuf> = paths
        .filter(|p| dirs.iter().any(|d| p.starts_with(d)))
        .filter(|p| std::fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_socket()))
        .filter_map(|p| p.canonicalize().ok())
        .collect();
    found.sort();
    found.dedup();
    found
}

// ---- the guard --------------------------------------------------------------

#[cfg(target_arch = "x86_64")]
const ARCH: Option<u32> = Some(0xC000_003E);
#[cfg(target_arch = "aarch64")]
const ARCH: Option<u32> = Some(0xC000_00B7);
#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
const ARCH: Option<u32> = None;

/// Calls answered "not supported": the kernel's key store, which knows no
/// namespaces, and io_uring, whose work no filter sees. clone3 keeps its flags
/// in memory, where a filter can't read them: programs fall back to clone.
const NOT_THERE: [libc::c_long; 7] = [
    libc::SYS_keyctl, libc::SYS_add_key, libc::SYS_request_key,
    libc::SYS_io_uring_setup, libc::SYS_io_uring_enter, libc::SYS_io_uring_register,
    libc::SYS_clone3,
];

/// The filter every limited command has. `no_unix`: no Unix sockets either.
/// None on a processor whose calls aren't known here.
///
/// It also refuses user namespaces, as bwrap's `--disable-userns` would: that
/// takes bwrap 0.8, and Ubuntu 22.04 has 0.6.
fn guard(no_unix: bool) -> Option<Vec<libc::sock_filter>> {
    let op = |code: u32, k: u32, jt: u8, jf: u8| libc::sock_filter { code: code as u16, jt, jf, k };
    let load = |at: u32| op(libc::BPF_LD | libc::BPF_W | libc::BPF_ABS, at, 0, 0);
    let equal = |k: u32, jt, jf| op(libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K, k, jt, jf);
    let has = |bits: u32, jt, jf| op(libc::BPF_JMP | libc::BPF_JSET | libc::BPF_K, bits, jt, jf);
    let ret = |k: u32| op(libc::BPF_RET | libc::BPF_K, k, 0, 0);
    let fail = |errno: i32| ret(libc::SECCOMP_RET_ERRNO | errno as u32);
    let (number, arch, first) = (0, 4, 16);
    // Another processor's calls have other numbers: 32-bit programs end here.
    let mut f = vec![load(arch), equal(ARCH?, 1, 0), ret(libc::SECCOMP_RET_KILL_PROCESS), load(number)];
    if cfg!(target_arch = "x86_64") {
        // x32: the same calls under other numbers.
        f.extend([has(0x4000_0000, 0, 1), fail(libc::ENOSYS)]);
    }
    for call in NOT_THERE {
        f.extend([equal(call as u32, 0, 1), fail(libc::ENOSYS)]);
    }
    for call in [libc::SYS_unshare, libc::SYS_clone] {
        f.extend([equal(call as u32, 0, 4), load(first), has(libc::CLONE_NEWUSER as u32, 0, 1), fail(libc::EPERM), ret(libc::SECCOMP_RET_ALLOW)]);
    }
    f.extend([equal(libc::SYS_socket as u32, 0, if no_unix { 5 } else { 3 }), load(first)]);
    f.extend([equal(libc::AF_VSOCK as u32, 0, 1), fail(libc::EAFNOSUPPORT)]);
    if no_unix {
        f.extend([equal(libc::AF_UNIX as u32, 0, 1), fail(libc::EAFNOSUPPORT)]);
    }
    f.push(ret(libc::SECCOMP_RET_ALLOW));
    Some(f)
}

/// The filter in memory, for bwrap to read.
fn held(filter: &[libc::sock_filter]) -> std::io::Result<OwnedFd> {
    // SAFETY: the name is a C string, and the descriptor is ours alone.
    let mut file = unsafe {
        let fd = libc::memfd_create(c"cube-guard".as_ptr(), libc::MFD_CLOEXEC);
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        std::fs::File::from_raw_fd(fd)
    };
    let mut bytes = Vec::with_capacity(filter.len() * 8);
    for f in filter {
        bytes.extend(f.code.to_ne_bytes());
        bytes.extend([f.jt, f.jf]);
        bytes.extend(f.k.to_ne_bytes());
    }
    file.write_all(&bytes)?;
    std::io::Seek::rewind(&mut file)?;
    Ok(file.into())
}

/// Landlock's rules for a process: files, network, and what it may reach
/// outside its own.
#[repr(C)]
struct Rules {
    files: u64,
    network: u64,
    scoped: u64,
}
const ABSTRACT_SOCKETS: u64 = 1;

/// Whether this Linux can keep a command from sockets without a path (6.12).
fn landlock_scopes() -> bool {
    static CAN: OnceLock<bool> = OnceLock::new();
    // SAFETY: asks for the version only.
    *CAN.get_or_init(|| unsafe { libc::syscall(libc::SYS_landlock_create_ruleset, std::ptr::null::<Rules>(), 0, 1) } >= 6)
}

/// In the child, before it becomes bwrap: from now on, only sockets without a
/// path that it made itself. It has no say in files, so bwrap can still mount.
fn scope_sockets() -> std::io::Result<()> {
    let rules = Rules { files: 0, network: 0, scoped: ABSTRACT_SOCKETS };
    // SAFETY: `rules` outlives the call that reads it.
    unsafe {
        let fd = libc::syscall(libc::SYS_landlock_create_ruleset, &rules, size_of::<Rules>(), 0);
        if fd < 0 || libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0 || libc::syscall(libc::SYS_landlock_restrict_self, fd, 0) != 0 {
            return Err(std::io::Error::last_os_error());
        }
        libc::close(fd as RawFd);
    }
    Ok(())
}

// ---- the network ------------------------------------------------------------

/// The way to the network of a command that has none: a socket on its own
/// loopback that Cube answers. The command waits until it is open.
pub struct Door {
    port: u16,
    /// bwrap says here which process it started.
    told: std::io::PipeReader,
    /// The command waits for a byte from here, or its end.
    go: std::io::PipeWriter,
}

impl Door {
    /// Once `bwrap` has started and its `Command` is dropped, which has ends of
    /// these pipes too. On Err the command must be stopped if it needs the
    /// network: it goes on without. Ok(None): bwrap gave up, and says why itself.
    pub fn open(mut self) -> Result<Option<TcpListener>, String> {
        let failed = |e: std::io::Error| format!("Could not give the command its network: {e}");
        let mut said = String::new();
        // It ends at once also when bwrap does.
        self.told.read_to_string(&mut said).map_err(failed)?;
        let digits = said.split_once("\"child-pid\":").map(|(_, r)| r.trim_start()).unwrap_or("");
        let pid = &digits[..digits.find(|c: char| !c.is_ascii_digit()).unwrap_or(digits.len())];
        if pid.is_empty() {
            return Ok(None);
        }
        let net = std::fs::File::open(format!("/proc/{pid}/ns/net")).map_err(failed)?;
        // The user namespace that network belongs to: bwrap makes two.
        // SAFETY: a plain ioctl; the descriptor it returns is ours alone.
        let user = unsafe { libc::ioctl(net.as_raw_fd(), NS_GET_USERNS) };
        if user < 0 {
            return Err(failed(std::io::Error::last_os_error()));
        }
        let user = unsafe { OwnedFd::from_raw_fd(user) };
        let listener = listen_in(user.as_raw_fd(), net.as_raw_fd(), self.port).map_err(failed)?;
        self.go.write_all(b"x").map_err(failed)?;
        Ok(Some(listener))
    }
}

const NS_GET_USERNS: libc::Ioctl = 0xb701;

/// What the thread in `listen_in` gets, and leaves.
struct Visit {
    user: RawFd,
    net: RawFd,
    port: u16,
    result: i32,
}

/// A socket on `port` of the loopback in another network namespace. A process
/// can't enter a user namespace while it has other threads, as Cube has. So a
/// child goes, which shares our memory and descriptors but isn't a thread of
/// ours; this thread waits until it is gone.
fn listen_in(user: RawFd, net: RawFd, port: u16) -> std::io::Result<TcpListener> {
    let mut stack = vec![0u128; 4096];
    let mut visit = Visit { user, net, port, result: -libc::ECHILD };
    // SAFETY: with CLONE_VFORK the child is gone before `stack` and `visit`
    // are, and `enter` only makes system calls.
    unsafe {
        let top = stack.as_mut_ptr().add(stack.len()).cast();
        let pid = libc::clone(enter, top, libc::CLONE_VM | libc::CLONE_VFORK | libc::CLONE_FILES | libc::SIGCHLD, (&raw mut visit).cast());
        if pid < 0 {
            return Err(std::io::Error::last_os_error());
        }
        while libc::waitpid(pid, std::ptr::null_mut(), 0) < 0 && *libc::__errno_location() == libc::EINTR {}
        let result = std::ptr::read_volatile(&visit.result);
        if result < 0 { Err(std::io::Error::from_raw_os_error(-result)) } else { Ok(TcpListener::from_raw_fd(result)) }
    }
}

extern "C" fn enter(visit: *mut libc::c_void) -> libc::c_int {
    // SAFETY: `listen_in` keeps it until we are gone.
    unsafe {
        let v = &mut *visit.cast::<Visit>();
        let failed = |fd: RawFd| {
            let e = *libc::__errno_location();
            if fd >= 0 {
                libc::close(fd);
            }
            -e
        };
        if libc::setns(v.user, libc::CLONE_NEWUSER) != 0 || libc::setns(v.net, libc::CLONE_NEWNET) != 0 {
            v.result = failed(-1);
            return 0;
        }
        let fd = libc::socket(libc::AF_INET, libc::SOCK_STREAM | libc::SOCK_CLOEXEC, 0);
        let mut at: libc::sockaddr_in = std::mem::zeroed();
        at.sin_family = libc::AF_INET as _;
        at.sin_port = v.port.to_be();
        at.sin_addr.s_addr = u32::from_ne_bytes([127, 0, 0, 1]);
        // bwrap may not have brought the loopback up yet.
        let on = 1i32;
        let set = libc::setsockopt(fd, libc::IPPROTO_IP, libc::IP_FREEBIND, (&raw const on).cast(), 4) == 0;
        let bound = set && libc::bind(fd, (&raw const at).cast(), size_of::<libc::sockaddr_in>() as _) == 0 && libc::listen(fd, 128) == 0;
        v.result = if fd >= 0 && bound { fd } else { failed(fd) };
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_read() {
        assert_eq!(version("bubblewrap 0.11.1\n"), Some((0, 11)));
        assert_eq!(version("bubblewrap 0.4\n"), Some((0, 4)));
        assert_eq!(version("nothing"), None);
    }

    /// The jumps of both filters end where they should: every one lands
    /// inside, and the last instruction allows.
    #[test]
    fn the_guards_jumps_stay_inside() {
        for no_unix in [false, true] {
            let f = guard(no_unix).unwrap();
            for (i, op) in f.iter().enumerate().filter(|(_, op)| u32::from(op.code) & 7 == libc::BPF_JMP) {
                assert!(i + 1 + usize::from(op.jt.max(op.jf)) < f.len());
            }
            assert_eq!(f.last().unwrap().k, libc::SECCOMP_RET_ALLOW);
        }
    }
}
