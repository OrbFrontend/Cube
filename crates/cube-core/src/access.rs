//! What shell commands may do: five privileges, each on Block, Ask or Allow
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
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicBool, Ordering};

use platform::sandbox::{Net, Place, Plan, Point, Rest, canonical, resolved};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

pub use platform::sandbox::Privilege;

/// Where nothing can be put in another's place, a command finds a file at its
/// own path or not at all (`Draft::without_mounts`, lab 81).
const MAC: bool = cfg!(target_os = "macos");

/// Where the permissions on the files decide, and the plan says which to add
/// (`Access::draft_by_permissions`, lab 82).
const WINDOWS: bool = cfg!(windows);

/// The names in `config.json` and `cube agent --allow`.
pub fn name(p: Privilege) -> &'static str {
    match p {
        Privilege::Write => "write",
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
        Privilege::Read => "Read personal files",
        Privilege::Network => "Network",
        Privilege::Desktop => "Desktop and services",
        Privilege::Env => "Environment variables",
    }
}

/// Completes “Commands can …” in Shell access.
pub fn help(p: Privilege) -> &'static str {
    match p {
        Privilege::Write => "create, edit or delete files outside the work folder. The work folder and the session’s temporary files are writable by default.",
        Privilege::Read if WINDOWS => "read your files outside the work folder. Programs and files that every user of this computer may read are always available. That includes most files on other drives.",
        Privilege::Read => "read personal files outside the work folder, including files on other drives. System files and installed programs are available by default.",
        Privilege::Network => "connect to the internet, your local network or services on this computer.",
        Privilege::Desktop if MAC => "use your apps and services, including AppleScript, the clipboard, Keychain, Spotlight, the SSH agent and Docker.",
        Privilege::Desktop => "use your desktop and services, including the display, audio, D-Bus, SSH and GPG agents, Docker and systemd.",
        Privilege::Env if WINDOWS => "get environment variables beyond basics like PATH and USERPROFILE. These can contain tokens. Commands can still look up the ones you saved in Windows. The sandbox hides Cube’s own model keys.",
        Privilege::Env => "read environment variables beyond basics like PATH and HOME. These can contain tokens. The sandbox hides Cube’s own model keys.",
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
        ["Block", "Ask", "Allow"][self as usize]
    }

    fn name(self) -> &'static str {
        ["block", "ask", "allow"][self as usize]
    }
}

impl Serialize for Level {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.name())
    }
}

/// Never fails: that would lose the settings around it. What can't be read is Block.
impl<'de> Deserialize<'de> for Level {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = Value::deserialize(d)?;
        Ok(Self::ALL.into_iter().find(|l| v.as_str() == Some(l.name())).unwrap_or(Self::Block))
    }
}

/// `shell_access` in the settings: a level for each privilege.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Levels {
    by: [Level; 5],
    /// What couldn't be read, and so counts as Block. For the log.
    pub notes: Vec<String>,
}

impl Levels {
    /// Every privilege on `level`.
    pub(crate) fn uniform(level: Level) -> Self {
        Self { by: [level; 5], ..Self::default() }
    }

    pub fn get(&self, p: Privilege) -> Level {
        self.by[p as usize]
    }

    pub fn set(&mut self, p: Privilege, level: Level) {
        self.by[p as usize] = level;
    }

    /// Whether all that can be limited here are on `level`.
    pub fn all(&self, level: Level) -> bool {
        limitable().all(|p| self.get(p) == level)
    }

    fn any(&self, level: Level) -> bool {
        limitable().any(|p| self.get(p) == level)
    }

    /// What this choice undoes of the others, whoever made them.
    pub fn undoes(&self, p: Privilege) -> Option<&'static str> {
        if self.get(p) != Level::Allow || limited(p).is_err() || self.all(Level::Allow) {
            return None;
        }
        match p {
            Privilege::Desktop if MAC => Some("A command could use another app or Docker to run code outside the sandbox."),
            Privilege::Desktop => Some("A command could use systemd or Docker to run code outside the sandbox."),
            Privilege::Write => Some("A command could change your startup files to run code outside the sandbox when you log in or open a terminal."),
            Privilege::Read if WINDOWS => Some("Commands could upload or delete any file of yours, and read Cube’s saved keys. Windows can’t open everything for reading and still prevent that."),
            Privilege::Read | Privilege::Network if self.get(Privilege::Read) == Level::Allow && self.get(Privilege::Network) == Level::Allow => {
                Some("With both file reading and network access allowed, commands can upload your personal files.")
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
            l.by = [Level::Block; 5];
            l.notes.push("Invalid shell_access settings. Cube set all shell permissions to Block.".into());
            return Ok(l);
        };
        for (key, v) in all {
            let Some(p) = Privilege::ALL.into_iter().find(|p| name(*p) == key) else {
                l.notes.push(format!("Cube ignored the unknown shell_access setting {key:?}."));
                continue;
            };
            let level = Level::ALL.into_iter().find(|l| v.as_str() == Some(l.name()));
            if level.is_none() {
                l.notes.push(format!("Cube set shell_access.{key} to block because the value was invalid. Choose block, ask or allow."));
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
                _ => {
                    a.notes.push(format!("Cube ignored shell_also.{key}. It must be a list of strings."));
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
    /// This host; None: the network as it is.
    Network(Option<String>),
    Desktop,
    Env(String),
    /// No sandbox.
    Everything,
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
        let real = |p: PathBuf| canonical(&p).unwrap_or(p);
        let mut closed = vec![real(cube_dirs::config())];
        // On Windows it is a pipe, which limited commands can't write to.
        closed.extend(cube_dirs::socket().parent().map(|d| real(d.into())).filter(|d| !WINDOWS && !closed[0].starts_with(d)));
        // Tests keep out of the folder of a Cube that runs.
        let frames = closed.get(1).filter(|_| !cfg!(test)).map(|d| d.join("frames"));
        Self {
            frames,
            home: std::env::home_dir().map(real).filter(|h| h.parent().is_some()),
            closed,
            cube: cube_dirs::exe().ok().and_then(|p| canonical(&p).ok()),
            vars: std::env::vars_os().collect(),
        }
    }

    fn var(&self, name: &str) -> Option<&OsStr> {
        self.vars.iter().find(|(k, _)| same_name(k, name)).map(|(_, v)| v.as_os_str()).filter(|v| !v.is_empty())
    }
}

/// Why Cube doesn't send `path`, one without links, even if you name it: it is
/// Cube's own, and may have your keys. What is in `work`, the session's files, is open.
pub(crate) fn never_sent(path: &Path, work: &Path) -> Option<&'static str> {
    if ["/proc", "/dev", "/sys"].iter().any(|d| path.starts_with(d)) {
        return Some("it belongs to the system");
    }
    let own = Places::here().closed.iter().any(|c| path.starts_with(c)) && !canonical(work).is_ok_and(|w| path.starts_with(w));
    own.then_some("Cube’s own files stay closed")
}

/// Whether they name the same variable.
fn same_name(a: &OsStr, b: &str) -> bool {
    if WINDOWS { a.eq_ignore_ascii_case(b) } else { a == b }
}

/// The settings, where Cube works, and what you allowed.
#[derive(Clone)]
pub struct Access {
    pub levels: Levels,
    pub also: Also,
    /// Ask before each command, whatever it needs: for where not all can be limited.
    pub asks_each: bool,
    /// YOLO mode, with every level on Allow (`Config::access`): a command that
    /// is held to nothing also starts in no sandbox at all (`tools`, lab 88).
    pub yolo: bool,
    /// Session-wide shell approval, shared by Cube and its agents.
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
        // Where a plan adds to the permissions of your files, they would keep
        // that: tests of other things have no plan there.
        let levels = if cfg!(all(test, windows)) { Levels::uniform(Level::Allow) } else { Levels::default() };
        Self {
            levels,
            also: Also::default(),
            asks_each: true,
            yolo: false,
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
    let Ok(real) = canonical(folder) else { return vec![] };
    let repository = real.ancestors().find(|d| std::fs::symlink_metadata(d.join(".git")).is_ok()).map(Path::to_path_buf);
    let found: Vec<PathBuf> = repository.into_iter().chain([real]).collect();
    known.insert(folder.into(), found.clone());
    found
}

/// Whether `p` still leads to itself: no part of it was swapped for a link.
fn stays(p: &Path) -> bool {
    canonical(p).is_ok_and(|r| r == p)
}

/// Whether commands can be held to `p` here, or why not.
pub fn limited(p: Privilege) -> Result<(), &'static str> {
    platform::sandbox::limits().into_iter().find(|l| l.0 == p).map_or(Ok(()), |l| l.1)
}

/// The privileges commands can be held to here.
fn limitable() -> impl Iterator<Item = Privilege> {
    platform::sandbox::limits().into_iter().filter(|l| l.1.is_ok()).map(|l| l.0)
}

/// Whether those are all. Where they aren't, each command asks (`ask_commands`).
pub fn all_limited() -> bool {
    limitable().count() == Privilege::ALL.len()
}

/// Where a path leads a command, and what is there.
pub(crate) fn find(plan: &Plan, path: &Path) -> (PathBuf, Place) {
    let (at, place) = plan.find(path, true);
    #[cfg(windows)]
    let place = platform::sandbox::settled(plan, &at, place);
    (at, place)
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
#[cfg(windows)]
const TOO_MUCH: [&str; 0] = [];
#[cfg(target_os = "linux")]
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
/// Where Windows has them. What isn't a folder of its own is found by PATH.
const WINDOWS_KITS: &[(&str, &[&str], &[&str])] = &[
    ("CARGO_HOME", &[".cargo"], &["bin", "config", "config.toml", "env", "registry", "git"]),
    ("RUSTUP_HOME", &[".rustup"], &["."]),
    ("NVM_HOME", &["AppData/Roaming/nvm", "AppData/Local/nvm"], &["."]),
    ("FNM_DIR", &["AppData/Roaming/fnm", "AppData/Local/fnm"], &["aliases", "node-versions"]),
    ("VOLTA_HOME", &["AppData/Local/Volta"], &["bin", "tools", "layout.v4"]),
    ("PNPM_HOME", &["AppData/Local/pnpm"], &["."]),
    ("BUN_INSTALL", &[".bun"], &["bin", "install/global"]),
    ("PYENV", &[".pyenv/pyenv-win"], &["."]),
    ("DOTNET_ROOT", &[".dotnet", "AppData/Local/Microsoft/dotnet"], &["dotnet.exe", "host", "packs", "sdk", "sdk-manifests", "shared", "templates", "tools"]),
    ("JAVA_HOME", &[], &["bin", "conf", "include", "jmods", "jre", "lib", "release"]),
    ("GOROOT", &[], &["."]),
    ("VIRTUAL_ENV", &[], &["Include", "Lib", "Scripts", "pyvenv.cfg", "share"]),
    ("ANDROID_HOME", &["AppData/Local/Android/Sdk"], ANDROID),
    ("SCOOP", &["scoop"], &["apps", "shims"]),
    ("", &["AppData/Local/Python", "AppData/Roaming/Python", "AppData/Local/ms-playwright", "AppData/Roaming/npm"], &["."]),
    ("", &["AppData/Roaming/uv"], &["python", "tools"]),
    ("", &["Documents/WindowsPowerShell/Modules"], &["."]),
    ("", &[".gradle"], &["wrapper"]),
    ("", &[".deno", "go"], &["bin"]),
];
/// Those that programs look for where `APPDATA` and `LOCALAPPDATA` say, which
/// for a command is elsewhere: the variable that tells them.
const WINDOWS_AT: [(&str, &str); 2] = [("PYTHONUSERBASE", "AppData/Roaming/Python"), ("PLAYWRIGHT_BROWSERS_PATH", "AppData/Local/ms-playwright")];
/// Folders of yours that PATH may name, but not for their programs alone.
const NOT_PROGRAMS: [&str; 8] = ["Desktop", "Documents", "Downloads", "Music", "OneDrive", "Pictures", "Videos", "AppData/Local/Programs"];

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
#[cfg(windows)]
const PRIVATE: [&str; 3] = ["AppData", "AppData/Local", "AppData/Roaming"];
#[cfg(target_os = "linux")]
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
/// The same on Windows besides, where most of them say where things are.
const WINDOWS_VARS: [&str; 57] = [
    "ALLUSERSPROFILE", "ChocolateyInstall", "CommonProgramFiles", "CommonProgramFiles(x86)", "CommonProgramW6432", "COMPUTERNAME", "ComSpec", "DriverData",
    "FNM_MULTISHELL_PATH", "GIT_INSTALL_ROOT", "HOMEDRIVE", "HOMEPATH", "INCLUDE", "LIB", "LIBPATH", "MSYSTEM", "NUMBER_OF_PROCESSORS", "NVM_HOME", "NVM_SYMLINK", "OS",
    "PATHEXT", "Platform", "PROCESSOR_ARCHITECTURE", "PROCESSOR_IDENTIFIER", "PROCESSOR_LEVEL", "PROCESSOR_REVISION", "ProgramData", "ProgramFiles",
    "ProgramFiles(x86)", "ProgramW6432", "PSModulePath", "PUBLIC", "PYENV", "SCOOP", "SystemDrive", "SystemRoot", "UCRTVersion", "UniversalCRTSdkDir", "USERDOMAIN",
    "USERNAME", "USERPROFILE", "VCIDEInstallDir", "VCINSTALLDIR", "VCPKG_ROOT", "VCToolsInstallDir", "VCToolsVersion", "VisualStudioVersion", "VSCMD_ARG_HOST_ARCH",
    "VSCMD_ARG_TGT_ARCH", "VSCMD_VER", "VSINSTALLDIR", "windir", "WindowsLibPath", "WindowsSdkBinPath", "WindowsSdkDir", "WindowsSDKLibVersion", "WindowsSDKVersion",
];
/// Which commands each PowerShell module has: a copy of your list, in the
/// private folder. Without one, PowerShell looks through all modules before the
/// first cmdlet that is in one, which takes 0.2 s, every time: it writes its
/// own only after some seconds.
const MODULES: &str = r"modules\ModuleAnalysisCache";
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
        if limited(p).is_err() {
            return Level::Allow;
        }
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
        Privilege::ALL.into_iter().all(|p| self.open(p))
    }

    /// Whether a command asks that needs nothing more.
    pub fn asks_always(&self) -> bool {
        self.asks_each && !self.is_granted()
    }

    /// The folder commands may change: the repository around where Cube works,
    /// or that folder itself. None when that is your home folder or more.
    pub fn work_folder(&self) -> Option<PathBuf> {
        settled(self.works_in.as_ref()?).into_iter().find(|d| self.fits(d))
    }

    fn fits(&self, d: &Path) -> bool {
        let holds = |inner: &Path| inner.starts_with(d);
        if WINDOWS {
            let system = ["SystemRoot", "ProgramFiles", "ProgramFiles(x86)", "ProgramData"].iter().filter_map(|v| self.places.var(v)).any(|s| d.starts_with(s));
            let private = self.places.home.as_deref().is_some_and(|h| holds(h) || PRIVATE.iter().any(|p| d == h.join(p)));
            return d.parent().is_some() && !elsewhere(d) && !system && !private && !self.places.closed.iter().any(|c| holds(c) || d.starts_with(c));
        }
        let system = |s: &&str| !TOO_MUCH.contains(s) && d.starts_with(s) || d == Path::new(s);
        !self.places.home.as_deref().is_some_and(holds)
            && !temp().is_some_and(holds)
            && !self.places.closed.iter().any(|c| holds(c) || d.starts_with(c))
            && !TOO_MUCH.iter().any(|t| d == Path::new(t))
            && !SYSTEM.iter().chain(&["/proc", "/dev", "/sys", "/bin", "/sbin", "/lib", "/boot"]).any(system)
    }

    /// Whether an agent can work in `folder` without your OK.
    pub fn has_folder(&self, folder: &Path) -> bool {
        let Ok(folder) = canonical(folder) else { return false };
        self.unlimited() || self.open(Privilege::Write) && self.open(Privilege::Read) || self.work_folder().is_some_and(|w| folder.starts_with(w)) || self.session_folders().iter().any(|w| folder.starts_with(w))
    }

    /// Work in `tree`, a git worktree in a folder that is open: only that can be
    /// changed from now on, and what was the work folder can be read. If `tree`
    /// isn't what it was, there is no work folder: that never opens another.
    pub(crate) fn keep_to(&mut self, tree: &Path) {
        // One of an earlier session may be in a folder that isn't open now, and
        // a command can have put a link in its place.
        let open = self.has_folder(tree) && stays(tree);
        self.also.read.extend(self.work_folder().map(|w| w.to_string_lossy().into_owned()));
        self.works_in = open.then(|| tree.into());
        // Its agent can delete its `.git`: then the repository is the one around it.
        if !self.kept_to(tree) {
            self.works_in = None;
        }
    }

    /// Whether `tree` is the work folder.
    pub(crate) fn kept_to(&self, tree: &Path) -> bool {
        self.work_folder().is_some_and(|w| w == tree)
    }

    /// The work dirs of Cube and its agents, as they are now.
    fn session_folders(&self) -> Vec<PathBuf> {
        let Some(session) = &self.session else { return vec![] };
        let real = if WINDOWS { resolved(session) } else { session.clone() };
        let agents = std::fs::read_dir(session.join("agents")).into_iter().flatten().flatten().map(|a| a.path().join("work"));
        std::iter::once(session.join("work")).chain(agents).filter_map(|d| canonical(&d).ok()).filter(|d| d.is_dir() && d.starts_with(&real)).collect()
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
            if matches!(find(now, &path).1, Place::Open { at, write } if at.exists() && (write || kind == "read")) {
                return Ok(vec![]);
            }
        }
        match kind {
            "desktop" if limited(Privilege::Desktop).is_err() => Err("on Windows there is no `desktop`: what uses other apps, services or the clipboard needs `everything`".into()),
            "desktop" => alone(Need::Desktop),
            "everything" => alone(Need::Everything),
            "write" | "read" | "network" | "env" if rest.is_empty() => Err(format!("`{kind}` needs something after it, as in {}", FORMS.iter().find(|f| f.0 == kind).map_or("", |f| f.1))),
            "write" => self.writing(rest, folder).map(|n| vec![n]),
            "read" => Ok(vec![Need::Read(self.reading(rest, folder)?)]),
            "network" => rest.split([' ', ',']).filter(|h| !h.is_empty()).map(|h| Ok(Need::Network(host(h)?))).collect(),
            "env" => rest.split([' ', ',']).filter(|n| !n.is_empty()).map(|n| self.variable(n)).collect(),
            _ => {
                let known: Vec<&str> = FORMS.iter().filter(|f| !WINDOWS || !["network", "desktop"].contains(&f.0)).map(|f| f.1).collect();
                Err(format!("there is no need {text:?}. They are {}", known.join(", ")))
            }
        }
    }

    /// The path as the shell would take it: from `folder`, `~` as home.
    pub(crate) fn path(&self, path: &str, folder: &Path) -> PathBuf {
        let path = Path::new(path);
        let home = ["$HOME", "$env:USERPROFILE", "%USERPROFILE%"].iter().take(if WINDOWS { 3 } else { 1 });
        match (home.fold(path.strip_prefix("~"), |found, h| found.or(path.strip_prefix(h))), &self.places.home) {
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
        // An entry there would be passed on to what is in it.
        if WINDOWS && self.holds_own(&path) {
            return Err(format!("{} has Cube's settings in it, which stay closed: name a folder inside it", path.display()));
        }
        if WINDOWS && elsewhere(&path) {
            return Err(format!("{} is on another computer or a device, which takes `everything`", path.display()));
        }
        if ["/proc", "/dev"].iter().any(|d| path.starts_with(d)) {
            return Err(format!("{} can't be opened by path; `desktop` or `everything` may be what it takes", path.display()));
        }
        Ok(path)
    }

    /// Whether something in `p` is never open.
    fn holds_own(&self, p: &Path) -> bool {
        self.places.closed.iter().any(|c| c.starts_with(p))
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
        // On Windows, a new folder on a disk can be, too.
        let shared = |p: &Path| MAC && TOO_MUCH.iter().any(|t| t.ends_with("tmp") && p == Path::new(t)) || WINDOWS && p.parent().is_none();
        let too_much = |p: &Path| home.is_some_and(|h| h.starts_with(p)) || shared(p) || TOO_MUCH.iter().filter(|t| !t.ends_with("tmp")).any(|t| p == Path::new(t));
        if p.exists() {
            return if too_much(&p) { Err(format!("`write {}` is too much: name a folder inside it", p.display())) } else { Ok(Need::Write(p, false)) };
        }
        // Its folder, or the closest one there is.
        let Some(up) = p.ancestors().skip(1).find(|d| d.is_dir()).map(Path::to_path_buf) else { return Err(format!("there is no disk for {}", p.display())) };
        if !too_much(&up) && !private(&up) {
            return Ok(Need::Write(up, false));
        }
        let first = up.join(p.strip_prefix(&up).ok().and_then(|r| r.iter().next()).unwrap_or_default());
        if (Some(&*up) == home || private(&up) || shared(&up)) && (first != p || path.ends_with('/') || WINDOWS && path.ends_with('\\')) {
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
        same_name(name, "CUBE_API_KEY") || value.to_str().is_some_and(|v| self.keys.iter().any(|k| !k.is_empty() && (v == k || k.len() >= 12 && v.contains(k.as_str()))))
    }

    /// `need`, unless it is open already. Err: it is closed to every command.
    fn left(&self, need: Need, now: &Plan) -> Result<Option<Need>, String> {
        let place = |p: &Path| match find(now, p).1 {
            // One of your own files behind a private folder's path isn't it.
            Place::Open { at, write } if at == p => Some(write),
            _ => None,
        };
        let mut takes = self.takes(&need, None);
        let open = match &need {
            // The session's own.
            Need::Write(p, _) | Need::Read(p) if ["/tmp", "/var/tmp"].iter().any(|t| p == Path::new(t)) => true,
            Need::Write(p, _) => {
                let there = place(p);
                takes.retain(|p| *p == Privilege::Write || there.is_none());
                there == Some(true)
            }
            Need::Read(p) => place(p).is_some(),
            Need::Network(Some(h)) => self.open(Privilege::Network) || crate::proxy::listed(&self.also.hosts, h),
            Need::Network(None) => self.open(Privilege::Network),
            Need::Desktop => self.open(Privilege::Desktop),
            Need::Env(n) => now.env.iter().any(|(k, _)| same_name(k, n)),
            Need::Everything => self.unlimited(),
        };
        if open {
            return Ok(None);
        }
        match takes.iter().find(|p| self.level(**p) == Level::Block) {
            Some(p) => Err(format!("The user set “{}” to Block. Cube denied the request for {}.", label(*p), said(&need))),
            None => Ok(Some(need)),
        }
    }

    /// What it takes, besides what is open, that Cube itself changes or makes
    /// the file at `path` for the model: that file and nothing next to it.
    /// None: it is open. `now`: what a command can do without any needs.
    pub(crate) fn to_change(&self, path: &Path, now: &Plan) -> Result<Option<Need>, String> {
        let p = self.checked(path.into())?;
        if self.places.cube.as_ref() == Some(&p) {
            return Err(format!("{} is Cube itself, which can't be changed", p.display()));
        }
        self.left(Need::Write(p, false), now)
    }

    /// The privileges a need is a matter of. `now`: what a command can do
    /// without it.
    fn takes(&self, n: &Need, now: Option<&Plan>) -> Vec<Privilege> {
        match n {
            // On Windows it can read much that `Privilege::Write` doesn't reach
            // by itself: that takes an entry in the permissions, so a name.
            Need::Write(p, _) if WINDOWS && now.is_some_and(|now| matches!(find(now, p).1, Place::Open { .. })) => vec![Privilege::Write],
            Need::Write(..) => vec![Privilege::Read, Privilege::Write],
            Need::Read(_) => vec![Privilege::Read],
            Need::Network(_) => vec![Privilege::Network],
            Need::Desktop => vec![Privilege::Desktop],
            Need::Env(_) => vec![Privilege::Env],
            Need::Everything => Privilege::ALL.to_vec(),
        }
    }

    /// Which of `needs` (`Access::needs`) take your OK before the command runs.
    /// `now`: what it can do without them.
    pub fn to_ask(&self, mut needs: Vec<Need>, now: Option<&Plan>) -> Vec<Need> {
        needs.retain(|n| !self.unlimited() && self.takes(n, now).iter().any(|p| !self.open(*p)));
        needs
    }

    /// What to ask you before an agent works in `folder`. Err: it can't be asked.
    pub(crate) fn lending(&self, folder: &Path) -> Result<String, String> {
        if let Some(p) = [Privilege::Read, Privilege::Write].into_iter().find(|p| self.level(*p) == Level::Block) {
            return Err(format!("The user set “{}” to Block. The folder {} is outside the work folder.", label(p), folder.display()));
        }
        match self.to_ask(vec![Need::Write(folder.into(), false)], None) {
            needs if needs.is_empty() => Err("it is open already".into()),
            needs => Ok(shown(&needs)),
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
        Some(find(&plan, path).1)
    }

    // ---- the plan -------------------------------------------------------------

    /// What a command with `needs` finds at each path. None: everything, as you
    /// do. `work` is its own folder for temporary files.
    pub fn plan(&self, needs: &[Need], work: &Path) -> Result<Option<Plan>, String> {
        let plan = self.draft(needs, work)?;
        if let Some(plan) = &plan {
            let private = private(&canonical(work).map_err(failed)?);
            make(plan, &private, needs).map_err(failed)?;
            #[cfg(windows)]
            {
                // Once, before a command can have put a link there.
                if let Some(home) = &self.places.home
                    && let Some(to) = private.join(MODULES).parent()
                    && std::fs::create_dir(to).is_ok()
                {
                    let _ = std::fs::copy(home.join(r"AppData\Local\Microsoft\Windows\PowerShell\ModuleAnalysisCache"), private.join(MODULES));
                }
                if plan.rest == Rest::Public && let Some(own) = self.places.closed.iter().find(|c| matches!(find(plan, c).1, Place::Open { .. })) {
                    return Err(format!("every user of this computer can read {}, where Cube's settings and keys are, and so could commands", own.display()));
                }
                self.remember(plan, &private).map_err(failed)?;
            }
        }
        Ok(plan)
    }

    /// The plan, before what it counts on is there.
    fn draft(&self, needs: &[Need], work: &Path) -> Result<Option<Plan>, String> {
        if self.unlimited() || needs.contains(&Need::Everything) {
            return Ok(None);
        }
        if WINDOWS {
            return self.draft_by_permissions(needs, work).map(Some);
        }
        // What is mounted is named without links: that is how it is checked.
        let real_work = work.canonicalize().unwrap_or_else(|_| work.into());
        let private = private(&real_work);
        let home = self.places.home.as_deref();
        let write = self.open(Privilege::Write);
        let project = self.work_folder();
        let git_data = project.as_deref().and_then(git_data);
        let opened = self.opened(needs, project.as_deref())?;
        let desktop = self.open(Privilege::Desktop) || needs.contains(&Need::Desktop);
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
                    Ok(m) if m.is_dir() => d.open(s, real(s.canonicalize().map_err(failed)?, false)),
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
                    d.open(&home.join(p), real(private.join("home").join(p), true));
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
                        d.open(p, real(at.clone(), write));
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
                // No commit has an author without these.
                for p in [".gitconfig", ".config/git"].map(|p| home.join(p)) {
                    if let Ok(at) = p.canonicalize() {
                        d.open(&p, real(at, write));
                    }
                }
            }
        }
        if !MAC {
            d.open(Path::new("/tmp"), real(private.join("tmp"), true));
            d.open(Path::new("/var/tmp"), if all { real(private.join("tmp"), true) } else { Point::Link("/tmp".into()) });
        }
        for (p, write) in &opened {
            if p != Path::new("/") {
                d.uncover(p, *write);
            }
        }
        for p in project.iter().chain(&git_data) {
            d.uncover(p, true);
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

        self.keep(&mut d, needs);
        for w in self.session_folders() {
            d.open(&w, real(&w, true));
        }
        d.open(work, real(real_work, true));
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
        let places: Vec<&PathBuf> = opened.iter().map(|o| &o.0).chain(&project).chain(&git_data).collect();
        plan.held = plan.points.keys().filter(|p| places.iter().any(|o| p.starts_with(o))).cloned().collect();
        plan.env = self.environment(needs, &plan, own_cache.then_some(&cache));
        Ok(Some(plan))
    }

    /// What your settings and `needs` open, and whether to change it.
    fn opened(&self, needs: &[Need], project: Option<&Path>) -> Result<Vec<(PathBuf, bool)>, String> {
        let mut opened: Vec<(PathBuf, bool)> = vec![];
        for (list, write) in [(&self.also.read, false), (&self.also.write, true)] {
            for p in list {
                // One that isn't there now may be a disk that isn't in.
                let named = self.path(p, Path::new("/"));
                let p = self.named(p, Path::new("/"));
                // A link in the work folder may be a command's.
                let ours = project.is_none_or(|w| !named.starts_with(w) || p.starts_with(w));
                if ours && p.exists() && self.checked(p.clone()).is_ok() {
                    opened.push((p, write));
                }
            }
        }
        for n in needs {
            if let Need::Read(p) | Need::Write(p, false) = n
                && !stays(p)
            {
                return Err(format!("{} changed after Cube requested access", p.display()));
            }
            match n {
                Need::Read(p) => opened.push((p.clone(), self.open(Privilege::Write))),
                Need::Write(p, _) => opened.push((p.clone(), true)),
                _ => {}
            }
        }
        Ok(opened)
    }

    /// What stays as it is in a folder that is open: the instructions Cube
    /// follows, unless `needs` name them, and Cube itself.
    fn keep(&self, d: &mut Draft, needs: &[Need]) {
        let asked = |p: &Path| needs.iter().any(|n| matches!(n, Need::Write(w, _) if w == p));
        if !self.open(Privilege::Write) && let Some(folder) = self.works_in.as_ref().and_then(|f| settled(f).pop()) {
            for p in crate::project::files(&folder) {
                if stays(&p) && write_reaches(&d.plan, &p) && !asked(&p) {
                    d.put(p.clone(), real(&p, false));
                }
            }
        }
        if let Some(cube) = self.places.cube.as_ref().filter(|c| write_reaches(&d.plan, c) && stays(c)) {
            d.put(cube.clone(), real(cube, false));
        }
    }

    // ---- the plan on Windows --------------------------------------------------

    /// The plan where nothing can be put in another's place, and each file's
    /// permissions decide. Those that let every user of the computer in do so
    /// for a command, too; your profile lets in only you. What is open there
    /// is named here, and gets an entry for the command.
    fn draft_by_permissions(&self, needs: &[Need], work: &Path) -> Result<Plan, String> {
        let real_work = canonical(work).unwrap_or_else(|_| work.into());
        let private = private(&real_work);
        let write = self.open(Privilege::Write);
        let rest = match (self.open(Privilege::Read), write) {
            (true, true) => Rest::Write,
            (true, false) => Rest::Read,
            // Changing what it can't read isn't possible: it names what it wants to.
            (false, _) => Rest::Public,
        };
        let mut d = Draft { home: self.places.home.as_deref(), plan: Plan { rest, net: Net::On, desktop: rest == Rest::Write, ..Plan::default() } };
        if rest != Rest::Write {
            let project = self.work_folder();
            let git_data = project.as_deref().and_then(git_data);
            let opened = self.opened(needs, project.as_deref())?;
            if let Some(home) = d.home.filter(|_| rest == Rest::Public) {
                let programs = home.join("AppData/Local/Programs");
                // The whole program, wherever in it PATH leads.
                let whole = |p: PathBuf| p.strip_prefix(&programs).ok().and_then(|r| r.iter().next()).map_or(p.clone(), |name| programs.join(name));
                let found = self.path_in(home).into_iter().map(whole).filter(|p| !PRIVATE.iter().chain(&NOT_PROGRAMS).any(|n| *p == home.join(n)));
                let shared = [".gitconfig", ".config/git"].iter().chain(&CACHES).map(|p| home.join(p));
                let all: Vec<PathBuf> = self.kits(home).into_iter().chain(found).chain(shared).filter_map(|p| canonical(&p).ok()).collect();
                for p in all.iter().filter(|p| self.shareable(p) && !all.iter().any(|o| o != *p && p.starts_with(o))) {
                    d.open(p, real(p, write));
                }
            }
            for (p, _) in opened.iter().filter(|(_, write)| !write) {
                d.uncover(p, false);
            }
            for p in project.iter().chain(&git_data) {
                d.uncover(p, true);
            }
            // One in the work folder was left out there, or it wouldn't be named.
            for (p, _) in opened.iter().filter(|(_, write)| *write) {
                d.uncover(p, true);
            }
            self.keep(&mut d, needs);
            let own = self.session_folders().into_iter().chain([real_work, private.clone()]);
            for p in own {
                d.open(&p, real(&p, true));
                d.plan.held.insert(p);
            }
            for s in self.places.closed.iter().filter(|_| rest == Rest::Read) {
                // A command could read it, but Cube doesn't for the model.
                d.put(s.clone(), Point::Shut { dir: true });
            }
            d.plan.held.extend(opened.into_iter().map(|o| o.0).chain(project).chain(git_data));
        }
        let mut plan = d.plan;
        plan.env = self.environment(needs, &plan, (rest != Rest::Write).then_some(&private));
        Ok(plan)
    }

    /// Note the files and folders of yours that `plan` adds entries to, so that
    /// they can be taken off (`restore`): before it does.
    #[cfg(windows)]
    fn remember(&self, plan: &Plan, private: &Path) -> std::io::Result<()> {
        let Some(own) = self.places.closed.first() else { return Ok(()) };
        let known = opened(own);
        let marked = platform::sandbox::marked(plan);
        // Tests run commands, too, and the entries stay.
        #[cfg(test)]
        {
            let yours = Some(own) == Places::here().closed.first() || marked.iter().any(|p| std::env::home_dir().is_some_and(|h| p.starts_with(h)));
            assert!(marked.is_empty() || !yours, "a test would change the permissions of your own files: {marked:?}");
        }
        let marked = marked.into_iter().filter(|p| !p.starts_with(own) && !p.starts_with(private) && !known.iter().any(|k| k == p));
        let new: String = marked.map(|p| format!("{}\n", p.display())).collect();
        if new.is_empty() {
            return Ok(());
        }
        cube_dirs::make_private(own)?;
        // At once: another Cube may be doing the same.
        std::io::Write::write_all(&mut std::fs::OpenOptions::new().create(true).append(true).open(own.join(OPENED))?, new.as_bytes())
    }

    fn net(&self, needs: &[Need]) -> Net {
        let hosts = needs.iter().any(|n| matches!(n, Need::Network(Some(_)))) || !self.also.hosts.is_empty();
        let asks = self.level(Privilege::Network) == Level::Ask && self.ask_host.is_some();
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
        let kits = if WINDOWS { WINDOWS_KITS } else { &KITS };
        for (var, usual, parts) in kits.iter().chain(if MAC { MAC_KITS } else { &[] }).copied() {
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
                (Some(Point::Real { write: false, .. }), false) => real(own.join("changes"), true),
                // None yet: the first one is this session's.
                (None, _) if closed => real(own.join("changes"), true),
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

    /// `cache`: where programs are told to keep theirs, if not in the usual
    /// place. On Windows the folder with all that is private to the session.
    fn environment(&self, needs: &[Need], plan: &Plan, cache: Option<&PathBuf>) -> Vec<(OsString, OsString)> {
        let all = self.open(Privilege::Env);
        let asked = |n: &OsStr| needs.iter().any(|need| matches!(need, Need::Env(e) if same_name(n, e))) || self.also.env.iter().any(|e| same_name(n, e));
        let mut env: BTreeMap<OsString, OsString> = self.places.vars.iter().filter(|(k, v)| {
            let known = |list: &[&str]| list.iter().any(|n| same_name(k, n));
            let usual = known(&VARS) || MAC && known(&MAC_VARS) || WINDOWS && (known(&WINDOWS_VARS) || cache.is_none() && known(&["TEMP", "TMP", "APPDATA", "LOCALAPPDATA"])) || k.to_str().is_some_and(|k| k.starts_with("LC_"));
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
        // Keep read-only Git commands from refreshing the index. A real
        // change to the index matters when the user rewinds.
        env.entry("GIT_OPTIONAL_LOCKS".into()).or_insert_with(|| "0".into());
        if WINDOWS {
            let there = |at: &str| self.places.home.as_ref().map(|h| h.join(at)).filter(|p| p.is_dir());
            for (k, at) in WINDOWS_AT.into_iter().filter(|_| cache.is_some()).filter_map(|(k, at)| Some((k, there(at)?))) {
                env.entry(k.into()).or_insert_with(|| at.into());
            }
            if let Some(private) = cache {
                for (k, at) in [("TEMP", "tmp"), ("TMP", "tmp"), ("APPDATA", "Roaming"), ("LOCALAPPDATA", "Local")] {
                    env.retain(|old, _| !same_name(old, k));
                    env.insert(k.into(), private.join(at).into());
                }
                env.insert("PSModuleAnalysisCachePath".into(), private.join(MODULES).into());
            }
            return env.into_iter().collect();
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

    // ---- what the model is told -----------------------------------------------

    /// What commands can do, for the tool's description. Settings only: what
    /// you allow at a prompt is told with that command's result.
    pub fn facts(&self, work: &Path) -> String {
        let allow = |p| self.levels.get(p) == Level::Allow;
        if self.yolo {
            return crate::tools::yolo_facts();
        }
        if self.levels.all(Level::Allow) {
            return "Can read and write user files anywhere and access the network.".into();
        }
        if WINDOWS {
            return self.facts_on_windows(work);
        }
        let mut own: Vec<String> = self.work_folder().map(|p| p.display().to_string()).into_iter().collect();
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

    fn facts_on_windows(&self, work: &Path) -> String {
        let allow = |p| self.levels.get(p) == Level::Allow;
        let few = if allow(Privilege::Env) { "" } else { " Few environment variables." };
        if allow(Privilege::Read) && allow(Privilege::Write) {
            return format!("Can read and write user files anywhere and access the network.{few}");
        }
        let own: Vec<String> = self.work_folder().map(|p| p.display().to_string()).into_iter().chain([work.display().to_string()]).chain(self.also.write.iter().cloned()).collect();
        let mut s = format!("Can change files in {} and $env:TEMP ({})", own.join(", "), private(work).join("tmp").display());
        if allow(Privilege::Write) {
            s += ", and others that it names in `needs`";
        }
        s += if allow(Privilege::Read) { ". Can read files anywhere." } else { ". Can read those, installed programs and what every user of this computer may; the rest is closed: \"Access is denied\"." };
        if !self.also.read.is_empty() && !allow(Privilege::Read) {
            s += &format!(" Also open to read: {}.", self.also.read.join(", "));
        }
        s + " Has the network, but not Windows' own TLS: for https use git, node or python, as `curl.exe`, Invoke-WebRequest and cargo's downloads fail. No named pipes (Node's `exec`, Python's multiprocessing), clipboard, WMI, WSL, Docker or other apps." + few
    }

    /// `needs` for the tool's schema: only what can be asked for now.
    pub fn needs_help(&self, computer: bool) -> Option<String> {
        let ask = |p| limited(p).is_ok() && self.levels.get(p) == Level::Ask;
        // Where changing them is open, it still takes their names.
        let names = WINDOWS && self.levels.get(Privilege::Write) == Level::Allow && self.levels.get(Privilege::Read) != Level::Allow;
        let offered = FORMS.iter().filter(|(kind, ..)| match *kind {
            "write" => (ask(Privilege::Write) || names) && self.levels.get(Privilege::Read) != Level::Block,
            "everything" => !self.levels.any(Level::Block) && self.levels.any(Level::Ask),
            one => Privilege::ALL.into_iter().any(|p| name(p) == one && ask(p)),
        });
        let list: Vec<String> = offered.map(|(kind, form, what)| {
            let what = if *kind == "desktop" && !computer { "local apps and services" } else { what };
            format!("{form} ({what})")
        }).collect();
        (!list.is_empty()).then(|| format!("List any extra permissions the command needs. Cube asks the user to approve them together. Use one string per permission, choosing from {}.", list.join(", ")))
    }
}

/// The needs: their first word, how they are written, and what for.
const FORMS: [(&str, &str, &str); 6] = [
    ("write", "`write PATH`", "edit a file or create, rename or replace files in a folder"),
    ("read", "`read PATH`", "a file or folder"),
    ("network", "`network HOST`", "`network *` for programs that ignore proxy variables, such as ssh, and for this computer's own services"),
    ("desktop", "`desktop`", if MAC { "AppleScript, opening apps, clipboard, Keychain, Spotlight, SSH agent, Docker" } else { "D-Bus, display, audio, SSH and GPG agents, Docker" }),
    ("env", "`env NAME`", "a variable"),
    ("everything", "`everything`", if WINDOWS { "run outside the sandbox, if the task takes what is closed in it, such as `curl.exe`, or no narrower permission covers it" } else { "run outside the sandbox if no narrower permission covers the task" }),
];

/// A need as the model wrote it, more or less.
fn said(n: &Need) -> String {
    match n {
        Need::Write(p, _) => format!("write {}", p.display()),
        Need::Read(p) => format!("read {}", p.display()),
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
        let whole = crate::tools::visible_path(p);
        match p.file_name() {
            Some(name) if short != whole => format!("{} ({whole})", crate::tools::visible_path(Path::new(name))),
            _ => whole,
        }
    };
    let mut lines: Vec<(&str, Vec<String>)> = vec![];
    for n in needs {
        let (what, item) = match n {
            Need::Write(p, new) => ("Read and change files", if *new { format!("{} (new folder)", path(p)) } else { path(p) }),
            Need::Read(p) => ("Read", path(p)),
            Need::Network(None) => (label(Privilege::Network), "Any address, including your local network and services on this computer".into()),
            Need::Network(Some(h)) => (label(Privilege::Network), h.clone()),
            Need::Desktop => (label(Privilege::Desktop), if MAC { "Apps, clipboard, Keychain, SSH agent and Docker. Apps can run code outside the sandbox." } else { "Apps, D-Bus, display, audio, SSH and GPG agents, Docker and systemd. Services can run code outside the sandbox." }.into()),
            Need::Env(n) => (label(Privilege::Env), n.clone()),
            Need::Everything => ("Full access", "Run outside the sandbox with your permissions, including access to your files, network, apps and environment variables.".into()),
        };
        match lines.iter_mut().find(|l| l.0 == what) {
            Some((_, items)) => items.push(item),
            None => lines.push((what, vec![item])),
        }
    }
    lines.into_iter().map(|(what, items)| format!("{what}: {}", items.join(", "))).collect::<Vec<_>>().join("\n")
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

/// Whether `p`, a Windows path without links, isn't on a disk of this computer.
fn elsewhere(p: &Path) -> bool {
    p.to_string_lossy().starts_with(r"\\")
}

/// The file in Cube's settings folder with what has entries of Cube's in its
/// permissions: a path a line.
#[cfg(windows)]
const OPENED: &str = "opened-to-commands.txt";

/// The files and folders with such entries, as Cube noted them in `own`, its
/// settings folder.
#[cfg(windows)]
pub fn opened(own: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_to_string(own.join(OPENED)).unwrap_or_default().lines().filter(|l| !l.is_empty()).map(Into::into).collect();
    found.sort();
    found.dedup();
    found
}

/// Take the entries off `paths`, and what has none any more out of the note in
/// `own`. What each came to: false, if it isn't there any more. A command that
/// opens one later adds them again.
#[cfg(windows)]
pub fn restore(own: &Path, paths: &[PathBuf], halt: &dyn Fn() -> bool) -> Vec<(PathBuf, Result<bool, String>)> {
    let take_off = |p: &PathBuf| match p.symlink_metadata() {
        Ok(_) => platform::sandbox::close(p, halt).map(|()| true),
        Err(_) if p.ancestors().last().is_some_and(Path::exists) => Ok(false),
        Err(_) => Err(format!("{}: its disk isn't connected", p.display())),
    };
    let done: Vec<_> = paths.iter().map(|p| (p.clone(), take_off(p))).collect();
    let left: String = opened(own).into_iter().filter(|p| !done.iter().any(|(d, r)| d == p && r.is_ok())).map(|p| format!("{}\n", p.display())).collect();
    let note = own.join(OPENED);
    let kept = if left.is_empty() { std::fs::remove_file(&note).or_else(|e| if e.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(e) }) } else { std::fs::write(&note, left) };
    if let Err(e) = kept {
        eprintln!("Could not update {}: {e}", note.display());
    }
    done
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

fn real(at: impl Into<PathBuf>, write: bool) -> Point {
    Point::Real { at: at.into(), write }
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
    let folders: Vec<PathBuf> = if WINDOWS { ["tmp", "Roaming", "Local"].map(|d| own.join(d)).into() } else { PRIVATE.iter().map(|p| own.join("home").join(p)).chain([own.join("tmp")]).collect() };
    for d in folders {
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
/// isn't a folder on the way there goes. One at a time: Cube and its agents
/// share the private folder, and one would find made what it had just missed.
fn place_for(top: &Path, rest: &Path, dir: bool) -> std::io::Result<()> {
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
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
            Point::Real { at, .. } if ["/usr", "/nix", "/gnu"].iter().any(|s| p == Path::new(s)) || p == root => d.open(p, real(at, false)),
            // A worktree's data is somewhere else.
            Point::Real { at, .. } if plan.held.contains(p) && !p.starts_with(root) && at.join("objects").is_dir() => d.open(p, real(at, false)),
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
                _ if matches!(self.plan.point(d), Some((_, Point::Real { .. }))) || self.plan.at(d) == Place::Own => return,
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
        // On Windows it is there anyway.
        if WINDOWS {
            return false;
        }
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
        self.open(&private.join("tmp"), real(private.join("tmp"), true));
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

/// Where a worktree or a submodule in `folder` has its Git data. Its `.git`
/// file came with the project and could name any folder: that one has to name
/// it back.
fn git_data(folder: &Path) -> Option<PathBuf> {
    let entry = folder.join(".git");
    // A command can put anything there: a pipe would never end.
    let line = |p: &Path| {
        let mut text = String::new();
        open_file(p).ok()?.take(8192).read_to_string(&mut text).ok()?;
        Some(text)
    };
    if !std::fs::symlink_metadata(&entry).ok()?.is_file() {
        return None;
    }
    let dir = canonical(&folder.join(line(&entry)?.strip_prefix("gitdir:")?.trim())).ok()?;
    if !dir.join("HEAD").is_file() {
        return None;
    }
    if let Some(back) = line(&dir.join("gitdir")) {
        if canonical(&dir.join(back.trim())).ok()? != entry {
            return None;
        }
        let common = canonical(&dir.join(line(&dir.join("commondir"))?.trim())).ok()?;
        // Where Git puts a worktree's: .git/worktrees/NAME.
        let is = dir.parent()? == common.join("worktrees") && common.join("objects").is_dir() && common.join("HEAD").is_file();
        return is.then_some(common);
    }
    let config = line(&dir.join("config"))?;
    let tree = config.lines().find_map(|l| l.trim().strip_prefix("worktree")?.trim_start().strip_prefix('='))?;
    (canonical(&dir.join(tree.trim())).ok()? == folder).then_some(dir)
}

/// What the user knows a private file by: `/tmp/x` where commands have that of
/// their own, and `~/x` for one in what is home to them.
pub(crate) fn as_yours(p: &Path, private: &Path, home: &Path) -> Option<PathBuf> {
    if let Ok(rest) = p.strip_prefix(private.join("tmp")) {
        return (!MAC && !WINDOWS).then(|| Path::new("/tmp").join(rest));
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
    regular(itself(at, std::fs::OpenOptions::new().read(true), 0)?)
}

#[cfg(unix)]
fn replaced() -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::PermissionDenied, "it was replaced while it was opened")
}

/// What opens at `at`, if that is where it is.
#[cfg(target_os = "linux")]
fn itself(at: &Path, how: &mut std::fs::OpenOptions, flags: i32) -> std::io::Result<std::fs::File> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;
    let file = how.custom_flags(flags | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY).open(at)?;
    if std::fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd()))? == at { Ok(file) } else { Err(replaced()) }
}

/// The same: the system refuses links, but takes a name in other letter case.
#[cfg(target_os = "macos")]
fn itself(at: &Path, how: &mut std::fs::OpenOptions, flags: i32) -> std::io::Result<std::fs::File> {
    use std::os::fd::AsRawFd;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::OpenOptionsExt;
    let file = how.custom_flags(flags | libc::O_NOFOLLOW_ANY | libc::O_NONBLOCK | libc::O_NOCTTY).open(at)?;
    let mut path = [0u8; libc::PATH_MAX as usize];
    // SAFETY: the call writes at most PATH_MAX bytes, and ends them with a zero.
    if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETPATH, path.as_mut_ptr()) } < 0 {
        return Err(std::io::Error::last_os_error());
    }
    let len = path.iter().position(|b| *b == 0).unwrap_or(path.len());
    if path[..len] == *at.as_os_str().as_bytes() || is_a_name_of(at, &file)? { Ok(file) } else { Err(replaced()) }
}

/// Whether `at` is one of several names of `file`, letter case included. The
/// system tells only one of them, whichever was used last. A folder has just
/// one, and lists the names in it as they are.
#[cfg(target_os = "macos")]
fn is_a_name_of(at: &Path, file: &std::fs::File) -> std::io::Result<bool> {
    use std::os::fd::IntoRawFd;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;
    let m = file.metadata()?;
    let (Some(up), Some(name)) = (at.parent(), at.file_name()) else { return Ok(false) };
    if !m.is_file() || m.nlink() < 2 {
        return Ok(false);
    }
    // Read through what was opened: the path may lead elsewhere by now.
    let folder = itself(up, std::fs::OpenOptions::new().read(true), libc::O_DIRECTORY)?;
    if folder.metadata()?.dev() != m.dev() {
        return Ok(false);
    }
    let fd = folder.into_raw_fd();
    // SAFETY: the descriptor is ours alone. The list takes it over, and
    // closes it, unless there is none.
    let list = unsafe { libc::fdopendir(fd) };
    if list.is_null() {
        let e = std::io::Error::last_os_error();
        // SAFETY: still ours, and not used again.
        unsafe { libc::close(fd) };
        return Err(e);
    }
    let mut found = false;
    while !found {
        // SAFETY: the list is open, and an entry is used only until the next
        // is read. Its name ends with a zero.
        let Some(entry) = (unsafe { libc::readdir(list).as_ref() }) else { break };
        let named = unsafe { std::ffi::CStr::from_ptr(entry.d_name.as_ptr()) };
        found = entry.d_ino == m.ino() && named.to_bytes() == name.as_bytes();
    }
    // SAFETY: closed once, and not used again.
    unsafe { libc::closedir(list) };
    Ok(found)
}

/// The same file, to read and to change it in place: so its permissions, its
/// owner and other names it has stay. One that `plan` keeps as it is, under
/// another name, doesn't open.
#[cfg(unix)]
pub(crate) fn open_to_change(at: &Path, plan: Option<&Plan>) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::MetadataExt;
    let file = regular(itself(at, std::fs::OpenOptions::new().read(true).write(true), 0)?)?;
    let m = file.metadata()?;
    let kept = |p: &Path| std::fs::metadata(p).is_ok_and(|k| k.is_file() && (k.dev(), k.ino()) == (m.dev(), m.ino()));
    let shut = plan.into_iter().flat_map(|p| &p.points).any(|(p, point)| match point {
        Point::Real { at: real, write: false } => real != at && kept(real),
        Point::Shut { dir: false } => p != at && kept(p),
        _ => false,
    });
    if shut { Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "it is another name of a file that is closed")) } else { Ok(file) }
}

/// Make the file at `at`, which has no links in it, and the folders on the way
/// that aren't there. Each is made in the one that was opened before it, so a
/// folder that is swapped for a link meanwhile leads nowhere else.
#[cfg(unix)]
pub(crate) fn create_there(at: &Path) -> std::io::Result<std::fs::File> {
    use std::ffi::CString;
    use std::fs::File;
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::ffi::OsStrExt;
    let err = std::io::Error::last_os_error;
    let up = at.ancestors().skip(1).find(|d| d.symlink_metadata().is_ok()).ok_or(std::io::ErrorKind::NotFound)?;
    let names = at.strip_prefix(up).map_err(std::io::Error::other)?;
    let names = names.iter().map(|n| Ok(CString::new(n.as_bytes())?)).collect::<std::io::Result<Vec<_>>>()?;
    let (name, folders) = names.split_last().ok_or(std::io::ErrorKind::InvalidInput)?;
    let mut dir = itself(up, std::fs::OpenOptions::new().read(true), libc::O_DIRECTORY)?;
    let open = |dir: &File, name: &CString, flags: i32| {
        // SAFETY: plain calls with a C string that outlives them, and a
        // descriptor that is ours alone.
        let fd = unsafe { libc::openat(dir.as_raw_fd(), name.as_ptr(), flags | libc::O_NOFOLLOW | libc::O_CLOEXEC, 0o666) };
        if fd < 0 { Err(err()) } else { Ok(unsafe { File::from_raw_fd(fd) }) }
    };
    for f in folders {
        // SAFETY: as above.
        if unsafe { libc::mkdirat(dir.as_raw_fd(), f.as_ptr(), 0o777) } < 0 && err().kind() != std::io::ErrorKind::AlreadyExists {
            return Err(err());
        }
        dir = open(&dir, f, libc::O_RDONLY | libc::O_DIRECTORY)?;
    }
    open(&dir, name, libc::O_RDWR | libc::O_CREAT | libc::O_EXCL)
}

/// The same on Windows, where a path leads to the name a file really has.
#[cfg(windows)]
pub(crate) fn open_to_change(at: &Path, _plan: Option<&Plan>) -> std::io::Result<std::fs::File> {
    regular(platform::sandbox::open_to_change(at)?)
}

#[cfg(windows)]
pub(crate) use platform::sandbox::create_there;

/// The same on Windows.
#[cfg(windows)]
pub fn open_there(at: &Path) -> std::io::Result<std::fs::File> {
    regular(platform::sandbox::open_there(at)?)
}

/// The same: here the system refuses any link on the way.
#[cfg(target_os = "macos")]
pub fn open_there(at: &Path) -> std::io::Result<std::fs::File> {
    regular(itself(at, std::fs::OpenOptions::new().read(true), 0)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_that_cannot_be_read_count_as_block() {
        let parse = |s: &str| crate::config::Config::parse(s.as_bytes()).unwrap();
        let c = parse(r#"{"notify": false, "shell_access": {"write": "allow", "env": "alow", "read": 3, "netwrok": "allow"}, "shell_also": {"read": ["~/data", " "], "hosts": "github.com", "env": [1]}}"#);
        let levels = Privilege::ALL.map(|p| c.shell_access.get(p));
        assert_eq!(levels, [Level::Allow, Level::Block, Level::Ask, Level::Ask, Level::Block]);
        assert_eq!((c.shell_access.notes.len(), c.shell_also.notes.len()), (3, 2));
        assert!(!c.notify, "the other settings stay");
        assert_eq!((c.shell_also.read, c.shell_also.hosts), (vec!["~/data".to_string()], vec![]));
        for all in ["\"allow\"", "null", "[]"] {
            assert!(parse(&format!(r#"{{"shell_access": {all}}}"#)).shell_access.all(Level::Block), "{all}");
        }
        assert!(parse("{}").shell_access.all(Level::Ask));
        let mut l = Levels::default();
        l.set(Privilege::Network, Level::Allow);
        let json = serde_json::to_value(&l).unwrap();
        assert_eq!(json, serde_json::json!({"write": "ask", "read": "ask", "network": "allow", "desktop": "ask", "env": "ask"}));
        assert_eq!(serde_json::from_value::<Levels>(json).unwrap(), l);
    }

    /// Agents of one session share a private folder, and start commands at once.
    #[test]
    fn places_can_be_made_by_several_at_once() {
        let top = crate::testing::Temp::new("cube-places");
        // What is in the way at `a/b`, from a command: nothing, a file, a folder.
        type InTheWay = fn(&Path);
        let in_the_way: [InTheWay; 3] = [|_| {}, |a| std::fs::write(a.join("b"), "x").unwrap(), |a| std::fs::create_dir_all(a.join("b/c")).unwrap()];
        for round in 0..300 {
            let (dir, put) = (round % 2 == 0, in_the_way[round % 3]);
            let _ = std::fs::remove_dir_all(&*top);
            std::fs::create_dir_all(top.join("a")).unwrap();
            put(&top.join("a"));
            let start = std::sync::Barrier::new(8);
            let made: Vec<_> = std::thread::scope(|s| {
                let all: Vec<_> = (0..8).map(|_| s.spawn(|| { start.wait(); place_for(&top, Path::new("a/b"), dir) })).collect();
                all.into_iter().map(|t| t.join().unwrap()).collect()
            });
            assert!(made.iter().all(|m| m.is_ok()), "round {round}: {made:?}");
            let m = std::fs::symlink_metadata(top.join("a/b")).unwrap();
            assert!(if dir { m.is_dir() } else { m.is_file() }, "round {round}");
        }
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
}
