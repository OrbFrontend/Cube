//! Holds a shell command to a `Plan`, with `sandbox-exec` (lab 81). The rules
//! start from nothing, so a folder or a service nobody thought of is closed.
//!
//! - The kernel looks at the path a file really has, whatever link, case or
//!   mount led there. So a rule can't be led astray by a link, but it doesn't
//!   move with its file either: a folder above a closed path can't be renamed.
//! - Nothing can be put in another's place. What has to differ for a command
//!   is in a folder that stands for home (`Plan::home`, `furnish`).
//! - `(deny default)` leaves some operations open, among them reading another
//!   process's environment: those are closed by name.
//! - The loopback is the computer's, with the user's own services on it. A
//!   command reaches one port of it, where Cube answers (`Door`).

use std::collections::BTreeSet;
use std::ffi::{CString, OsStr, OsString};
use std::io::{Error, ErrorKind};
use std::net::{Ipv4Addr, TcpListener};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

pub use cube_frame::sandbox::{Limits, Net, Place, Plan, Point, Privilege, Rest, canonical, resolved};

/// All of them: `sandbox-exec` comes with macOS.
pub fn limits() -> Limits {
    cube_frame::sandbox::all(Ok(()))
}

/// A command that hasn't started.
pub struct Boxed {
    pub command: Command,
    /// Its network, to be answered once it has.
    pub door: Option<Door>,
}

/// The way to the network of a command that has none: a socket Cube answers.
pub struct Door(TcpListener);

impl Door {
    /// The same call as on Linux, where it can fail or find the command gone.
    pub fn open(self) -> Result<Option<TcpListener>, String> {
        Ok(Some(self.0))
    }
}

/// `run`, a program and its arguments, held to `plan`, in `folder`. Without a
/// plan it is held to nothing, only marked as Cube's (`left`).
pub fn command(plan: Option<&Plan>, run: &[OsString], folder: &Path) -> Result<Boxed, String> {
    let failed = |e: Error| format!("Could not set up the sandbox: {e}");
    let mut c = Command::new("/usr/bin/sandbox-exec");
    let Some(plan) = plan else {
        c.arg("-p").arg(format!("(version 1)\n(allow default)\n{}", crate::left::rule())).args(run).current_dir(folder);
        return Ok(Boxed { command: c, door: None });
    };
    furnish(plan).map_err(failed)?;
    let door = match plan.net {
        Net::Door(named) => {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(failed)?;
            Some((named, listener.local_addr().map_err(failed)?.port(), listener))
        }
        Net::Off | Net::On => None,
    };
    let roots = door.as_ref().and_then(|_| roots());
    c.arg("-p").arg(rules(plan, door.as_ref().map(|d| d.1), roots.as_deref())?).args(run).current_dir(folder);
    c.env_clear().envs(plan.env.iter().map(|(k, v)| (k, v)));
    if let Some((named, port, _)) = &door {
        let named = OsString::from(format!("http://127.0.0.1:{named}"));
        c.envs(plan.env.iter().filter(|(_, v)| *v == named).map(|(k, _)| (k, format!("http://127.0.0.1:{port}"))));
    }
    for k in ROOTS.iter().filter(|k| !plan.env.iter().any(|(n, _)| n == *k)) {
        c.envs(roots.as_ref().map(|r| (k, r)));
    }
    Ok(Boxed { command: c, door: door.map(|d| Door(d.2)) })
}

/// An executable on PATH, then in the usual folders: an app started from the
/// Finder has a short PATH, without Homebrew's.
pub fn program(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let fixed = ["/usr/bin", "/bin", "/usr/local/bin", "/opt/homebrew/bin"].map(PathBuf::from);
    std::env::split_paths(&path)
        .filter(|d| d.is_absolute())
        .chain(fixed)
        .map(|d| d.join(name))
        .find(|p| std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0))
}

// ---- the rules --------------------------------------------------------------

/// What reading a place takes, and what changing it does. Programs run from
/// wherever they can be read.
const READ: &str = "file-read* file-test-existence file-map-executable process-exec*";
const WRITE: &str = "file-write*";

/// What every command has: its own processes, what tells of the computer, and
/// terminals it opens itself. Found by running programs and reading what the
/// kernel refused them, after Codex's policy and Chrome's.
///
/// No program starts that can't read `/`, the folder itself.
///
/// `com.apple.bsd.dirhelper` and `com.apple.system.opendirectoryd.membership`
/// are missing on purpose: without them, programs that ask the system for the
/// user's temporary folder get none and take `TMPDIR`. With them, Apple's git
/// complains at every start that it can't write to the real one.
const BASE: &str = r#"
(allow file-read* (literal "/"))
(allow process-fork)
(allow signal (target same-sandbox))
(allow ipc-posix-sem*)
(allow ipc-posix-shm* (ipc-posix-name-regex #"^/?(psm|mp|torch)[-_]"))
(allow ipc-posix-shm-read* (ipc-posix-name "apple.shm.notification_center"))
(allow mach-lookup
  (global-name "com.apple.system.opendirectoryd.libinfo")
  (global-name "com.apple.system.notification_center"))
(allow system-info (info-type "vfs.disk-space"))
(allow sysctl-read
  (sysctl-name-prefix "hw.") (sysctl-name-prefix "machdep.cpu.") (sysctl-name-prefix "vm.") (sysctl-name-prefix "sysctl.")
  (sysctl-name-prefix "kern.os") (sysctl-name-prefix "kern.maxfiles") (sysctl-name-prefix "net.routetable")
  (sysctl-name "kern.argmax" "kern.bootargs" "kern.boottime" "kern.clockrate" "kern.hostname" "kern.iossupportversion" "kern.maxproc"
    "kern.maxprocperuid" "kern.ngroups" "kern.safeboot" "kern.singleuser" "kern.version" "kern.willshutdown" "security.mac.lockdown_mode_state"))
"#;

/// With `desktop`: whatever isn't a matter of files or the network, but for
/// what `BASE` leaves out on purpose.
const DESKTOP: &str = r#"(allow default)
(deny file-read* file-write* file-map-executable process-exec* network*)
(allow network* (local unix-socket) (remote unix-socket))
(deny mach-lookup (global-name "com.apple.bsd.dirhelper") (global-name "com.apple.system.opendirectoryd.membership"))
"#;

/// Files that are no one's. Not the terminals of other programs.
const DEVICES: &str = r#"(deny file-read* file-write* (subpath "/dev"))
(allow file-read-metadata (subpath "/dev"))
(allow file-read* (literal "/dev") (literal "/dev/random") (literal "/dev/urandom") (literal "/dev/autofs_nowait") (literal "/dev/dtracehelper") (subpath "/dev/fd")
  (literal "/dev/stdin") (literal "/dev/stdout") (literal "/dev/stderr"))
(allow file-read* file-write* (literal "/dev/null") (literal "/dev/zero"))
(allow pseudo-tty)
(allow file-read* file-write* file-ioctl (literal "/dev/ptmx"))
(allow file-read* file-write* file-ioctl (require-all (regex #"^/dev/ttys[0-9]+$") (extension "com.apple.sandbox.pty")))
"#;

/// The network as the user has it. Only here is what checks certificates open:
/// it fetches the address that a certificate names, for whoever asks, and so
/// would carry data out for a command without a network.
const NETWORK: &str = r#"
(allow network-outbound (remote ip))
(allow network-bind network-inbound (local ip))
(allow network-outbound (literal "/private/var/run/mDNSResponder"))
(allow system-socket)
(allow mach-lookup
  (global-name "com.apple.trustd") (global-name "com.apple.trustd.agent") (global-name "com.apple.TrustEvaluationAgent") (global-name "com.apple.networkd")
  (global-name "com.apple.SystemConfiguration.configd") (global-name "com.apple.SystemConfiguration.DNSConfiguration"))
"#;

/// What nothing opens again. No program runs as another user than you: so no
/// `sudo`, and no `ps` or `crontab` either.
const LAST: &str = r#"
(deny nvram* file-mount file-unmount)
(deny process-exec* (file-mode #o4000))
(deny process-exec* (file-mode #o2000))
"#;

/// Of other processes nothing, whatever is open: `(deny default)` leaves their
/// environment to be read, and Cube's own can have a model's key in it.
/// Either of the two rules alone lets it through.
const PROCESSES: &str = "(deny process-info*)\n(allow process-info* (target same-sandbox))\n(deny sysctl-read (sysctl-name-prefix \"kern.procargs\"))\n";

fn plain(p: &Path) -> Result<&str, String> {
    p.to_str().filter(|s| !s.contains('\0')).ok_or_else(|| format!("Could not set up the sandbox: {} isn't text", p.display()))
}

/// `p` as a string of the rules' language.
fn text(p: &Path) -> Result<String, String> {
    Ok(format!("\"{}\"", plain(p)?.replace('\\', "\\\\").replace('"', "\\\"")))
}

/// What is directly in the folder `p`, as a pattern.
fn names_in(p: &Path) -> Result<String, String> {
    let mut s = String::new();
    for c in plain(p)?.trim_end_matches('/').chars() {
        match c {
            // It would end the pattern, whatever is before it.
            '"' => s.push('.'),
            // In brackets these mean something else.
            '^' | '\\' => s.extend(['\\', c]),
            c if c.is_ascii_punctuation() && c != '/' => s.extend(['[', c, ']']),
            c => s.push(c),
        }
    }
    Ok(format!("(regex #\"^{s}/[^/]+$\")"))
}

/// Whether a command can read, and change, what is at `p`: the deepest point
/// at it or above decides.
fn state(plan: &Plan, p: &Path) -> (bool, bool) {
    match p.ancestors().find_map(|a| plan.points.get(a)) {
        Some(Point::Real { write, .. }) => (true, *write),
        _ => (false, false),
    }
}

/// The plan as rules. The last one that fits decides, so parents come before
/// what is in them. `port`: where Cube answers for the network.
fn rules(plan: &Plan, port: Option<u16>, roots: Option<&Path>) -> Result<String, String> {
    let mut r = String::from("(version 1)\n");
    r += if plan.desktop { DESKTOP } else { "(deny default)" };
    r += BASE;
    let mut line = |s: String| {
        r += &s;
        r.push('\n');
    };
    // Folders that can't be moved: what is closed in them would move along,
    // away from its rule, or the folder itself out of the reach of one.
    let mut fixed = BTreeSet::new();
    // Folders on the way to what is open. In one rule: each takes time.
    let mut ways = BTreeSet::new();
    for (path, point) in &plan.points {
        let above = path.parent().map_or((false, false), |up| state(plan, up));
        let one = format!("(literal {})", text(path)?);
        let all = format!("(subpath {})", text(path)?);
        let mut keeps = above.1;
        match point {
            Point::Real { at, write } => {
                if at != path {
                    return Err(format!("Could not set up the sandbox: {} can't stand in for {}", at.display(), path.display()));
                }
                let dir = at.is_dir();
                let what = if dir { &all } else { &one };
                line(format!("(allow {READ} {what})"));
                if !above.0 {
                    ways.extend(path.ancestors().skip(1));
                }
                if *write {
                    line(format!("(allow {WRITE} {what})"));
                    keeps = false;
                    if dir && !above.1 && path.parent().is_some() {
                        fixed.insert(path.as_path());
                    }
                } else if above.1 {
                    line(format!("(deny {WRITE} {what})"));
                }
            }
            Point::Over { .. } => return Err("Could not set up the sandbox: macOS has no overlays".into()),
            // One of the names of the folder it is in, below.
            Point::Link(_) | Point::Shut { .. } if path.parent().is_some_and(|up| plan.points.get(up) == Some(&Point::Way)) => {}
            Point::Link(_) => {
                // Each rule takes time at every start: only where it's needed.
                if !above.0 {
                    line(format!("(allow file-read* {one})"));
                }
                if above.1 {
                    line(format!("(deny {WRITE} {one})"));
                }
            }
            Point::Way | Point::Shut { .. } => {
                if above.0 {
                    line(format!("(deny {READ} {WRITE} {all})"));
                }
                line(format!("(allow file-read-metadata {one})"));
                // What is in it by name can be listed.
                let named = |(q, point): (&PathBuf, &Point)| q.parent() == Some(path) && matches!(point, Point::Shut { .. } | Point::Link(_));
                if *point == Point::Way && plan.points.range(path.clone()..).skip(1).take_while(|(q, _)| q.starts_with(path)).any(named) {
                    line(format!("(allow file-read* {one})"));
                    line(format!("(allow file-read-metadata {})", names_in(path)?));
                }
            }
        }
        if keeps {
            fixed.extend(path.ancestors().skip(1).take_while(|a| state(plan, a).1 && a.parent().is_some()));
        }
    }
    let list = |all: BTreeSet<&Path>| Ok::<_, String>(all.into_iter().map(|p| Ok(format!(" (literal {})", text(p)?))).collect::<Result<Vec<_>, String>>()?.concat());
    if !ways.is_empty() {
        line(format!("(allow file-read-metadata{})", list(ways)?));
    }
    if !fixed.is_empty() {
        line(format!("(deny file-write-unlink{})", list(fixed)?));
    }
    // With all of the disk open, another terminal still isn't a file to read.
    line(DEVICES.into());
    for s in &plan.sockets {
        let s = text(s)?;
        line(format!("(allow network-bind network-inbound (local unix-socket (subpath {s})))\n(allow network-outbound (remote unix-socket (subpath {s})))"));
    }
    if let Some(port) = port {
        line(format!("(allow network-outbound (remote ip \"localhost:{port}\"))"));
    }
    if let Some(roots) = roots {
        line(format!("(allow file-read* (literal {}))", text(&roots.canonicalize().unwrap_or_else(|_| roots.into()))?));
    }
    if plan.net == Net::On {
        line(NETWORK.into());
    }
    for s in &plan.no_sockets {
        let s = text(s)?;
        line(format!("(deny network* (local unix-socket (subpath {s})) (remote unix-socket (subpath {s})))"));
    }
    r += PROCESSES;
    r += LAST;
    r += &crate::left::rule();
    Ok(r)
}

// ---- the folder that stands for home ----------------------------------------

/// Make the folders and links of `Plan::home`. Commands can change what is in
/// some of these folders, also while this runs, so each step goes from a folder
/// that is held open and follows no link. What is in the way is moved aside.
fn furnish(plan: &Plan) -> std::io::Result<()> {
    let Some(home) = &plan.home else { return Ok(()) };
    let private = home.parent().ok_or(ErrorKind::InvalidInput)?;
    let root = std::fs::File::open(home)?.into();
    let inside: Vec<_> = plan.points.range(home.clone()..).skip(1).take_while(|(p, _)| p.starts_with(home)).map(|(p, point)| (p.strip_prefix(home).expect("it is under it"), point)).collect();
    // Those of an earlier command that this one doesn't have go first: one
    // that leads to a closed file stops a program that would do without it.
    let links: Vec<&[u8]> = inside.iter().filter(|(_, point)| matches!(point, Point::Link(_))).map(|(rest, _)| rest.as_os_str().as_bytes()).collect();
    let (list, now) = (private.join("links"), links.join(&0));
    let was = std::fs::read(&list).unwrap_or_default();
    if was != now {
        for rest in was.split(|b| *b == 0).filter(|l| !l.is_empty() && !links.contains(l)) {
            unlink(&root, Path::new(OsStr::from_bytes(rest)))?;
        }
    }
    // The last folder a link was in: most are in home itself, or in one other.
    let mut at: Option<(&Path, OwnedFd)> = None;
    for (rest, point) in inside {
        match point {
            Point::Real { .. } => drop(folder(&root, rest, true)?),
            Point::Link(to) => {
                let up = rest.parent().unwrap_or(Path::new(""));
                let dir = match at.take() {
                    Some((p, dir)) if p == up => dir,
                    _ => folder(&root, up, true)?,
                };
                link(&dir, &name(rest.file_name().ok_or(ErrorKind::InvalidInput)?)?, to)?;
                at = Some((up, dir));
            }
            _ => {}
        }
    }
    if was != now {
        std::fs::write(&list, now)?;
    }
    Ok(())
}

fn name(n: &OsStr) -> std::io::Result<CString> {
    CString::new(n.as_bytes()).map_err(|_| ErrorKind::InvalidInput.into())
}

fn done(result: libc::c_int) -> std::io::Result<()> {
    if result < 0 { Err(Error::last_os_error()) } else { Ok(()) }
}

/// Out of the way, under a name of its own.
fn aside(dir: &OwnedFd, n: &CString) -> std::io::Result<()> {
    static COUNT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let count = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let to = name(OsStr::new(&format!(".cube-was-{}-{count}", std::process::id())))?;
    // SAFETY: C strings and a descriptor that outlive the call.
    done(unsafe { libc::renameat(dir.as_raw_fd(), n.as_ptr(), dir.as_raw_fd(), to.as_ptr()) })
}

/// The folder `rest` in `root`, with `make` made as far as it isn't there.
fn folder(root: &OwnedFd, rest: &Path, make: bool) -> std::io::Result<OwnedFd> {
    let mut at = root.try_clone()?;
    for part in rest {
        let n = name(part)?;
        // SAFETY: as in `aside`; the descriptor it returns is ours alone.
        let open = || unsafe { libc::openat(at.as_raw_fd(), n.as_ptr(), libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC) };
        let mut fd = open();
        if fd < 0 && make {
            if Error::last_os_error().kind() != ErrorKind::NotFound {
                aside(&at, &n)?;
            }
            // SAFETY: as in `aside`.
            done(unsafe { libc::mkdirat(at.as_raw_fd(), n.as_ptr(), 0o700) })?;
            fd = open();
        }
        done(fd)?;
        // SAFETY: it was just opened.
        at = unsafe { OwnedFd::from_raw_fd(fd) };
    }
    Ok(at)
}

/// Where the link `n` in `dir` leads. Err: there is nothing, or no link.
fn leads(dir: &OwnedFd, n: &CString) -> std::io::Result<Vec<u8>> {
    let mut buf = vec![0u8; libc::PATH_MAX as usize];
    // SAFETY: as in `aside`, and the buffer is as long as it is told.
    let len = unsafe { libc::readlinkat(dir.as_raw_fd(), n.as_ptr(), buf.as_mut_ptr().cast(), buf.len()) };
    buf.truncate(usize::try_from(len).map_err(|_| Error::last_os_error())?);
    Ok(buf)
}

/// A link to `to`, named `n` in `dir`.
fn link(dir: &OwnedFd, n: &CString, to: &Path) -> std::io::Result<()> {
    match leads(dir, n) {
        Ok(is) if is == to.as_os_str().as_bytes() => return Ok(()),
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        _ => aside(dir, n)?,
    }
    // SAFETY: as in `aside`.
    done(unsafe { libc::symlinkat(name(to.as_os_str())?.as_ptr(), dir.as_raw_fd(), n.as_ptr()) })
}

/// No link at `rest`. Anything else there stays: it is the command's.
fn unlink(root: &OwnedFd, rest: &Path) -> std::io::Result<()> {
    let n = name(rest.file_name().ok_or(ErrorKind::InvalidInput)?)?;
    let Ok(dir) = folder(root, rest.parent().unwrap_or(Path::new("")), false) else { return Ok(()) };
    if leads(&dir, &n).is_err() {
        return Ok(());
    }
    // SAFETY: as in `aside`. It removes the link, not what it leads to.
    done(unsafe { libc::unlinkat(dir.as_raw_fd(), n.as_ptr(), 0) })
}

// ---- where things are -------------------------------------------------------

/// The user's own temporary folder, which macOS clears of what nobody used for
/// some days. Not `TMPDIR`: that can name any folder.
pub fn temp() -> Option<&'static Path> {
    static TEMP: OnceLock<Option<PathBuf>> = OnceLock::new();
    TEMP.get_or_init(|| {
        let mut buf = vec![0u8; libc::PATH_MAX as usize];
        // SAFETY: the buffer is as long as it is told.
        let len = unsafe { libc::confstr(libc::_CS_DARWIN_USER_TEMP_DIR, buf.as_mut_ptr().cast(), buf.len()) };
        buf.truncate(len.checked_sub(1).filter(|l| *l > 0 && *l < buf.len())?);
        PathBuf::from(OsString::from_vec(buf)).canonicalize().ok()
    })
    .as_deref()
}

/// The variables that tell programs of the root certificates.
const ROOTS: [&str; 4] = ["CURL_CA_BUNDLE", "SSL_CERT_FILE", "GIT_SSL_CAINFO", "CARGO_HTTP_CAINFO"];

/// The root certificates macOS trusts, as a file. `/etc/ssl/cert.pem` lacks
/// some, for which curl and git ask a service that is closed (`NETWORK`). Next
/// to the sessions' folders, where no command can change it.
fn roots() -> Option<PathBuf> {
    const FROM: &str = "/System/Library/Keychains/SystemRootCertificates.keychain";
    let at = temp()?.join("cube-roots.pem");
    let changed = |p: &Path| std::fs::metadata(p).ok().filter(|m| m.is_file() && m.len() > 0)?.modified().ok();
    if changed(&at).is_some_and(|t| Some(t) >= changed(Path::new(FROM))) {
        return Some(at);
    }
    let out = Command::new("/usr/bin/security").args(["find-certificate", "-a", "-p", FROM]).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    if !out.status.success() || !out.stdout.starts_with(b"-----BEGIN") {
        return None;
    }
    // Whole or not at all: another Cube may be reading it.
    let new = at.with_extension(format!("{}.new", std::process::id()));
    std::fs::write(&new, out.stdout).and_then(|()| std::fs::rename(&new, &at)).ok()?;
    Some(at)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Any name a folder can have is that folder's name in the rules, and
    /// nothing more.
    #[test]
    fn odd_names_are_only_names() {
        let dir = temp().unwrap().join(format!("cube-names-{}", std::process::id()));
        for odd in ["a b", "q\"uote", "back\\slash", "[a-z]+", "x^y$(z)", "é ü", "a.c", "(allow default)"] {
            let folder = dir.join(odd);
            std::fs::create_dir_all(folder.join("open")).unwrap();
            std::fs::write(folder.join("open/f"), "open").unwrap();
            std::fs::write(folder.join("closed"), "decoy").unwrap();
            let mut plan = Plan::default();
            plan.points.insert("/".into(), Point::Way);
            for p in ["/usr", "/bin", "/System"].map(PathBuf::from) {
                plan.points.insert(p.clone(), Point::Real { at: p, write: false });
            }
            plan.points.insert(folder.clone(), Point::Way);
            plan.points.insert(folder.join("closed"), Point::Shut { dir: false });
            plan.points.insert(folder.join("open"), Point::Real { at: folder.join("open"), write: false });
            let sh = |cmd: &str| {
                let run = ["/bin/bash", "-c", cmd, "sh"].map(OsString::from).into_iter().chain([folder.clone().into()]).collect::<Vec<_>>();
                let out = command(Some(&plan), &run, Path::new("/")).unwrap().command.output().unwrap();
                (out.status.success(), String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr))
            };
            assert_eq!(sh("cat \"$1/open/f\""), (true, "open".into()), "{odd}");
            assert!(sh("ls \"$1\" && [ -f \"$1/closed\" ]").0, "{odd}: there by name: {:?}", sh("ls \"$1\""));
            let (read, out) = sh("cat \"$1/closed\"");
            assert!(!read && !out.contains("decoy"), "{odd}: {out}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Whatever a command left in the way, it ends with the plan's links, and
    /// nothing is made or removed where another link leads.
    #[test]
    fn the_folder_for_home_follows_no_link() {
        let dir = temp().unwrap().join(format!("cube-furnish-{}", std::process::id()));
        let (home, out) = (dir.join("home"), dir.join("outside"));
        std::fs::create_dir_all(home.join(".local")).unwrap();
        std::fs::create_dir_all(&out).unwrap();
        std::os::unix::fs::symlink(&out, home.join(".local/share")).unwrap();
        std::fs::create_dir_all(home.join("Documents/mine")).unwrap();
        let mut plan = Plan { home: Some(home.clone()), ..Plan::default() };
        plan.points.insert(home.clone(), Point::Real { at: home.clone(), write: false });
        for (p, to) in [(".local/share/uv/tools", "/a"), ("Documents", "/b"), (".gitconfig", "/c")] {
            plan.points.insert(home.join(p), Point::Link(to.into()));
        }
        furnish(&plan).unwrap();
        let to = |p: &str| std::fs::read_link(home.join(p)).ok();
        assert_eq!([to(".local/share/uv/tools"), to("Documents"), to(".gitconfig")], ["/a", "/b", "/c"].map(|p| Some(p.into())));
        assert_eq!(std::fs::read_dir(&out).unwrap().count(), 0, "not where the link led");
        plan.points.remove(&home.join(".gitconfig"));
        furnish(&plan).unwrap();
        assert_eq!((to(".gitconfig"), to("Documents")), (None, Some("/b".into())));
        // A folder on the way to a link becomes one itself, and back.
        for (now, gone) in [(".local/share/uv", ".local/share/uv/tools"), (".local/share/uv/tools", ".local/share/uv")] {
            plan.points.remove(&home.join(gone));
            plan.points.insert(home.join(now), Point::Link("/d".into()));
            furnish(&plan).unwrap();
            assert_eq!(to(now), Some("/d".into()), "{now}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }
}
