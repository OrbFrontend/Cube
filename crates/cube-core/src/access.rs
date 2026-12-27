//! What shell commands may do: six privileges, each on Block, Ask or Allow
//! (SANDBOX.md, lab 80). This decides; `platform::sandbox` carries it out, and
//! `tools` asks. Cube's own reads for the model go by the same `Plan`.
//!
//! - `Access` has the settings, where Cube works, and what you allowed for the
//!   session. `Access::plan` makes the `Plan` for one command from them and
//!   the command's `Need`s. A command that nothing is closed to has no plan.
//! - The plan starts from nothing: what isn't named isn't there. Paths in it
//!   are without links, and what a command writes (a link, the note where it
//!   ended) is never taken for a place without looking where it leads.
//! - What you would look for and a command can't see is there by name, and
//!   says "Permission denied": told "No such file", the model would tell you
//!   that you have no documents. (On a Mac it is "Operation not permitted".)

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::net::IpAddr;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicBool, Ordering};

use platform::sandbox::{Net, Place, Plan, Point};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

pub use platform::sandbox::Privilege;

use crate::agent::ApprovalPolicy;

/// Where nothing can be put in another's place, a command finds a file at its
/// own path or not at all (`Draft::without_mounts`, lab 81).
const MAC: bool = cfg!(target_os = "macos");

/// The names in `config.json` and `cube agent --allow`.
pub fn name(p: Privilege) -> &'static str {
    match p {
        Privilege::Write => "write",
        Privilege::Git => "git",
        Privilege::Read => "read",
        Privilege::Network => "network",
        Privilege::Desktop => "desktop",
        Privilege::Env => "env",
    }
}

/// The names in Settings.
pub fn label(p: Privilege) -> &'static str {
    match p {
        Privilege::Write => "Change files",
        Privilege::Git => "Change Git data",
        Privilege::Read => "Read personal files",
        Privilege::Network => "Network",
        Privilege::Desktop => "Desktop and services",
        Privilege::Env => "Environment variables",
    }
}

/// What a setting is about, and what holds whatever it says.
pub fn help(p: Privilege) -> &'static str {
    match p {
        Privilege::Write if MAC => "Changing files outside the work folder. A command can always change the work folder and its session's own folders, one for temporary files among them.",
        Privilege::Write => "Changing files outside the work folder. A command can always change the work folder, /tmp and its session's own folder.",
        Privilege::Git => "Changing the work folder's Git data: commit, checkout, fetch. Status, log and diff always work.",
        Privilege::Read => "Reading the rest of your home folder and other disks. A command can always read the work folder, system folders and installed programs.",
        Privilege::Network if MAC => "Connections to other computers, and to services on this one.",
        Privilege::Network => "Connections to other computers. A command always has its own loopback.",
        Privilege::Desktop if MAC => "Your apps and what runs in the background: AppleScript, opening apps, the clipboard, Keychain, Spotlight, the SSH agent, Docker.",
        Privilege::Desktop => "Your apps and what runs in the background: D-Bus, the display, audio, SSH and GPG agents, Docker, systemd.",
        Privilege::Env => "Variables besides PATH, HOME, LANG and the like. Tokens are often kept in them. Those with Cube's own model keys stay closed.",
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    /// Refused, and not offered to the model.
    Block,
    /// Refused unless the command asks for it and you agree.
    #[default]
    Ask,
    /// Open for every command.
    Allow,
}

impl Level {
    pub const ALL: [Self; 3] = [Self::Block, Self::Ask, Self::Allow];

    pub fn label(self) -> &'static str {
        match self {
            Self::Block => "Block",
            Self::Ask => "Ask",
            Self::Allow => "Allow",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Block => "block",
            Self::Ask => "ask",
            Self::Allow => "allow",
        }
    }
}

/// `shell_access` in the settings: a level for each privilege.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Levels {
    by: [Level; 6],
    /// What couldn't be read, and so counts as Block. For the log.
    pub notes: Vec<String>,
}

impl Levels {
    pub fn get(&self, p: Privilege) -> Level {
        self.by[p as usize]
    }

    pub fn set(&mut self, p: Privilege, level: Level) {
        self.by[p as usize] = level;
    }

    pub fn all(&self, level: Level) -> bool {
        self.by.iter().all(|l| *l == level)
    }

    fn any(&self, level: Level) -> bool {
        self.by.contains(&level)
    }

    /// What this choice undoes of the others, whoever made them.
    pub fn undoes(&self, p: Privilege) -> Option<&'static str> {
        if self.get(p) != Level::Allow || self.all(Level::Allow) {
            return None;
        }
        match p {
            Privilege::Desktop if MAC => Some("Allow undoes every other setting here, at once: a command can have another app or Docker run anything."),
            Privilege::Desktop => Some("Allow undoes every other setting here, at once: a command can have systemd or Docker run anything."),
            Privilege::Write => Some("Allow undoes every other setting here, later: a command can change what runs when you log in or open a terminal."),
            Privilege::Git => Some("Allow undoes every other setting here, the next time you use Git in this folder: a command can add a hook or a setting that runs a program."),
            Privilege::Read | Privilege::Network if self.get(Privilege::Read) == Level::Allow && self.get(Privilege::Network) == Level::Allow => {
                Some("With Read personal files and Network both on Allow, whatever can be read can be sent.")
            }
            _ => None,
        }
    }
}

impl Serialize for Levels {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_map(Privilege::ALL.map(|p| (name(p), self.get(p).name())))
    }
}

/// Never fails: that would lose the settings around it.
impl<'de> Deserialize<'de> for Levels {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = Value::deserialize(d)?;
        let mut l = Self::default();
        let Some(all) = v.as_object() else {
            l.by = [Level::Block; 6];
            l.notes.push(format!("shell_access is {v}, not a list of levels: everything in it counts as Block"));
            return Ok(l);
        };
        for (key, v) in all {
            let Some(p) = Privilege::ALL.into_iter().find(|p| name(*p) == key) else {
                l.notes.push(format!("shell_access has no {key:?}"));
                continue;
            };
            let level = Level::ALL.into_iter().find(|l| v.as_str() == Some(l.name()));
            if level.is_none() {
                l.notes.push(format!("shell_access.{key} is {v}, not block, ask or allow: it counts as Block"));
            }
            l.set(p, level.unwrap_or(Level::Block));
        }
        Ok(l)
    }
}

/// `shell_also` in the settings: what is open besides, whatever the level.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Also {
    pub write: Vec<String>,
    pub read: Vec<String>,
    pub hosts: Vec<String>,
    pub env: Vec<String>,
    #[serde(skip)]
    pub notes: Vec<String>,
}

impl<'de> Deserialize<'de> for Also {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = Value::deserialize(d)?;
        let mut a = Self::default();
        let mut list = |key: &str| -> Vec<String> {
            match &v[key] {
                Value::Null => vec![],
                Value::Array(all) if all.iter().all(Value::is_string) => all.iter().filter_map(|s| Some(s.as_str()?.trim().to_string())).filter(|s| !s.is_empty()).collect(),
                other => {
                    a.notes.push(format!("shell_also.{key} is {other}, not a list of texts: it opens nothing"));
                    vec![]
                }
            }
        };
        (a.write, a.read, a.hosts, a.env) = (list("write"), list("read"), list("hosts"), list("env"));
        Ok(a)
    }
}

/// One thing a command asks for besides what is open.
#[derive(Clone, Debug, PartialEq)]
pub enum Need {
    /// This file or folder, and whether Cube is to make the folder first.
    Write(PathBuf, bool),
    Read(PathBuf),
    /// The Git data of the repository in this folder.
    Git(PathBuf),
    /// This host; None: the network as it is.
    Network(Option<String>),
    Desktop,
    Env(String),
    /// No sandbox.
    Everything,
}

/// Before a command runs.
#[derive(Debug, PartialEq)]
pub enum Verdict {
    Run,
    /// These need your OK.
    Ask(Vec<Need>),
}

/// A question of the proxy's while a command runs: the text, and whether its
/// answer is still wanted. None: no answer.
pub type AskHost = Arc<dyn Fn(&str, &dyn Fn() -> bool) -> Option<char> + Send + Sync>;

/// Where things are on this computer. Tests bring their own.
#[derive(Clone, Debug)]
pub struct Places {
    /// None when it isn't known, or is `/`.
    pub home: Option<PathBuf>,
    /// Never open, but for the session's own folders in them: Cube's settings,
    /// and where its socket is.
    pub closed: Vec<PathBuf>,
    /// For `Plan::frames`: in a closed one, and gone at logout.
    pub frames: Option<PathBuf>,
    /// Cube itself, which no command may change.
    pub cube: Option<PathBuf>,
    /// Cube's environment.
    pub vars: Vec<(OsString, OsString)>,
}

impl Places {
    fn here() -> Self {
        // Windows would write them another way.
        let real = |p: PathBuf| if cfg!(windows) { p } else { p.canonicalize().unwrap_or(p) };
        let mut closed = vec![real(cube_dirs::config())];
        closed.extend(cube_dirs::socket().parent().map(|d| real(d.into())).filter(|d| !closed[0].starts_with(d)));
        // Tests keep out of the folder of a Cube that runs.
        let frames = closed.get(1).filter(|_| !cfg!(test)).map(|d| d.join("frames"));
        Self {
            frames,
            home: std::env::home_dir().map(real).filter(|h| h.parent().is_some()),
            closed,
            cube: std::env::current_exe().ok().and_then(|p| p.canonicalize().ok()),
            vars: std::env::vars_os().collect(),
        }
    }

    fn var(&self, name: &str) -> Option<&OsStr> {
        self.vars.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_os_str()).filter(|v| !v.is_empty())
    }
}

/// The settings, where Cube works, and what you allowed.
#[derive(Clone)]
pub struct Access {
    pub levels: Levels,
    pub also: Also,
    pub policy: ApprovalPolicy,
    /// "Don't ask again this session", for Cube and its agents.
    pub granted: Arc<AtomicBool>,
    /// Where Cube works, which decides the work folder. A command's `cd`
    /// doesn't change it.
    pub works_in: Option<PathBuf>,
    /// The session's folder: its agents and Cube can use each other's files.
    pub session: Option<PathBuf>,
    /// The keys Cube has for its models.
    pub keys: Vec<String>,
    pub places: Places,
    pub ask_host: Option<AskHost>,
}

impl Default for Access {
    fn default() -> Self {
        Self {
            levels: Levels::default(),
            also: Also::default(),
            policy: ApprovalPolicy::Every,
            granted: Arc::default(),
            works_in: None,
            session: None,
            keys: vec![],
            places: Places::here(),
            ask_host: None,
        }
    }
}

/// The repository around `folder`, and the folder itself, without links: as
/// they were the first time. A command can move a folder inside its work folder
/// away and leave a link there, which must not move the work folder.
fn settled(folder: &Path) -> Vec<PathBuf> {
    static KNOWN: Mutex<BTreeMap<PathBuf, Vec<PathBuf>>> = Mutex::new(BTreeMap::new());
    let mut known = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(found) = known.get(folder) {
        return found.clone();
    }
    let Ok(real) = folder.canonicalize() else { return vec![] };
    let repository = real.ancestors().find(|d| std::fs::symlink_metadata(d.join(".git")).is_ok()).map(Path::to_path_buf);
    let found: Vec<PathBuf> = repository.into_iter().chain([real]).collect();
    known.insert(folder.into(), found.clone());
    found
}

/// Whether `p` still leads to itself: no part of it was swapped for a link.
fn stays(p: &Path) -> bool {
    p.canonicalize().is_ok_and(|r| r == p)
}

/// Whether commands are held to a plan here, or why not. All or nothing for
/// now: each OS has every privilege or none.
pub fn limited() -> Result<(), &'static str> {
    platform::sandbox::limits().into_iter().find_map(|(_, limit)| limit.err()).map_or(Ok(()), Err)
}

/// System folders, which hold nothing of yours: open for reading.
#[cfg(target_os = "macos")]
const SYSTEM: [&str; 12] = [
    "/System", "/Library", "/Applications", "/usr", "/bin", "/sbin", "/opt", "/nix", "/private/etc", "/private/var/select", "/private/var/db/timezone",
    // A link: where Apple's compilers and git are.
    "/private/var/db/xcode_select_link",
];

/// In those, what is yours after all: the disk by its other name, and what
/// services installed with Homebrew keep, databases among them.
const NOT_SYSTEM: [&str; 4] = ["/System/Volumes/Data", "/opt/homebrew/var", "/usr/local/var", "/opt/local/var"];

/// System folders, which hold nothing of yours: open for reading.
/// Of /sys what tells of the computer, not of the kernel: that is a dozen
/// mounts of its own, and each takes time.
#[cfg(not(target_os = "macos"))]
const SYSTEM: [&str; 19] = [
    "/usr", "/etc", "/opt", "/nix", "/gnu", "/sys/devices", "/sys/class", "/sys/bus", "/sys/dev", "/sys/block", "/sys/fs/cgroup", "/run/current-system", "/var/lib/dpkg", "/var/lib/apt", "/var/lib/rpm", "/var/lib/pacman",
    "/var/lib/flatpak", "/var/lib/alternatives", "/var/lib/ca-certificates",
];

/// Not work folders: they are too much, or no command could change them.
#[cfg(target_os = "macos")]
const TOO_MUCH: [&str; 9] = ["/", "/Users", "/Volumes", "/opt", "/private", "/private/tmp", "/private/var", "/private/var/folders", "/private/var/tmp"];
#[cfg(not(target_os = "macos"))]
const TOO_MUCH: [&str; 12] = ["/", "/home", "/media", "/mnt", "/srv", "/run", "/run/media", "/run/user", "/tmp", "/var", "/var/tmp", "/opt"];

/// Where disks are put. What is in them by name can be listed.
#[cfg(target_os = "macos")]
const DISKS: [&str; 1] = ["/Volumes"];
#[cfg(not(target_os = "macos"))]
const DISKS: [&str; 4] = ["/media", "/mnt", "/srv", "/run/media"];

/// Programs people install in their home folder, and what those run: the
/// variable that moves a kit, where it is without that, and the parts of it
/// that programs need. Many keep a login, a certificate or a log of their own
/// next to their programs. Those known to hold nothing but programs are open
/// as a whole (`.`): each part is a mount, and takes time (lab 80).
const KITS: [(&str, &[&str], &[&str]); 30] = [
    ("CARGO_HOME", &[".cargo"], &["bin", "env", "registry", "git"]),
    ("RUSTUP_HOME", &[".rustup"], &["."]),
    ("NVM_DIR", &[".nvm"], &["."]),
    ("FNM_DIR", &[".fnm", ".local/share/fnm"], &["aliases", "node-versions"]),
    ("VOLTA_HOME", &[".volta"], &["bin", "tools", "layout.v4"]),
    ("PNPM_HOME", &[".local/share/pnpm"], &["."]),
    ("BUN_INSTALL", &[".bun"], &["bin", "install/global"]),
    ("ASDF_DATA_DIR", &[".asdf"], &["asdf.sh", "bin", "completions", "installs", "lib", "plugins", "shims"]),
    ("PYENV_ROOT", &[".pyenv"], ENV_KIT),
    ("RBENV_ROOT", &[".rbenv"], ENV_KIT),
    ("", &[".nodenv", ".goenv", ".jenv"], ENV_KIT),
    ("SDKMAN_DIR", &[".sdkman"], &["bin", "candidates", "src"]),
    ("DOTNET_ROOT", &[".dotnet"], &["dotnet", "host", "packs", "sdk", "sdk-manifests", "shared", "templates", "tools"]),
    ("JAVA_HOME", &[], &["bin", "conf", "include", "jmods", "jre", "lib", "release"]),
    ("GOROOT", &[], &["VERSION", "api", "bin", "go.env", "lib", "misc", "pkg", "src", "test"]),
    // Not pip.conf, nor conda's `conda-meta/state`, which has variables.
    ("VIRTUAL_ENV", &[], &["bin", "include", "lib", "lib64", "pyvenv.cfg", "share"]),
    ("CONDA_PREFIX", &[], &["bin", "compiler_compat", "include", "lib", "lib64", "libexec", "sbin", "share", "ssl"]),
    ("ANDROID_HOME", &["Android/Sdk"], ANDROID),
    ("ANDROID_SDK_ROOT", &[], ANDROID),
    ("", &[".local"], &["bin", "lib"]),
    ("", &[".local/share/pipx", ".local/pipx"], &["py", "shared", "venvs"]),
    ("", &[".local/share/uv"], &["python", "tools"]),
    ("", &[".local/share/mise"], &["installs", "plugins", "shims"]),
    ("", &[".rvm"], &["bin", "environments", "gems", "lib", "rubies", "scripts", "wrappers"]),
    ("", &[".ghcup"], &["bin", "ghc", "hls", "share"]),
    ("", &[".juliaup", ".julia/juliaup", ".pixi", ".swiftly"], &["bin", "envs", "toolchains", "juliaup.json", "config.json"]),
    ("", &[".gradle"], &["wrapper"]),
    ("", &[".gem"], &["ruby"]),
    ("", &[".deno", "go"], &["bin"]),
    ("", &[".nix-profile"], &["."]),
];
/// Where a Mac has them besides.
const MAC_KITS: &[(&str, &[&str], &[&str])] = &[
    ("", &["Library/pnpm"], &["."]),
    ("", &["Library/Application Support/fnm"], &["aliases", "node-versions"]),
    ("", &["Library/Android/sdk"], ANDROID),
    ("", &["Library/Java/JavaVirtualMachines"], &["."]),
    ("", &["Library/Python"], &["."]),
    ("", &["Applications"], &["."]),
];
const ENV_KIT: &[&str] = &["bin", "completions", "libexec", "plugins", "shims", "version", "versions"];
const ANDROID: &[&str] = &["build-tools", "cmake", "cmdline-tools", "emulator", "licenses", "ndk", "ndk-bundle", "platform-tools", "platforms", "sources", "tools"];

/// What package managers downloaded, and nothing beside it: `credentials.json`
/// is in ~/.pub-cache, and npm's logs in ~/.npm. Read-only, or code planted
/// there would run in your other projects.
const CACHES: [&str; 10] = [
    ".cargo/registry", ".cargo/git", "go/pkg", ".npm/_cacache", ".m2/repository", ".gradle/caches/modules-2", ".nuget/packages", ".pub-cache/hosted",
    ".pub-cache/git", ".bun/install/cache",
];

/// Where programs keep files of their own: private to the session.
#[cfg(target_os = "macos")]
const PRIVATE: [&str; 7] = [".cache", ".config", ".local", ".npm", "Library/Application Support", "Library/Caches", "Library/Preferences"];
#[cfg(not(target_os = "macos"))]
const PRIVATE: [&str; 4] = [".cache", ".config", ".local", ".npm"];

/// Variables every command gets. Tokens have all kinds of names: hence a
/// short list of what isn't one.
const VARS: [&str; 34] = [
    "HOME", "PATH", "LANG", "LANGUAGE", "TERM", "COLORTERM", "TZ", "USER", "LOGNAME", "SHELL", "XDG_DATA_DIRS", "NIX_PATH", "SSL_CERT_FILE",
    "SSL_CERT_DIR", "NIX_SSL_CERT_FILE", "JAVA_HOME", "RUSTUP_HOME", "CARGO_HOME", "GOROOT", "GOPATH", "NVM_DIR", "FNM_DIR", "VOLTA_HOME", "PYENV_ROOT",
    "VIRTUAL_ENV", "CONDA_PREFIX", "RBENV_ROOT", "SDKMAN_DIR", "ANDROID_HOME", "ANDROID_SDK_ROOT", "DOTNET_ROOT", "PNPM_HOME", "BUN_INSTALL", "ASDF_DATA_DIR",
];
/// The same on a Mac besides: where Apple's and Homebrew's tools are.
const MAC_VARS: [&str; 6] = ["DEVELOPER_DIR", "SDKROOT", "HOMEBREW_PREFIX", "HOMEBREW_CELLAR", "HOMEBREW_REPOSITORY", "__CF_USER_TEXT_ENCODING"];
/// How programs find the desktop.
const DESKTOP_VARS: [&str; 17] = [
    "DISPLAY", "WAYLAND_DISPLAY", "XAUTHORITY", "ICEAUTHORITY", "DBUS_SESSION_BUS_ADDRESS", "XDG_RUNTIME_DIR", "XDG_SESSION_TYPE", "XDG_SESSION_ID",
    "XDG_CURRENT_DESKTOP", "XDG_SESSION_DESKTOP", "DESKTOP_SESSION", "KDE_FULL_SESSION", "KDE_SESSION_VERSION", "SSH_AUTH_SOCK", "PULSE_SERVER",
    "DOCKER_HOST", "SWAYSOCK",
];
/// A proxy of yours, for commands with the network as it is.
const PROXY_VARS: [&str; 8] = ["http_proxy", "https_proxy", "all_proxy", "no_proxy", "HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "NO_PROXY"];

/// The port on a command's own loopback where Cube answers for the network.
const PORT: u16 = 41_781;

/// Names listed of one folder.
const NAMES: usize = 2_000;

impl Access {
    /// Whether every command can do `p` without asking.
    pub fn open(&self, p: Privilege) -> bool {
        self.level(p) == Level::Allow
    }

    fn level(&self, p: Privilege) -> Level {
        match self.levels.get(p) {
            Level::Ask if self.is_granted() => Level::Allow,
            l => l,
        }
    }

    pub fn is_granted(&self) -> bool {
        self.granted.load(Ordering::SeqCst)
    }

    pub fn grant(&self) {
        self.granted.store(true, Ordering::SeqCst);
    }

    /// Whether commands run as you do, with nothing closed.
    pub fn unlimited(&self) -> bool {
        limited().is_err() || Privilege::ALL.into_iter().all(|p| self.open(p))
    }

    /// Whether a command inside its limits still asks.
    pub fn asks_always(&self) -> bool {
        let asks = match self.policy {
            ApprovalPolicy::Every => true,
            ApprovalPolicy::Never => false,
            // Nothing holds it to what it said.
            ApprovalPolicy::Effects => limited().is_err(),
        };
        asks && !self.is_granted()
    }

    /// The folder commands may change: the repository around where Cube works,
    /// or that folder itself. None when that is your home folder or more.
    pub fn work_folder(&self) -> Option<PathBuf> {
        settled(self.works_in.as_ref()?).into_iter().find(|d| self.fits(d))
    }

    fn fits(&self, d: &Path) -> bool {
        let holds = |inner: &Path| inner.starts_with(d);
        let system = |s: &&str| !TOO_MUCH.contains(s) && d.starts_with(s) || d == Path::new(s);
        !self.places.home.as_deref().is_some_and(holds)
            && !temp().is_some_and(holds)
            && !self.places.closed.iter().any(|c| holds(c) || d.starts_with(c))
            && !TOO_MUCH.iter().any(|t| d == Path::new(t))
            && !SYSTEM.iter().chain(&["/proc", "/dev", "/sys", "/bin", "/sbin", "/lib", "/boot"]).any(system)
    }

    /// Whether an agent can work in `folder` without your OK.
    pub fn has_folder(&self, folder: &Path) -> bool {
        let Ok(folder) = folder.canonicalize() else { return false };
        self.unlimited() || self.open(Privilege::Write) && self.open(Privilege::Read) || self.work_folder().is_some_and(|w| folder.starts_with(w)) || self.session_folders().iter().any(|w| folder.starts_with(w))
    }

    /// The work dirs of Cube and its agents, as they are now.
    fn session_folders(&self) -> Vec<PathBuf> {
        let Some(session) = &self.session else { return vec![] };
        let agents = std::fs::read_dir(session.join("agents")).into_iter().flatten().flatten().map(|a| a.path().join("work"));
        std::iter::once(session.join("work")).chain(agents).filter_map(|d| d.canonicalize().ok()).filter(|d| d.is_dir() && d.starts_with(session)).collect()
    }

    // ---- what a command asks for ----------------------------------------------

    /// The needs of a call, checked and without those that are open already.
    /// `now`: what a command can do without any; `folder`: where it starts.
    pub fn needs(&self, args: &Value, folder: &Path, now: &Plan) -> Result<Vec<Need>, String> {
        let texts: Vec<&str> = match &args["needs"] {
            Value::Null => vec![],
            Value::String(s) => vec![s],
            Value::Array(all) => all.iter().map(|v| v.as_str().ok_or_else(|| format!("`needs` takes texts, not {v}"))).collect::<Result<_, _>>()?,
            v => return Err(format!("`needs` takes a list of texts, not {v}")),
        };
        let mut needs = vec![];
        for text in texts {
            for need in self.parse(text.trim(), folder, now)? {
                if let Some(need) = self.left(need, now)?
                    && !needs.contains(&need)
                {
                    needs.push(need);
                }
            }
        }
        // Nothing can be mounted on a link, so with the folder it would be open too.
        for n in &needs {
            if let Need::Write(p, _) = n
                && let Some(r) = Repository::around(p).filter(|r| r.link && r.entry.starts_with(p))
                && !self.open(Privilege::Git)
                && !needs.contains(&Need::Git(r.folder.clone()))
            {
                return Err(format!("{} is a link, so `write {}` takes `git {}` as well", r.entry.display(), p.display(), r.folder.display()));
            }
        }
        if needs.contains(&Need::Everything) {
            needs = vec![Need::Everything];
        } else if needs.contains(&Need::Network(None)) {
            needs.retain(|n| !matches!(n, Need::Network(Some(_))));
        }
        Ok(needs)
    }

    fn parse(&self, text: &str, folder: &Path, now: &Plan) -> Result<Vec<Need>, String> {
        let (kind, rest) = text.split_once(|c: char| c.is_whitespace()).unwrap_or((text, ""));
        let rest = rest.trim().trim_matches(['"', '\'', '`']);
        let alone = |need: Need| if rest.is_empty() { Ok(vec![need]) } else { Err(format!("`{kind}` takes nothing after it: {text:?}")) };
        // Only the command has it: it made it itself, in `/tmp` say.
        if matches!(kind, "write" | "read") && !rest.is_empty() && !self.named(rest, folder).exists() {
            let path = self.path(rest, folder);
            if matches!(now.find(&path, true).1, Place::Open { at, write } if at.exists() && (write || kind == "read")) {
                return Ok(vec![]);
            }
        }
        match kind {
            "git" if rest.is_empty() => match self.repository() {
                Some(r) => Ok(vec![Need::Git(r.folder)]),
                None => Err("there is no Git repository where Cube works. `git PATH` names another one".into()),
            },
            "git" => {
                let p = self.checked(self.named(rest, folder))?;
                Ok(vec![Need::Git(Repository::around(&p).ok_or_else(|| format!("there is no Git repository at {}", p.display()))?.folder)])
            }
            "desktop" => alone(Need::Desktop),
            "everything" => alone(Need::Everything),
            "write" | "read" | "network" | "env" if rest.is_empty() => Err(format!("`{kind}` needs something after it, as in {}", FORMS.iter().find(|f| f.0 == kind).map_or("", |f| f.1))),
            "write" => self.writing(rest, folder).map(|n| vec![n]),
            "read" => Ok(vec![Need::Read(self.reading(rest, folder)?)]),
            "network" => rest.split([' ', ',']).filter(|h| !h.is_empty()).map(|h| Ok(Need::Network(host(h)?))).collect(),
            "env" => rest.split([' ', ',']).filter(|n| !n.is_empty()).map(|n| self.variable(n)).collect(),
            _ => Err(format!("there is no need {text:?}. They are {}", FORMS.map(|f| f.1).join(", "))),
        }
    }

    /// The path as the shell would take it: from `folder`, `~` as home.
    pub(crate) fn path(&self, path: &str, folder: &Path) -> PathBuf {
        let path = Path::new(path);
        match (path.strip_prefix("~").or(path.strip_prefix("$HOME")), &self.places.home) {
            (Ok(rest), Some(home)) => home.join(rest),
            _ => folder.join(path),
        }
    }

    /// The path as named, without `~`, links or dots. It is one of yours, not
    /// the private one a command may see there.
    fn named(&self, path: &str, folder: &Path) -> PathBuf {
        resolved(&self.path(path, folder))
    }

    fn checked(&self, path: PathBuf) -> Result<PathBuf, String> {
        if self.places.closed.iter().any(|c| path.starts_with(c)) {
            return Err(format!("{} is Cube's own and always closed", path.display()));
        }
        if ["/proc", "/dev"].iter().any(|d| path.starts_with(d)) {
            return Err(format!("{} can't be opened by path; `desktop` or `everything` may be what it takes", path.display()));
        }
        Ok(path)
    }

    fn reading(&self, path: &str, folder: &Path) -> Result<PathBuf, String> {
        let p = self.checked(self.named(path, folder))?;
        if p.exists() { Ok(p) } else { Err(format!("there is no {}", p.display())) }
    }

    fn writing(&self, path: &str, folder: &Path) -> Result<Need, String> {
        let p = self.checked(self.named(path, folder))?;
        let home = self.places.home.as_deref();
        let private = |p: &Path| home.is_some_and(|h| PRIVATE.iter().any(|d| p == h.join(d)));
        // On a Mac, `/tmp` is the computer's: a folder in it can be opened.
        let shared = |p: &Path| MAC && TOO_MUCH.iter().any(|t| t.ends_with("tmp") && p == Path::new(t));
        let too_much = |p: &Path| home.is_some_and(|h| h.starts_with(p)) || shared(p) || TOO_MUCH.iter().filter(|t| !t.ends_with("tmp")).any(|t| p == Path::new(t));
        if p.exists() {
            return if too_much(&p) { Err(format!("`write {}` is too much: name a folder inside it", p.display())) } else { Ok(Need::Write(p, false)) };
        }
        // Its folder, or the closest one there is.
        let up = p.ancestors().skip(1).find(|d| d.is_dir()).unwrap_or(Path::new("/")).to_path_buf();
        if !too_much(&up) && !private(&up) {
            return Ok(Need::Write(up, false));
        }
        let first = up.join(p.strip_prefix(&up).ok().and_then(|r| r.iter().next()).unwrap_or_default());
        if (Some(&*up) == home || private(&up) || shared(&up)) && (first != p || path.ends_with('/')) {
            return Ok(Need::Write(first, true));
        }
        Err(format!("{} would be directly in {}, which stays closed. Name a folder inside it; one that ends in / is made for you", p.display(), up.display()))
    }

    fn variable(&self, name: &str) -> Result<Need, String> {
        if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return Err(format!("{name:?} isn't the name of a variable"));
        }
        if self.secret(OsStr::new(name), self.places.var(name).unwrap_or_default()) {
            return Err(format!("{name} has a key of Cube's own and is always closed"));
        }
        if self.places.var(name).is_none() {
            return Err(format!("{name} isn't set"));
        }
        Ok(Need::Env(name.into()))
    }

    /// Whether the variable holds one of Cube's model keys.
    fn secret(&self, name: &OsStr, value: &OsStr) -> bool {
        name == "CUBE_API_KEY" || value.to_str().is_some_and(|v| self.keys.iter().any(|k| !k.is_empty() && (v == k || k.len() >= 12 && v.contains(k.as_str()))))
    }

    /// `need`, unless it is open already. Err: it is closed to every command.
    fn left(&self, need: Need, now: &Plan) -> Result<Option<Need>, String> {
        let mut need = need;
        if let Need::Write(p, _) = &need
            && let Some(git) = self.git_of(p)
        {
            need = Need::Git(git.folder);
        }
        let place = |p: &Path| match now.find(p, true).1 {
            // One of your own files behind a private folder's path isn't it.
            Place::Open { at, write } if at == p => Some(write),
            _ => None,
        };
        let mut takes = self.takes(&need);
        let open = match &need {
            // The session's own.
            Need::Write(p, _) | Need::Read(p) if ["/tmp", "/var/tmp"].iter().any(|t| p == Path::new(t)) => true,
            Need::Write(p, _) => {
                let there = place(p);
                takes.retain(|p| *p == Privilege::Write || there.is_none());
                there == Some(true)
            }
            Need::Read(p) => place(p).is_some(),
            Need::Git(p) => self.open(Privilege::Git) && Repository::around(p).is_some_and(|r| place(&r.entry) == Some(true)),
            Need::Network(Some(h)) => self.open(Privilege::Network) || crate::proxy::listed(&self.also.hosts, h),
            Need::Network(None) => self.open(Privilege::Network),
            Need::Desktop => self.open(Privilege::Desktop),
            Need::Env(n) => now.env.iter().any(|(k, _)| *k == **n),
            Need::Everything => self.unlimited(),
        };
        if open {
            return Ok(None);
        }
        match takes.iter().find(|p| self.level(**p) == Level::Block) {
            Some(p) => Err(format!("{} is off in the user's settings: {}", label(*p), said(&need))),
            // On Allow, there is still a part of it that isn't open: git's own.
            None => Ok(Some(need)),
        }
    }

    /// The privileges a need is a matter of.
    fn takes(&self, n: &Need) -> Vec<Privilege> {
        match n {
            Need::Write(..) => vec![Privilege::Read, Privilege::Write],
            Need::Read(_) => vec![Privilege::Read],
            Need::Git(p) if self.repository().is_some_and(|r| r.folder == *p) => vec![Privilege::Git],
            // Outside the work folder, too.
            Need::Git(_) => vec![Privilege::Git, Privilege::Read, Privilege::Write],
            Need::Network(_) => vec![Privilege::Network],
            Need::Desktop => vec![Privilege::Desktop],
            Need::Env(_) => vec![Privilege::Env],
            Need::Everything => Privilege::ALL.to_vec(),
        }
    }

    /// What to do about `needs` (`Access::needs`) before the command runs.
    pub fn verdict(&self, needs: Vec<Need>) -> Result<Verdict, String> {
        if needs.is_empty() || self.unlimited() {
            return Ok(Verdict::Run);
        }
        let asks: Vec<Need> = needs.into_iter().filter(|n| self.takes(n).iter().any(|p| !self.open(*p))).collect();
        if asks.is_empty() {
            return Ok(Verdict::Run);
        }
        if self.policy == ApprovalPolicy::Never {
            let what: Vec<String> = asks.iter().map(said).collect();
            return Err(format!("the user turned approvals off, so nothing can be asked: {}. Only they can open it, in Settings › Shell access", what.join(", ")));
        }
        Ok(Verdict::Ask(asks))
    }

    /// What to ask you before an agent works in `folder`. Err: it can't be asked.
    pub(crate) fn lending(&self, folder: &Path) -> Result<String, String> {
        if let Some(p) = [Privilege::Read, Privilege::Write].into_iter().find(|p| self.level(*p) == Level::Block) {
            return Err(format!("{} is off in the user's settings, and {} is outside the work folder", label(p), folder.display()));
        }
        match self.verdict(vec![Need::Write(folder.into(), false)])? {
            Verdict::Ask(needs) => Ok(shown(&needs)),
            Verdict::Run => Err("it is open already".into()),
        }
    }

    /// Whether Cube itself may read `file`, a path without links, for the
    /// model: what a command could read without asking.
    pub(crate) fn may_read(&self, file: &Path, work: &Path) -> bool {
        self.here(file, work).is_none_or(|p| matches!(p, Place::Open { at, .. } if at == file))
    }

    /// Whether a command can start in `folder` without asking.
    pub(crate) fn may_enter(&self, folder: &Path, work: &Path) -> bool {
        self.here(folder, work).is_none_or(|p| p != Place::Shut)
    }

    /// What a command without needs finds at `path`. None: nothing is closed.
    fn here(&self, path: &Path, work: &Path) -> Option<Place> {
        // Where it can't be told, it is closed.
        let plan = self.draft(&[], work).unwrap_or_else(|_| Some(Plan::default()))?;
        Some(plan.find(path, true).1)
    }

    // ---- the plan -------------------------------------------------------------

    /// What a command with `needs` finds at each path. None: everything, as you
    /// do. `work` is its own folder for temporary files.
    pub fn plan(&self, needs: &[Need], work: &Path) -> Result<Option<Plan>, String> {
        let plan = self.draft(needs, work)?;
        if let Some(plan) = &plan {
            make(plan, &private(&work.canonicalize().map_err(failed)?), needs).map_err(failed)?;
        }
        Ok(plan)
    }

    /// The plan, before what it counts on is there.
    fn draft(&self, needs: &[Need], work: &Path) -> Result<Option<Plan>, String> {
        if self.unlimited() || needs.contains(&Need::Everything) {
            return Ok(None);
        }
        // What is mounted is named without links: that is how it is checked.
        let real_work = work.canonicalize().unwrap_or_else(|_| work.into());
        let private = private(&real_work);
        let home = self.places.home.as_deref();
        let write = self.open(Privilege::Write);
        let project = self.work_folder();
        let repository = self.repository();
        let mut opened: Vec<(PathBuf, bool)> = vec![];
        for (list, write) in [(&self.also.read, false), (&self.also.write, true)] {
            for p in list {
                // One that isn't there now may be a disk that isn't in.
                let named = self.path(p, Path::new("/"));
                let p = self.named(p, Path::new("/"));
                // A link in the work folder may be a command's.
                let ours = project.as_ref().is_none_or(|w| !named.starts_with(w) || p.starts_with(w));
                if ours && p.exists() && self.checked(p.clone()).is_ok() {
                    opened.push((p, write));
                }
            }
        }
        for n in needs {
            if let Need::Read(p) | Need::Write(p, false) = n
                && !stays(p)
            {
                return Err(format!("{} isn't what it was when it was asked about", p.display()));
            }
            match n {
                Need::Read(p) => opened.push((p.clone(), write)),
                Need::Write(p, _) => opened.push((p.clone(), true)),
                _ => {}
            }
        }
        let desktop = self.open(Privilege::Desktop) || needs.contains(&Need::Desktop);
        let git = self.open(Privilege::Git);
        let git_in = |r: &Repository| git || needs.contains(&Need::Git(r.folder.clone()));
        let all = self.open(Privilege::Read) || opened.iter().any(|(p, _)| p == Path::new("/"));

        let mut d = Draft { home, plan: Plan { desktop, net: self.net(needs), frames: self.places.frames.clone(), ..Plan::default() } };
        if all {
            d.put("/".into(), Point::Real { at: "/".into(), write });
            if !desktop && !MAC {
                d.put("/run".into(), Point::Shut { dir: true });
                for p in ["/run/media", "/run/current-system"].map(Path::new).into_iter().filter(|p| p.exists()) {
                    d.open(p, real(p, write));
                }
            }
        } else {
            d.put("/".into(), Point::Way);
            d.names(Path::new("/"));
            for s in SYSTEM.map(Path::new) {
                match std::fs::symlink_metadata(s) {
                    // At the top, a link is there by name already.
                    Ok(m) if m.is_symlink() && s.parent() != Some(Path::new("/")) => d.open(s, Point::Link(std::fs::read_link(s).map_err(failed)?)),
                    Ok(m) if m.is_dir() => d.open(s, real_at(s.canonicalize().map_err(failed)?, false)),
                    _ => {}
                }
            }
            if MAC {
                for p in NOT_SYSTEM.iter().chain(&["/private/tmp", "/private/var/tmp"]).map(Path::new).filter(|p| p.is_dir()) {
                    d.way(p.parent().unwrap_or(p));
                    d.put(p.into(), Point::Shut { dir: true });
                }
                // What Homebrew knows of what it installed.
                for p in ["/opt/homebrew/var/homebrew", "/usr/local/var/homebrew"].map(Path::new).into_iter().filter(|p| p.is_dir()) {
                    d.open(p, real(p, false));
                }
            }
            if let Some(home) = home {
                d.way(home);
                for p in PRIVATE {
                    d.open(&home.join(p), real_at(private.join("home").join(p), true));
                }
                // Where it leads, too: dotfiles are often links.
                let mut program = |p: &Path, files_only: bool| {
                    let Some(at) = p.canonicalize().ok().filter(|at| self.shareable(at)) else { return };
                    // In a kit that is open already.
                    if d.plan.at(p) == (Place::Open { at: at.clone(), write }) {
                        return;
                    }
                    let folder = at.is_dir();
                    for p in [Some(p), Some(&*at).filter(|at| *at != p && folder)].into_iter().flatten() {
                        d.open(p, real_at(at.clone(), write));
                        if files_only {
                            d.shut_folders(p, &at);
                        }
                    }
                };
                // Kits last: they open folders that are closed in one on your PATH.
                let kits = self.kits(home);
                for p in self.path_in(home).iter().filter(|p| !kits.iter().any(|k| p.starts_with(k))) {
                    program(p, true);
                }
                for p in kits.into_iter().chain(CACHES.map(|p| home.join(p))) {
                    program(&p, false);
                }
                if git || needs.iter().any(|n| matches!(n, Need::Git(_))) {
                    for p in [".gitconfig", ".config/git"].map(|p| home.join(p)) {
                        if let Ok(at) = p.canonicalize() {
                            d.open(&p, real_at(at, write));
                        }
                    }
                }
            }
        }
        if !MAC {
            d.open(Path::new("/tmp"), real_at(private.join("tmp"), true));
            d.open(Path::new("/var/tmp"), if all { real_at(private.join("tmp"), true) } else { Point::Link("/tmp".into()) });
        }
        for (p, write) in &opened {
            if p != Path::new("/") {
                d.uncover(p, *write);
            }
        }
        if let Some(p) = &project {
            // A `.git` that is a link can't be kept from being replaced.
            d.uncover(p, repository.as_ref().is_none_or(|r| !r.link || git_in(r)));
        }

        // What is never open, wherever it lies.
        for s in self.places.closed.clone() {
            // One that isn't there yet mustn't be the command's to make.
            if !s.exists() && write_reaches(&d.plan, &s) {
                cube_dirs::make_private(&s).map_err(failed)?;
            }
            if d.reaches(&s, &private) && s.exists() {
                d.plan.points.retain(|p, _| !p.starts_with(&s));
                let dir = s.is_dir();
                d.put(s, Point::Shut { dir });
            }
        }
        if desktop {
            self.open_desktop(&mut d).map_err(failed)?;
        } else {
            self.shut_services(&mut d, &opened, all, &private);
        }
        if d.plan.net == Net::On
            && let Ok(at) = Path::new("/etc/resolv.conf").canonicalize()
        {
            d.open(&at, real(&at, false));
        }

        // Read-only, in what is open for changes.
        let own = repository.as_ref().map(|r| r.folder.clone());
        let mut repositories: Vec<Repository> = repository.into_iter().collect();
        for n in needs {
            if let Need::Git(p) = n {
                repositories.extend(Repository::around(p).filter(|r| r.folder == *p));
            }
        }
        for (p, _) in opened.iter().filter(|(p, write)| *write && p != Path::new("/")) {
            repositories.extend(Repository::around(p));
            repositories.extend(Repository::inside(p));
        }
        // What you agreed to comes last: two worktrees share their data.
        repositories.sort_by_key(|r| (git_in(r), r.folder.clone()));
        repositories.dedup();
        for r in &repositories {
            let open = git_in(r) && (needs.contains(&Need::Git(r.folder.clone())) || own.as_ref() == Some(&r.folder) || write_reaches(&d.plan, &r.entry));
            for p in r.dirs.iter().chain([&r.entry]).filter(|p| !p.is_symlink()) {
                // The data of another repository isn't opened by closing it.
                if open || own.as_ref() == Some(&r.folder) || write_reaches(&d.plan, p) {
                    d.open(p, real(p, open));
                }
            }
        }
        let asked = |p: &Path| needs.iter().any(|n| matches!(n, Need::Write(w, _) if w == p));
        if !write && let Some(folder) = self.works_in.as_ref().and_then(|f| settled(f).pop()) {
            for p in crate::project::files(&folder) {
                if stays(&p) && write_reaches(&d.plan, &p) && !asked(&p) {
                    d.put(p.clone(), real(&p, false));
                }
            }
        }
        if let Some(cube) = self.places.cube.as_ref().filter(|c| write_reaches(&d.plan, c) && stays(c)) {
            d.put(cube.clone(), real(cube, false));
        }
        for w in self.session_folders() {
            d.open(&w, real(&w, true));
        }
        d.open(work, real_at(real_work, true));
        if !all && !MAC && let Some(home) = home {
            self.caches(&mut d, home, &private, needs);
        }
        let cache = private.join(if MAC { "cache" } else { "home/.cache" });
        let own_cache = home.is_some_and(|h| !matches!(d.plan.at(&h.join(".cache")), Place::Open { write: true, .. }));
        if own_cache {
            // The real one is read-only here: programs are told of another.
            d.open(&cache, real(&cache, true));
        }
        d.settle_links();
        if MAC {
            d.without_mounts(&private, &self.places.closed);
            if let Some(home) = d.plan.home.clone() {
                self.caches(&mut d, &home, &private, needs);
            }
            d.plan.sockets = std::iter::once(private.clone()).chain(project.clone()).collect();
            d.plan.no_sockets.clone_from(&self.places.closed);
        }
        let mut plan = d.plan;
        let places: Vec<&PathBuf> = opened.iter().map(|o| &o.0).chain(&project).collect();
        plan.held = plan.points.keys().filter(|p| places.iter().any(|o| p.starts_with(o))).cloned().collect();
        plan.held.extend(repositories.iter().flat_map(|r| r.dirs.iter().chain([&r.entry]).cloned()));
        plan.env = self.environment(needs, &plan, own_cache.then_some(&cache));
        Ok(Some(plan))
    }

    fn net(&self, needs: &[Need]) -> Net {
        let hosts = needs.iter().any(|n| matches!(n, Need::Network(Some(_)))) || !self.also.hosts.is_empty();
        let asks = self.level(Privilege::Network) == Level::Ask && self.policy != ApprovalPolicy::Never && self.ask_host.is_some();
        if self.open(Privilege::Network) || needs.contains(&Need::Network(None)) {
            Net::On
        } else if hosts || asks {
            Net::Door(PORT)
        } else {
            Net::Off
        }
    }

    /// The folders of your PATH inside home.
    fn path_in(&self, home: &Path) -> Vec<PathBuf> {
        let path = self.places.var("PATH").map(|p| std::env::split_paths(p).collect::<Vec<_>>()).unwrap_or_default();
        path.into_iter().filter(|p| p.is_absolute() && p.starts_with(home)).collect()
    }

    /// The parts of the kits inside home.
    fn kits(&self, home: &Path) -> Vec<PathBuf> {
        let mut all = vec![];
        for (var, usual, parts) in KITS.iter().chain(if MAC { MAC_KITS } else { &[] }).copied() {
            // One that has other things in it, too, isn't only a kit.
            let only = |p: &PathBuf| p.is_absolute() && p.starts_with(home) && !PRIVATE.iter().any(|d| home.join(d).starts_with(p));
            let named = self.places.var(var).map(PathBuf::from).filter(only);
            for kit in usual.iter().map(|d| home.join(d)).chain(named).filter(|d| d.is_dir()) {
                all.extend(parts.iter().map(|p| if *p == "." { kit.clone() } else { kit.join(p) }));
            }
        }
        all
    }

    /// Not home itself or Cube's own, whatever PATH says.
    fn shareable(&self, p: &Path) -> bool {
        !self.places.home.as_deref().is_some_and(|h| h.starts_with(p)) && !self.places.closed.iter().any(|c| c.starts_with(p) || p.starts_with(c))
    }

    /// Downloads need somewhere to go once there is a network: over the caches
    /// where bubblewrap has layers, else in their place. There, what you have
    /// downloaded isn't seen, and is fetched again.
    fn caches(&self, d: &mut Draft, home: &Path, private: &Path, needs: &[Need]) {
        let network = d.plan.net == Net::On || !self.also.hosts.is_empty() || needs.iter().any(|n| matches!(n, Need::Network(_)));
        if !network {
            return;
        }
        for c in CACHES {
            let (path, own) = (home.join(c), private.join("caches").join(c.replace('/', "-")));
            let closed = matches!(d.plan.at(&path), Place::Shut | Place::Own);
            if MAC {
                // `home` is the one that stands for yours: a link in it leads here.
                let read_only = |p: &Path| matches!(d.plan.at(p), Place::Open { write: false, .. });
                let replace = match d.plan.points.get(&path) {
                    Some(Point::Link(to)) => read_only(to),
                    None => read_only(&path),
                    _ => false,
                };
                if replace {
                    d.open(&own, real(&own, true));
                    d.put(path, Point::Link(own));
                }
                continue;
            }
            let point = match (d.plan.points.get(&path), layers()) {
                (Some(Point::Real { at, write: false }), true) => Point::Over { at: at.clone(), changes: own.join("changes"), scratch: own.join("scratch") },
                (Some(Point::Real { write: false, .. }), false) => real_at(own.join("changes"), true),
                // None yet: the first one is this session's.
                (None, _) if closed => real_at(own.join("changes"), true),
                _ => continue,
            };
            d.open(&path, point);
        }
    }

    /// The services that a folder open for reading would lead to.
    fn shut_services(&self, d: &mut Draft, opened: &[(PathBuf, bool)], all: bool, private: &Path) {
        let mut dirs: Vec<&Path> = opened.iter().map(|(p, _)| p.as_path()).collect();
        if all {
            dirs.push(Path::new("/"));
        }
        if dirs.is_empty() {
            return;
        }
        for s in sockets(&dirs) {
            if d.reaches(&s, private) {
                d.put(s, Point::Shut { dir: false });
            }
        }
    }

    fn open_desktop(&self, d: &mut Draft) -> std::io::Result<()> {
        // On a Mac most services have a name, not a path.
        let known: &[&str] = if MAC { &["/private/var/run"] } else { &["/run", "/tmp/.X11-unix", "/tmp/.ICE-unix"] };
        let mut paths: Vec<PathBuf> = known.iter().map(PathBuf::from).collect();
        paths.extend(["XDG_RUNTIME_DIR", "SSH_AUTH_SOCK", "XAUTHORITY", "ICEAUTHORITY"].iter().filter_map(|v| self.places.var(v).map(PathBuf::from)));
        paths.extend(self.places.home.iter().flat_map(|h| [".Xauthority", ".docker/run", ".docker/desktop"].map(|p| h.join(p))));
        for p in paths.into_iter().filter_map(|p| p.canonicalize().ok()) {
            // Cube's socket is in one of them.
            let closed = |c: &&PathBuf| c.starts_with(&p) && d.home.is_none_or(|h| !c.starts_with(h));
            let inside: Vec<PathBuf> = self.places.closed.iter().filter(closed).cloned().collect();
            if self.places.closed.iter().any(|c| p.starts_with(c)) || self.places.home.as_deref().is_some_and(|h| h.starts_with(&p)) {
                continue;
            }
            d.open(&p, real(&p, true));
            for c in inside {
                // bwrap would make it on the computer itself, open to nobody.
                if !c.exists() {
                    cube_dirs::make_private(&c)?;
                }
                d.put(c, Point::Shut { dir: true });
            }
        }
        Ok(())
    }

    fn environment(&self, needs: &[Need], plan: &Plan, cache: Option<&PathBuf>) -> Vec<(OsString, OsString)> {
        let all = self.open(Privilege::Env);
        let asked = |n: &OsStr| needs.iter().any(|need| matches!(need, Need::Env(e) if n == OsStr::new(e))) || self.also.env.iter().any(|e| n == OsStr::new(e));
        let mut env: BTreeMap<OsString, OsString> = self.places.vars.iter().filter(|(k, v)| {
            let known = |list: &[&str]| k.to_str().is_some_and(|k| list.contains(&k));
            let usual = known(&VARS) || MAC && known(&MAC_VARS) || k.to_str().is_some_and(|k| k.starts_with("LC_"));
            let open = all || usual || asked(k) || plan.desktop && known(&DESKTOP_VARS) || plan.net == Net::On && known(&PROXY_VARS);
            // The shell's start-up files stay out.
            open && !self.secret(k, v) && !known(&["BASH_ENV", "ENV"])
        }).cloned().collect();
        if let (Some(own), Some(home)) = (&plan.home, &self.places.home) {
            // Where a kit keeps its downloads: next to those of the session.
            for v in env.values_mut() {
                if let Ok(rest) = Path::new(v.as_os_str()).strip_prefix(home)
                    && CACHES.iter().any(|c| Path::new(c).starts_with(rest) && !rest.as_os_str().is_empty())
                {
                    *v = own.join(rest).into();
                }
            }
        }
        let mut set = |k: &str, v: OsString| _ = env.insert(k.into(), v);
        if MAC {
            let tmp = usual(&plan.sockets[0].join("tmp"));
            // zsh keeps here-documents in /tmp, whatever TMPDIR says.
            set("TMPPREFIX", tmp.join("zsh").into());
            set("TMPDIR", tmp.into());
            if let Some(own) = &plan.home {
                set("HOME", own.into());
                if !plan.desktop {
                    // Apple's libraries ask the system where home is, not HOME.
                    set("CFFIXED_USER_HOME", own.into());
                }
            }
            if let Some(cache) = cache {
                set("GOCACHE", cache.join("go-build").into());
            }
        } else {
            set("TMPDIR", "/tmp".into());
        }
        if let Net::Door(port) = plan.net {
            for k in PROXY_VARS.iter().filter(|k| !k.eq_ignore_ascii_case("no_proxy")) {
                set(k, format!("http://127.0.0.1:{port}").into());
            }
            for k in ["no_proxy", "NO_PROXY"] {
                set(k, "localhost,127.0.0.1,::1".into());
            }
            // Its own fetch looks at them only when told to.
            set("NODE_USE_ENV_PROXY", "1".into());
        }
        if let Some(cache) = cache {
            set("XDG_CACHE_HOME", cache.into());
        }
        env.into_iter().collect()
    }

    // ---- git ------------------------------------------------------------------

    /// The repository whose Git data `p` is or is in.
    pub fn git_of(&self, p: &Path) -> Option<Repository> {
        let has = |r: &Repository| r.dirs.iter().any(|d| p.starts_with(d)) || p == r.entry;
        self.repository().filter(has).or_else(|| Repository::around(p).filter(has))
    }

    /// How a command asks for that.
    pub fn git_need(&self, r: &Repository) -> String {
        if self.repository().is_some_and(|own| own.folder == r.folder) { "git".into() } else { format!("git {}", r.folder.display()) }
    }

    /// The Git data of the work folder, if it is a repository.
    pub fn repository(&self) -> Option<Repository> {
        Repository::of(&self.work_folder()?)
    }

    // ---- what the model is told -----------------------------------------------

    /// What commands can do, for the tool's description. Settings only: what
    /// you allow at a prompt is told with that command's result.
    pub fn facts(&self, work: &Path) -> String {
        let allow = |p| self.levels.get(p) == Level::Allow;
        if limited().is_err() || self.levels.all(Level::Allow) {
            return "Can read and write user files anywhere and access the network.".into();
        }
        let mut own: Vec<String> = self.work_folder().map(|p| p.display().to_string()).into_iter().collect();
        let no_git = !allow(Privilege::Git) && self.repository().is_some();
        if no_git && let Some(first) = own.first_mut() {
            first.push_str(" (not its .git)");
        }
        own.push(work.display().to_string());
        own.extend(self.also.write.iter().cloned());
        // What you are told of a file there has to say where you find it.
        let tmp = private(work).join("tmp");
        let mut s = if MAC {
            format!("Can change files in {} and $TMPDIR ({}; /tmp is closed)", own.join(", "), usual(&tmp).display())
        } else {
            format!("Can change files in {} and /tmp (its own: outside the shell that is {})", own.join(", "), tmp.display())
        };
        if allow(Privilege::Write) {
            s += ", and wherever it can read";
        }
        let refused = if MAC { "Operation not permitted" } else { "Permission denied" };
        s += &if allow(Privilege::Read) { ". Can read files anywhere.".into() } else { format!(". Can read those, system folders and installed programs; the rest is closed: \"{refused}\".") };
        if MAC && !allow(Privilege::Read) {
            s += " `~` is a stand-in for the user's home folder, with links to what is in it.";
        }
        if !self.also.read.is_empty() && !allow(Privilege::Read) {
            s += &format!(" Also open to read: {}.", self.also.read.join(", "));
        }
        s += &match (allow(Privilege::Network), self.also.hosts.is_empty()) {
            (true, _) => " Has the network.".to_string(),
            (false, true) if MAC => " No network, localhost included.".into(),
            (false, true) => " No network.".into(),
            (false, false) => format!(" Network: only {}.", self.also.hosts.join(", ")),
        };
        if !allow(Privilege::Desktop) {
            s += if MAC { " No desktop apps, clipboard, Keychain, agents or other services." } else { " No desktop apps, D-Bus, agents or other services." };
        }
        if MAC {
            s += " Programs that run as root, such as ps and sudo, don't start.";
        }
        if !allow(Privilege::Env) {
            s += " Few environment variables.";
        }
        s
    }

    /// `needs` for the tool's schema: only what can be asked for now.
    pub fn needs_help(&self) -> Option<String> {
        if limited().is_err() || self.policy == ApprovalPolicy::Never {
            return None;
        }
        let ask = |p| self.levels.get(p) == Level::Ask;
        let offered = FORMS.iter().filter(|(kind, ..)| match *kind {
            "write" => ask(Privilege::Write) && self.levels.get(Privilege::Read) != Level::Block,
            "read" => ask(Privilege::Read),
            "git" => ask(Privilege::Git) && self.repository().is_some(),
            "network" => ask(Privilege::Network),
            "desktop" => ask(Privilege::Desktop),
            "env" => ask(Privilege::Env),
            _ => !self.levels.any(Level::Block) && self.levels.any(Level::Ask),
        });
        let list: Vec<String> = offered.map(|(_, form, what)| format!("{form} ({what})")).collect();
        (!list.is_empty()).then(|| format!("What this command needs beyond that. The user is asked once for all of it. Each is one of: {}.", list.join(", ")))
    }
}

/// The needs: their first word, how they are written, and what for.
const FORMS: [(&str, &str, &str); 7] = [
    ("write", "`write PATH`", "a file to change, or a folder to make, rename or replace files in"),
    ("read", "`read PATH`", "a file or folder"),
    ("git", "`git`", "commit, checkout, fetch in the work folder; `git PATH` for another repository"),
    ("network", "`network HOST`", "`network *` for programs that ignore proxy variables, such as ssh, and for this computer's own services"),
    ("desktop", "`desktop`", if MAC { "AppleScript, opening apps, clipboard, Keychain, Spotlight, SSH agent, Docker" } else { "D-Bus, display, audio, SSH and GPG agents, Docker" }),
    ("env", "`env NAME`", "a variable"),
    ("everything", "`everything`", "run without a sandbox, when the others don't cover it"),
];

/// A need as the model wrote it, more or less.
fn said(n: &Need) -> String {
    match n {
        Need::Write(p, _) => format!("write {}", p.display()),
        Need::Read(p) => format!("read {}", p.display()),
        Need::Git(p) => format!("git {}", p.display()),
        Need::Network(h) => format!("network {}", h.as_deref().unwrap_or("*")),
        Need::Desktop => "desktop".into(),
        Need::Env(n) => format!("env {n}"),
        Need::Everything => "everything".into(),
    }
}

/// The needs as an approval shows them: a line for each kind.
pub fn shown(needs: &[Need]) -> String {
    let path = |p: &Path| {
        let short = crate::files::shown(p);
        let whole = crate::tools::visible(&p.to_string_lossy()).replace('\n', "\\n");
        match p.file_name() {
            Some(name) if short != whole => format!("{} ({whole})", crate::tools::visible(&name.to_string_lossy()).replace('\n', "\\n")),
            _ => whole,
        }
    };
    let mut lines: Vec<(&str, Vec<String>)> = vec![];
    for n in needs {
        let (what, item) = match n {
            Need::Write(p, new) => ("Change and read files", if *new { format!("{}, a new folder", path(p)) } else { path(p) }),
            Need::Read(p) => ("Read", path(p)),
            Need::Git(p) => (label(Privilege::Git), path(p)),
            Need::Network(None) => (label(Privilege::Network), "any address, this computer's own services and network included".into()),
            Need::Network(Some(h)) => (label(Privilege::Network), h.clone()),
            Need::Desktop => (label(Privilege::Desktop), format!("your apps, {}, Docker. With these it can do anything you can", if MAC { "clipboard, Keychain, agents" } else { "D-Bus, display, audio, agents" })),
            Need::Env(n) => (label(Privilege::Env), n.clone()),
            Need::Everything => ("Everything", "no sandbox. It runs as you do: your files, network, apps and variables".into()),
        };
        match lines.iter_mut().find(|l| l.0 == what) {
            Some((_, items)) => items.push(item),
            None => lines.push((what, vec![item])),
        }
    }
    lines.into_iter().map(|(what, items)| format!("{what} · {}", items.join(", "))).collect::<Vec<_>>().join("\n")
}

/// A host as a need names it: `index.crates.io`, or None for `*`.
fn host(named: &str) -> Result<Option<String>, String> {
    if named == "*" {
        return Ok(None);
    }
    let h = named.split_once("://").map_or(named, |(_, rest)| rest);
    let h = h.split(['/', '?']).next().unwrap_or(h);
    let h = match h.rsplit_once(':') {
        Some((name, "80" | "443")) => name,
        Some((_, port)) if port.parse::<u16>().is_ok() && !h.contains("::") => return Err(format!("only ports 80 and 443 can be opened for a host, not {port}. `network *` opens all")),
        _ => h,
    };
    let h = h.trim_matches(['[', ']']).trim_end_matches('.').to_ascii_lowercase();
    let private = |why: &str| Err(format!("{named} is {why}, which takes `network *`"));
    if let Ok(ip) = h.parse::<IpAddr>() {
        return if crate::proxy::public(ip) { Ok(Some(h)) } else { private("on this computer or a private network") };
    }
    if h == "localhost" || [".localhost", ".local", ".internal", ".lan"].iter().any(|e| h.ends_with(e)) {
        return private("on this computer or a private network");
    }
    let name = h.strip_prefix("*.").unwrap_or(&h);
    if name.is_empty() || !name.contains('.') || !name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_')) {
        return Err(format!("{named:?} isn't the name of a host"));
    }
    Ok(Some(h))
}

/// The session that `work` is a work dir of, Cube's own or an agent's.
pub fn session_of(work: &Path) -> Option<PathBuf> {
    let dir = work.parent().filter(|_| work.ends_with("work"))?;
    let agents = dir.parent().filter(|a| a.ends_with("agents")).and_then(Path::parent);
    Some(agents.unwrap_or(dir).to_path_buf())
}

/// The folder of private things that belongs to `work`: a command's `/tmp`,
/// and what programs keep in home. Not in `work`, which other commands of the
/// session can change while this one starts, but next to it. On a Mac commands
/// see where it is: a path with a space in it breaks scripts, and a long one
/// can't have a socket, so there it is in your temporary folder, unless `work`
/// is in that itself.
pub fn private(work: &Path) -> PathBuf {
    let at = resolved(work);
    if let Some(temp) = temp().filter(|t| !at.starts_with(t)) {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut h = DefaultHasher::new();
        at.hash(&mut h);
        return temp.join(format!("cube-{:016x}", h.finish()));
    }
    let name = work.file_name().unwrap_or_default().to_string_lossy();
    work.with_file_name(format!("{name}-private"))
}

/// Your temporary folder, on a Mac.
#[cfg(target_os = "macos")]
use platform::sandbox::temp;
#[cfg(not(target_os = "macos"))]
fn temp() -> Option<&'static Path> {
    None
}

/// A path of a Mac's as people and programs write it.
fn usual(p: &Path) -> PathBuf {
    match p.strip_prefix("/private") {
        Ok(rest) if ["var", "tmp", "etc"].iter().any(|d| rest.starts_with(d)) => Path::new("/").join(rest),
        _ => p.into(),
    }
}

/// `path` without links or dots, as far as it exists: a link must not hide
/// where it leads.
fn resolved(path: &Path) -> PathBuf {
    let mut there = path;
    let mut rest = vec![];
    loop {
        if let Ok(real) = there.canonicalize() {
            return rest.iter().rev().fold(real, |p, name| p.join(name));
        }
        match (there.parent(), there.components().next_back()) {
            (Some(up), Some(Component::Normal(name))) => {
                rest.push(name.to_os_string());
                there = up;
            }
            _ => return path.into(),
        }
    }
}

fn real(at: &Path, write: bool) -> Point {
    Point::Real { at: at.into(), write }
}

fn real_at(at: PathBuf, write: bool) -> Point {
    Point::Real { at, write }
}

fn write_reaches(plan: &Plan, p: &Path) -> bool {
    plan.at(p) == Place::Open { at: p.into(), write: true }
}

#[cfg(target_os = "linux")]
use platform::sandbox::{layers, sockets};
#[cfg(not(target_os = "linux"))]
fn layers() -> bool {
    false
}
#[cfg(not(target_os = "linux"))]
fn sockets(_dirs: &[&Path]) -> Vec<PathBuf> {
    vec![]
}

/// Make what the plan counts on, where a command can't have put something
/// else: bwrap would follow a link in its private folders out of them.
fn make(plan: &Plan, own: &Path, needs: &[Need]) -> std::io::Result<()> {
    cube_dirs::make_private(own)?;
    if let Some(frames) = &plan.frames {
        cube_dirs::make_private(frames)?;
    }
    for d in PRIVATE.iter().map(|p| own.join("home").join(p)).chain([own.join("tmp")]) {
        std::fs::create_dir_all(d)?;
    }
    for n in needs {
        if let Need::Write(p, true) = n {
            std::fs::create_dir_all(p)?;
        }
    }
    for (path, point) in &plan.points {
        if let Point::Over { changes, scratch, .. } = point {
            std::fs::create_dir_all(changes)?;
            std::fs::create_dir_all(scratch)?;
        }
        if let Point::Real { at, .. } = point
            && at.starts_with(own)
        {
            std::fs::create_dir_all(at)?;
        }
        if MAC {
            // The platform makes the links of `Plan::home` itself.
            continue;
        }
        // In a private folder there has to be something to put it on.
        let up = path.ancestors().skip(1).find_map(|a| plan.points.get_key_value(a));
        if let Some((top, Point::Real { at, write: true })) = up
            && at.starts_with(own)
        {
            let dir = match point {
                Point::Real { at, .. } => at.is_dir(),
                Point::Shut { dir } => *dir,
                _ => true,
            };
            place_for(at, path.strip_prefix(top).expect("it is under it"), dir)?;
        }
    }
    Ok(())
}

/// Make `rest`, a folder or a file, in `top`, which commands can change: what
/// isn't a folder on the way there goes.
fn place_for(top: &Path, rest: &Path, dir: bool) -> std::io::Result<()> {
    let mut at = top.to_path_buf();
    let mut names = rest.iter().peekable();
    while let Some(name) = names.next() {
        at.push(name);
        let folder = dir || names.peek().is_some();
        match std::fs::symlink_metadata(&at) {
            Ok(m) if folder && m.is_dir() || !folder && m.is_file() => continue,
            Ok(m) if m.is_dir() => std::fs::remove_dir_all(&at)?,
            Ok(_) => std::fs::remove_file(&at)?,
            Err(_) => {}
        }
        if folder { std::fs::create_dir(&at)? } else { drop(std::fs::File::create_new(&at)?) }
    }
    Ok(())
}

fn failed(e: std::io::Error) -> String {
    format!("Could not set up the sandbox: {e}")
}

/// The least of `plan` that git needs to read the repository at `root`: few
/// mounts, as it runs after every command that changed something there.
#[cfg(target_os = "linux")]
pub(crate) fn for_git(plan: &Plan, root: &Path) -> Plan {
    let mut d = Draft { home: None, plan: Plan { frames: plan.frames.clone(), env: plan.env.clone(), held: plan.held.clone(), ..Plan::default() } };
    d.put("/".into(), Point::Way);
    for (p, point) in &plan.points {
        match point {
            Point::Link(_) if p.parent() == Some(Path::new("/")) => d.put(p.clone(), point.clone()),
            Point::Real { at, .. } if ["/usr", "/nix", "/gnu"].iter().any(|s| p == Path::new(s)) || p == root || plan.held.contains(p) && p.starts_with(root.join(".git")) => d.open(p, real(at, false)),
            // A worktree's data is somewhere else.
            Point::Real { at, write: false } if plan.held.contains(p) && !p.starts_with(root) && at.join("objects").is_dir() => d.open(p, real(at, false)),
            _ => {}
        }
    }
    // Where everything can be read, `/usr` and the like aren't points.
    if !d.plan.points.contains_key(Path::new("/usr")) {
        for p in ["/usr", "/nix", "/gnu"].map(Path::new).into_iter().filter(|p| p.is_dir()) {
            d.open(p, real(p, false));
        }
        for p in ["/bin", "/lib", "/lib64"].map(PathBuf::from) {
            match std::fs::read_link(&p) {
                Ok(to) => d.put(p, Point::Link(to)),
                Err(_) if p.is_dir() => d.open(&p, real(&p, false)),
                Err(_) => {}
            }
        }
    }
    d.plan
}

/// A plan being made.
struct Draft<'a> {
    home: Option<&'a Path>,
    plan: Plan,
}

impl Draft<'_> {
    fn put(&mut self, path: PathBuf, point: Point) {
        self.plan.points.insert(path, point);
    }

    /// `point` at `path`, and the way there.
    fn open(&mut self, path: &Path, point: Point) {
        // What was there by name is there now.
        self.plan.points.retain(|p, old| p == path || !p.starts_with(path) || !matches!(old, Point::Shut { .. } | Point::Link(_) | Point::Way));
        if let Some(up) = path.parent() {
            self.way(up);
        }
        self.put(path.into(), point);
    }

    /// The machine's own `path` with all that is in it, whatever was there.
    fn uncover(&mut self, path: &Path, write: bool) {
        self.plan.points.retain(|p, _| p == path || !p.starts_with(path));
        self.open(path, real(path, write));
    }

    /// Close the folders in `path`, which is `at`.
    fn shut_folders(&mut self, path: &Path, at: &Path) {
        for e in std::fs::read_dir(at).into_iter().flatten().flatten().take(NAMES).filter(|e| e.file_type().is_ok_and(|t| t.is_dir())) {
            self.put(path.join(e.file_name()), Point::Shut { dir: true });
        }
    }

    /// Make `path` a folder a command can go through, and those above it.
    fn way(&mut self, path: &Path) {
        for d in path.ancestors() {
            match self.plan.points.get(d) {
                Some(Point::Way | Point::Real { .. } | Point::Over { .. }) => return,
                _ if matches!(self.plan.at(d), Place::Open { .. } | Place::Own) => return,
                _ => {}
            }
            self.put(d.into(), Point::Way);
            if self.lists(d) {
                self.names(d);
            }
        }
    }

    /// Whether what is in `d` is there by name: your folders and disks, but not
    /// what programs keep in hidden folders. Those take "Permission denied" for
    /// a fault, and "No such file" for a start.
    fn lists(&self, d: &Path) -> bool {
        let yours = self.home.and_then(|h| d.strip_prefix(h).ok()).is_some_and(|rest| !rest.iter().any(hidden));
        yours || DISKS.iter().any(|t| d.starts_with(t))
    }

    fn names(&mut self, d: &Path) {
        let in_home = self.home.is_some_and(|h| d.starts_with(h));
        for e in std::fs::read_dir(d).into_iter().flatten().flatten().take(NAMES) {
            let Ok(kind) = e.file_type() else { continue };
            // A start-up file that is closed stops a program; without, it goes on.
            if in_home && hidden(e.file_name()) && !kind.is_dir() || d == Path::new("/") && ["proc", "dev"].iter().any(|n| e.file_name() == *n) {
                continue;
            }
            let point = if kind.is_symlink() { std::fs::read_link(e.path()).map(Point::Link).unwrap_or(Point::Shut { dir: false }) } else { Point::Shut { dir: kind.is_dir() } };
            self.plan.points.entry(e.path()).or_insert(point);
        }
    }

    /// Whether `p` can be opened, as the machine's own and not a private one.
    fn reaches(&self, p: &Path, private: &Path) -> bool {
        matches!(self.plan.at(p), Place::Open { at, .. } if !at.starts_with(private))
    }

    /// The same where nothing can be put in another's place. Each path is what
    /// it is on the computer: what a private folder was to stand for is closed.
    /// Another folder stands for home (`Plan::home`, and `HOME`), with the
    /// private folders in it, and a link for all else that is there by name.
    fn without_mounts(&mut self, private: &Path, closed: &[PathBuf]) {
        let own = private.join("home");
        let home = self.home.filter(|h| !matches!(self.plan.at(h), Place::Open { .. }));
        let mut stands: BTreeMap<PathBuf, Point> = BTreeMap::new();
        let mut elsewhere = vec![];
        for (path, point) in std::mem::take(&mut self.plan.points) {
            let (now, its) = match point {
                Point::Real { at, write } if at != path && at.starts_with(private) => (Some(Point::Shut { dir: true }), Point::Real { at, write }),
                Point::Real { at, write } if at != path => {
                    elsewhere.push((path.clone(), at.clone(), write));
                    (None, Point::Link(at))
                }
                point => (Some(point), Point::Link(path.clone())),
            };
            if let Some(rest) = home.and_then(|h| path.strip_prefix(h).ok()).filter(|r| !r.as_os_str().is_empty())
                && now != Some(Point::Way)
                && !closed.iter().any(|c| path.starts_with(c))
            {
                let p = own.join(rest);
                // What is under a link is there with it.
                if !p.ancestors().skip(1).any(|a| matches!(stands.get(a), Some(Point::Link(_)))) {
                    stands.insert(p, its);
                }
            }
            if let Some(now) = now {
                self.put(path, now);
            }
        }
        for (path, at, write) in elsewhere {
            if self.plan.at(&at) == Place::Shut {
                self.open(&at, Point::Real { at: at.clone(), write });
            }
            // The link that leads there, itself or a folder it is in.
            let links: Vec<&Path> = path.ancestors().filter(|p| p.is_symlink()).collect();
            if let Some(link) = links.last()
                && let Ok(to) = std::fs::read_link(link)
            {
                self.plan.points.retain(|p, _| !p.starts_with(link));
                self.way(link.parent().unwrap_or(link));
                self.put(link.to_path_buf(), Point::Link(to));
            }
        }
        self.open(&private.join("tmp"), real(&private.join("tmp"), true));
        if home.is_some() {
            self.open(&own, real(&own, false));
            self.plan.points.append(&mut stands);
            self.plan.home = Some(own);
        }
    }

    /// Links by name that lead nowhere open are closed, not broken.
    fn settle_links(&mut self) {
        let links: Vec<PathBuf> = self.plan.points.iter().filter(|(_, p)| matches!(p, Point::Link(_))).map(|(p, _)| p.clone()).collect();
        let shut: Vec<PathBuf> = links.into_iter().filter(|l| self.plan.find(l, true).1 == Place::Shut && l.exists()).collect();
        for l in shut {
            let dir = l.is_dir();
            self.put(l, Point::Shut { dir });
        }
    }
}

fn hidden(name: impl AsRef<OsStr>) -> bool {
    name.as_ref().as_encoded_bytes().starts_with(b".")
}

/// A repository's Git data: all of it is closed to changes. Only its config
/// and hooks weren't enough: `.git` could be renamed away with them, and a new
/// `commondir` file in it names another config.
#[derive(Clone, Debug, PartialEq)]
pub struct Repository {
    /// The folder it is in, or a bare one itself.
    pub folder: PathBuf,
    /// `.git` in the work folder: a folder, or a file that names one.
    pub entry: PathBuf,
    /// The folders with the data.
    pub dirs: Vec<PathBuf>,
    /// `.git` is a link.
    pub link: bool,
}

impl Repository {
    fn of(folder: &Path) -> Option<Self> {
        let entry = folder.join(".git");
        let kind = std::fs::symlink_metadata(&entry).ok()?;
        let dirs = if kind.is_dir() {
            vec![entry.clone()]
        } else if kind.is_file() {
            Self::elsewhere(folder, &entry).unwrap_or_default()
        } else {
            vec![]
        };
        Some(Self { folder: folder.into(), entry, dirs, link: kind.is_symlink() })
    }

    /// The one that `p`, a path without links, is in.
    pub fn around(p: &Path) -> Option<Self> {
        p.ancestors().find_map(|d| Self::of(d).or_else(|| Self::bare(d)))
    }

    /// Those directly in the folder `p`. Deeper ones aren't looked for.
    fn inside(p: &Path) -> Vec<Self> {
        let all = std::fs::read_dir(p).into_iter().flatten().flatten().take(NAMES);
        let dirs = all.filter(|e| e.file_type().is_ok_and(|t| t.is_dir()) && e.file_name() != ".git").map(|e| e.path());
        dirs.filter_map(|d| Self::of(&d).or_else(|| Self::bare(&d))).collect()
    }

    /// `d` as a repository without a work tree.
    fn bare(d: &Path) -> Option<Self> {
        let is = !d.ends_with(".git") && d.join("HEAD").is_file() && d.join("objects").is_dir() && d.join("refs").is_dir();
        is.then(|| Self { folder: d.into(), entry: d.into(), dirs: vec![d.into()], link: false })
    }

    /// The Git folders of a worktree or a submodule. Its `.git` file came with
    /// the project and could name any folder: that one has to name it back.
    fn elsewhere(folder: &Path, entry: &Path) -> Option<Vec<PathBuf>> {
        // A command can put anything there: a pipe would never end.
        let line = |p: &Path| {
            let mut text = String::new();
            open_file(p).ok()?.take(8192).read_to_string(&mut text).ok()?;
            Some(text)
        };
        let dir = folder.join(line(entry)?.strip_prefix("gitdir:")?.trim()).canonicalize().ok()?;
        if !dir.join("HEAD").is_file() {
            return None;
        }
        if let Some(back) = line(&dir.join("gitdir")) {
            if dir.join(back.trim()).canonicalize().ok()? != entry.canonicalize().ok()? {
                return None;
            }
            let common = dir.join(line(&dir.join("commondir"))?.trim()).canonicalize().ok()?;
            // Where Git puts a worktree's: .git/worktrees/NAME.
            if dir.parent()? != common.join("worktrees") || !common.join("objects").is_dir() || !common.join("HEAD").is_file() {
                return None;
            }
            return Some(vec![common]);
        }
        let config = line(&dir.join("config"))?;
        let tree = config.lines().find_map(|l| l.trim().strip_prefix("worktree")?.trim_start().strip_prefix('='))?;
        (dir.join(tree.trim()).canonicalize().ok()? == folder).then(|| vec![dir])
    }
}

/// What the user knows a private file by: `/tmp/x` where commands have that of
/// their own, and `~/x` for one in what is home to them.
pub(crate) fn as_yours(p: &Path, private: &Path, home: &Path) -> Option<PathBuf> {
    if let Ok(rest) = p.strip_prefix(private.join("tmp")) {
        return (!MAC).then(|| Path::new("/tmp").join(rest));
    }
    p.strip_prefix(private.join("home")).ok().map(|rest| if rest.as_os_str().is_empty() { home.into() } else { home.join(rest) })
}

/// Open a file that a command may have put there: only a real one, as a pipe or
/// a device could keep Cube waiting for good. What is read of it needs a limit.
pub fn open_file(at: &Path) -> std::io::Result<std::fs::File> {
    let mut o = std::fs::OpenOptions::new();
    o.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut o, libc::O_NONBLOCK | libc::O_NOCTTY);
    regular(o.open(at)?)
}

fn regular(file: std::fs::File) -> std::io::Result<std::fs::File> {
    if file.metadata()?.is_file() { Ok(file) } else { Err(std::io::Error::other("it isn't a file")) }
}

/// The file at `at`, which has no links in it, if that is the one that opens:
/// a folder on the way can be swapped for a link after it was looked at.
#[cfg(target_os = "linux")]
pub fn open_there(at: &Path) -> std::io::Result<std::fs::File> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;
    let file = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY).open(at)?;
    if std::fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd()))? != at {
        return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "it was replaced while it was opened"));
    }
    regular(file)
}

/// The same: here the system refuses any link on the way.
#[cfg(target_os = "macos")]
pub fn open_there(at: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    regular(std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW_ANY | libc::O_NONBLOCK | libc::O_NOCTTY).open(at)?)
}

#[cfg(windows)]
pub fn open_there(at: &Path) -> std::io::Result<std::fs::File> {
    open_file(at)
}

/// Whether approving it would let a command read or change `p`: not what you
/// can't yourself, and never the system.
pub(crate) fn is_yours(p: &Path, write: bool) -> bool {
    let system = |p: &Path| SYSTEM.iter().chain(&["/bin", "/sbin", "/lib", "/lib64", "/boot", "/proc", "/dev", "/sys"]).any(|s| p.starts_with(s) && *s != "/opt");
    if write && system(p) {
        return false;
    }
    let there = if write { p.ancestors().find(|d| d.exists()) } else { Some(p) };
    #[cfg(unix)]
    let may = |p: &Path| {
        let how = if write { libc::W_OK } else { libc::R_OK };
        // SAFETY: a C string that outlives the call.
        std::ffi::CString::new(p.as_os_str().as_encoded_bytes()).is_ok_and(|p| unsafe { libc::access(p.as_ptr(), how) } == 0)
    };
    #[cfg(not(unix))]
    let may = |p: &Path| p.exists();
    there.is_some_and(may)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_that_cannot_be_read_count_as_block() {
        let parse = |s: &str| crate::config::Config::parse(s.as_bytes()).unwrap();
        let c = parse(r#"{"notify": false, "shell_access": {"write": "allow", "git": "alow", "read": 3, "netwrok": "allow"}, "shell_also": {"read": ["~/data", " "], "hosts": "github.com", "env": [1]}}"#);
        let levels = Privilege::ALL.map(|p| c.shell_access.get(p));
        assert_eq!(levels, [Level::Allow, Level::Block, Level::Block, Level::Ask, Level::Ask, Level::Ask]);
        assert_eq!((c.shell_access.notes.len(), c.shell_also.notes.len()), (3, 2));
        assert!(!c.notify, "the other settings stay");
        assert_eq!((c.shell_also.read, c.shell_also.hosts), (vec!["~/data".to_string()], vec![]));
        for all in ["\"allow\"", "null", "[]"] {
            assert!(parse(&format!(r#"{{"shell_access": {all}}}"#)).shell_access.all(Level::Block), "{all}");
        }
        assert!(parse("{}").shell_access.all(Level::Ask) && parse("{}").unlimited_before);
        let mut l = Levels::default();
        l.set(Privilege::Git, Level::Allow);
        let json = serde_json::to_value(&l).unwrap();
        assert_eq!(json, serde_json::json!({"write": "ask", "git": "allow", "read": "ask", "network": "ask", "desktop": "ask", "env": "ask"}));
        assert_eq!(serde_json::from_value::<Levels>(json).unwrap(), l);
    }

    #[test]
    fn hosts_are_read_as_people_write_them() {
        for (named, is) in [("github.com", "github.com"), ("https://GitHub.com/a/b?c", "github.com"), ("a.b.c:443", "a.b.c"), ("*.crates.io", "*.crates.io"), ("1.1.1.1", "1.1.1.1")] {
            assert_eq!(host(named), Ok(Some(is.into())));
        }
        assert_eq!(host("*"), Ok(None));
        for named in ["localhost", "10.0.0.1", "[::1]", "nas.local", "a.b:22", "com", "*.com:22", "a b.c", "-", "ü.de"] {
            assert!(host(named).is_err(), "{named}");
        }
    }

    /// What a choice undoes is said next to it.
    #[test]
    fn choices_that_undo_others_say_so() {
        let mut l = Levels::default();
        assert!(Privilege::ALL.into_iter().all(|p| l.undoes(p).is_none()));
        l.set(Privilege::Read, Level::Allow);
        assert!(l.undoes(Privilege::Read).is_none());
        l.set(Privilege::Network, Level::Allow);
        assert!(l.undoes(Privilege::Read).is_some() && l.undoes(Privilege::Network).is_some());
        for p in [Privilege::Write, Privilege::Git, Privilege::Desktop] {
            l.set(p, Level::Allow);
            assert!(l.undoes(p).is_some());
        }
    }
}
