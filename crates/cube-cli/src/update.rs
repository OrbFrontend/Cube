//! Updates from GitHub releases: `cube update`, and a check when the TUI or
//! `cube ambient` starts (Settings › Updates), after which the TUI says so
//! on its main screen and `/update` there opens the new release's own screen.
//!
//! The release workflow (.github/workflows/release.yml) attaches one archive
//! per desktop and their SHA256SUMS. Cube downloads its own archive, checks it
//! against SHA256SUMS and puts the new `cube`, and the ONNX Runtime library if
//! one sits beside it, in place of the old ones. The TUI then restarts into
//! the new one (`restart`); any other running Cube keeps its version until its
//! next start. Builds from source have no release version and never update.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use cube_onnx::{agent, download};

/// The repository releases come from: the one the release was built in.
const REPO: &str = match option_env!("CUBE_REPO") {
    Some(r) => r,
    None => "OrbFrontend/Cube",
};

/// The ONNX Runtime library the archive carries beside `cube`, if any.
#[cfg(target_os = "linux")]
const LIBRARY: Option<&str> = Some("libonnxruntime.so.1");
#[cfg(windows)]
const LIBRARY: Option<&str> = Some("onnxruntime.dll");
#[cfg(target_os = "macos")]
const LIBRARY: Option<&str> = None;

const EXE: &str = if cfg!(windows) { "cube.exe" } else { "cube" };

/// This build's release tag, as `cube --version` prints it.
pub fn version() -> &'static str {
    option_env!("CUBE_VERSION").unwrap_or("dev")
}

/// The numbers in a release tag: "v1.2.3" is [1, 2, 3], and "v1.2" the
/// same as "v1.2.0"; build metadata ("+build1") is left out. None for
/// anything else (a build from source, a pre-release).
fn numbers(tag: &str) -> Option<Vec<u64>> {
    let tag = tag.strip_prefix('v').unwrap_or(tag);
    let tag = tag.split_once('+').map_or(tag, |(t, _)| t);
    let mut n: Vec<u64> = tag.split('.').map(|n| n.parse().ok()).collect::<Option<_>>()?;
    while n.len() > 1 && n.last() == Some(&0) {
        n.pop();
    }
    Some(n)
}

/// Whether `latest` is a newer release than `current`.
fn newer(latest: &str, current: &str) -> bool {
    matches!((numbers(latest), numbers(current)), (Some(l), Some(c)) if l > c)
}

/// What the release workflow names this desktop's archive.
fn asset_name(tag: &str) -> String {
    let os = if cfg!(target_os = "macos") { "macos" } else if cfg!(windows) { "windows" } else { "linux" };
    let arch = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        a => a,
    };
    let ext = if cfg!(windows) { "zip" } else { "tar.gz" };
    format!("cube-{tag}-{os}-{arch}.{ext}")
}

/// A release that is ready to install: its archive for this desktop and the
/// checksums are uploaded.
pub struct Release {
    pub tag: String,
    /// What the release page says about it.
    pub notes: String,
    archive: String,
    archive_url: String,
    sums_url: String,
}

/// For asking GitHub, and for a download (archives are tens of MB).
const ASK: Duration = Duration::from_secs(60);
const DOWNLOAD: Duration = Duration::from_secs(30 * 60);

/// Text from elsewhere (release notes, tar's errors) without carriage
/// returns or other control characters for the terminal.
fn printable(s: &str) -> String {
    s.chars().filter(|&c| c == '\n' || !c.is_control()).collect()
}

/// The latest release's tag, and the release if its files for this desktop
/// are all there: the workflow attaches them some minutes after the release
/// is published.
fn latest(http: &ureq::Agent) -> Result<(String, Option<Release>), String> {
    let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let json: serde_json::Value = http
        .get(&url)
        .header("Accept", "application/vnd.github+json")
        .call()
        .and_then(|mut r| r.body_mut().read_json())
        .map_err(|e| format!("couldn’t reach GitHub: {e}"))?;
    let tag = json["tag_name"].as_str().ok_or("GitHub’s answer has no release tag")?.to_string();
    let notes = printable(json["body"].as_str().unwrap_or_default());
    let archive = asset_name(&tag);
    let url_of = |name: &str| {
        json["assets"].as_array()?.iter().find(|a| a["name"] == name && a["state"] == "uploaded")?["browser_download_url"].as_str().map(String::from)
    };
    let ready = match (url_of(&archive), url_of("SHA256SUMS")) {
        (Some(archive_url), Some(sums_url)) => Some(Release { tag: tag.clone(), notes, archive, archive_url, sums_url }),
        _ => None,
    };
    Ok((tag, ready))
}

/// The checksum SHA256SUMS gives for `name`.
fn checksum_for(sums: &str, name: &str) -> Option<String> {
    sums.lines().find_map(|l| {
        let (hash, file) = l.split_once(char::is_whitespace)?;
        (file.trim_start().trim_start_matches('*') == name).then(|| hash.to_ascii_lowercase())
    })
}

/// Unpack with the system's tar: bsdtar on macOS and Windows (which reads
/// zip too), GNU tar on Linux, which finds the gzip itself.
fn unpack(archive: &Path, into: &Path) -> Result<(), String> {
    let tar = if cfg!(windows) {
        // Windows' own, not another one first on PATH (Git's can't read zip).
        let root = std::env::var_os("SystemRoot").map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from);
        root.join(r"System32\tar.exe")
    } else {
        PathBuf::from("tar")
    };
    let out = Command::new(&tar)
        .args([Path::new("-xf"), archive, Path::new("-C"), into])
        .output()
        .map_err(|e| format!("running {}: {e}", tar.display()))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!("unpacking {}: {}", archive.display(), printable(String::from_utf8_lossy(&out.stderr).trim())))
    }
}

/// One update at a time, across Cubes, in a scratch folder of Cube's own (in
/// the data folder, open to this user only). What an update that was stopped
/// left there goes when the next one starts, and this one's when it ends.
struct Lock {
    file: std::fs::File,
    scratch: PathBuf,
}

impl Lock {
    fn take() -> Result<Self, String> {
        let base = cube_dirs::data();
        let io = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
        std::fs::create_dir_all(&base).map_err(|e| io(&base, e))?;
        let path = base.join("update.lock");
        let file = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(&path).map_err(|e| io(&path, e))?;
        file.try_lock().map_err(|_| "another Cube is updating right now".to_string())?;
        let lock = Self { file, scratch: base.join("update") };
        let Self { scratch, .. } = &lock;
        if scratch.exists() {
            std::fs::remove_dir_all(scratch).map_err(|e| io(scratch, e))?;
        }
        cube_dirs::make_private(scratch).map_err(|e| io(scratch, e))?;
        Ok(lock)
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.scratch);
        // Closing isn't enough while a process is being started: it has the
        // file open too until it runs its program.
        let _ = self.file.unlock();
    }
}

/// A new file written beside the one it replaces, so putting it in place is
/// a rename on one disk.
struct Staged {
    target: PathBuf,
    part: PathBuf,
}

impl Drop for Staged {
    /// Gone once it is in place; otherwise not left behind.
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.part);
    }
}

fn stage(target: &Path, new: &Path) -> Result<Staged, String> {
    let name = target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let part = target.with_file_name(format!("{name}.{}.part", std::process::id()));
    let io = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
    // Written afresh, never through a file (or link) already there.
    let _ = std::fs::remove_file(&part);
    let mut out = std::fs::File::create_new(&part).map_err(|e| io(&part, e))?;
    let staged = Staged { target: target.to_path_buf(), part };
    std::io::copy(&mut std::fs::File::open(new).map_err(|e| io(new, e))?, &mut out).map_err(|e| io(&staged.part, e))?;
    // Else a power cut soon after could leave an empty program under its name.
    out.sync_all().map_err(|e| io(&staged.part, e))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        out.set_permissions(std::fs::Permissions::from_mode(0o755)).map_err(|e| io(&staged.part, e))?;
    }
    Ok(staged)
}

/// Where the file being replaced is kept until every new one is in place:
/// `NAME.old`, else (one still in use) `NAME.PID.old`.
fn aside(target: &Path) -> PathBuf {
    let name = target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let old = target.with_file_name(format!("{name}.old"));
    if std::fs::remove_file(&old).is_err() && old.exists() {
        return target.with_file_name(format!("{name}.{}.old", std::process::id()));
    }
    old
}

/// Keep the file being replaced, to put back if a later step fails. Windows
/// can't write over a running program or a loaded library but can rename
/// one, so there it moves aside (and is removed on a later start, `tidy`).
/// Elsewhere it is linked, so the rename over it leaves no moment without a
/// cube; on a disk that can't link, there's nothing to put back.
fn keep(target: &Path) -> Result<Option<PathBuf>, String> {
    if !target.exists() {
        return Ok(None);
    }
    let old = aside(target);
    if cfg!(windows) {
        std::fs::rename(target, &old).map_err(|e| format!("{}: {e}", target.display()))?;
        Ok(Some(old))
    } else {
        Ok(std::fs::hard_link(target, &old).ok().map(|_| old))
    }
}

/// Put every staged file in place, or, if one can't be, put back the ones before it.
fn commit(staged: Vec<Staged>) -> Result<(), String> {
    let mut kept: Vec<(PathBuf, &PathBuf)> = vec![];
    let placed = staged.iter().try_for_each(|s| {
        kept.extend(keep(&s.target)?.map(|old| (old, &s.target)));
        std::fs::rename(&s.part, &s.target).map_err(|e| format!("{}: {e}", s.target.display()))
    });
    if placed.is_err() {
        kept.iter().rev().for_each(|(old, target)| _ = std::fs::rename(old, target));
    } else if !cfg!(windows) {
        // Windows keeps the old ones until they're no longer running (`tidy`).
        kept.iter().for_each(|(old, _)| _ = std::fs::remove_file(old));
    }
    placed
}

/// Remove the old files an update kept beside cube (`keep`): those still in
/// use by a Cube that hasn't quit stay until the next time.
fn tidy() {
    let Ok(exe) = cube_dirs::exe() else { return };
    let (Some(dir), Some(exe)) = (exe.parent(), exe.file_name()) else { return };
    let names: Vec<String> = [Some(exe.to_string_lossy().into_owned()), LIBRARY.map(String::from)].into_iter().flatten().collect();
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let old: Vec<PathBuf> = entries.flatten().filter(|e| kept_by_update(&e.file_name().to_string_lossy(), &names)).map(|e| e.path()).collect();
    // Not while another Cube's update may still need them to put back.
    if !old.is_empty()
        && let Ok(_lock) = Lock::take()
    {
        old.iter().for_each(|o| _ = std::fs::remove_file(o));
    }
}

/// Whether `file` is what `keep` named: `NAME.old` or `NAME.PID.old`.
fn kept_by_update(file: &str, names: &[String]) -> bool {
    names.iter().any(|n| {
        let mid = file.strip_prefix(n.as_str()).and_then(|rest| rest.strip_suffix(".old"));
        mid.is_some_and(|mid| mid.is_empty() || mid.strip_prefix('.').is_some_and(|pid| !pid.is_empty() && pid.bytes().all(|b| b.is_ascii_digit())))
    })
}

/// The release `exe` says it is, if it says.
fn version_of(exe: &Path) -> Option<String> {
    let out = Command::new(exe).arg("--version").output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    text.trim().strip_prefix("cube ").map(String::from)
}

impl Release {
    /// Download, check and install it, in place of the cube that's running:
    /// where that is. Nothing to do if another Cube already did.
    pub fn install(&self) -> Result<PathBuf, String> {
        install(&agent(Some(DOWNLOAD)), self)
    }

    /// Said where there's no screen to offer it on.
    pub fn available(&self) -> String {
        format!("Update available: {} → {}. To update, run: cube update", version(), self.tag)
    }

    /// One to show, that goes nowhere.
    #[cfg(test)]
    pub fn sample(tag: &str, notes: &str) -> Self {
        Self { tag: tag.into(), notes: notes.into(), archive: asset_name(tag), archive_url: String::new(), sums_url: String::new() }
    }
}

/// Whether `exe` is part of a Mac app: its signature covers every file in it,
/// so changing one breaks the app. Its own updates bring the new cube.
fn in_an_app(exe: &Path) -> bool {
    cfg!(target_os = "macos") && in_a_bundle(exe)
}

fn in_a_bundle(exe: &Path) -> bool {
    exe.ancestors().any(|d| d.ends_with("Contents") && d.parent().and_then(Path::extension).is_some_and(|e| e.eq_ignore_ascii_case("app")))
}

/// Download, check and install `r`, returning the cube it replaced.
fn install(http: &ureq::Agent, r: &Release) -> Result<PathBuf, String> {
    let target = cube_dirs::exe()?;
    if in_an_app(&target) {
        return Err(PART_OF_AN_APP.into());
    }
    let dir = target.parent().ok_or_else(|| format!("{} has no folder", target.display()))?.to_path_buf();
    let lock = Lock::take()?;
    // Another Cube may have installed this one, or a newer one, since this one started.
    if let Some(there) = version_of(&target)
        && numbers(&there).is_some()
        && !newer(&r.tag, &there)
    {
        return Ok(target);
    }
    let sums = http
        .get(&r.sums_url)
        .call()
        .and_then(|mut b| b.body_mut().read_to_string())
        .map_err(|e| format!("downloading {}: {e}", r.sums_url))?;
    let want = checksum_for(&sums, &r.archive).ok_or_else(|| format!("the release’s SHA256SUMS doesn’t list {}", r.archive))?;
    let archive = lock.scratch.join(&r.archive);
    let file = std::fs::File::create_new(&archive).map_err(|e| format!("{}: {e}", archive.display()))?;
    let got = download(http, &r.archive_url, &r.archive_url, &archive, file)?;
    if got != want {
        return Err(format!("{} has SHA-256 {got}, but the release lists {want}", r.archive));
    }
    let unpacked = lock.scratch.join("unpacked");
    std::fs::create_dir(&unpacked).map_err(|e| format!("{}: {e}", unpacked.display()))?;
    unpack(&archive, &unpacked)?;
    // The archive holds one folder, cube-TAG-NAME.
    let top = unpacked.join(r.archive.trim_end_matches(".tar.gz").trim_end_matches(".zip"));
    let exe = top.join(EXE);
    if !exe.is_file() {
        return Err(format!("{} has no {EXE} in it", r.archive));
    }
    // The cube itself, whatever it's called; the library only where the
    // archive's was kept beside it: one from the system (or Homebrew) stays the system's.
    let mut staged = vec![];
    if let Some(lib) = LIBRARY
        && dir.join(lib).exists()
    {
        if !top.join(lib).is_file() {
            return Err(format!("{} has no {lib} to go with the new cube", r.archive));
        }
        staged.push(stage(&dir.join(lib), &top.join(lib))?);
    }
    staged.push(stage(&target, &exe)?);
    commit(staged)?;
    Ok(target)
}

const PART_OF_AN_APP: &str = "This cube is part of an app. Update the app instead.";

/// Tells a restarted Cube the version it was updated from.
const UPDATED_FROM: &str = "CUBE_UPDATED_FROM";

/// Whether this Cube was just started by an update (`restart`).
pub fn just_updated() -> bool {
    std::env::var(UPDATED_FROM).is_ok_and(|from| newer(version(), &from))
}

/// Run the new cube in this one's place, with the terminal's own `stderr`.
/// `terminal`: the app this one runs in, for macOS. Comes back only if that failed.
#[cfg(unix)]
pub fn restart(exe: &Path, args: &[String], stderr: Stdio, terminal: Option<i32>) -> std::io::Error {
    use std::os::unix::process::CommandExt;
    let mut c = Command::new(exe);
    // The same process goes on as the new cube: the shell notices nothing.
    #[cfg(target_os = "macos")]
    if let Some(pid) = terminal {
        c.env(platform::session::TERMINAL, pid.to_string());
    }
    #[cfg(not(target_os = "macos"))]
    let _ = terminal;
    c.args(args).env(UPDATED_FROM, version()).stderr(stderr).exec()
}

/// Windows can't replace a running program: this one waits for the new cube
/// and ends as it does, so the shell doesn't take the console back meanwhile.
#[cfg(windows)]
pub fn restart(_: &Path, args: &[String], stderr: Stdio, _: Option<i32>) -> std::io::Error {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetConsoleCtrlHandler(handler: extern "system" fn(u32) -> i32, add: i32) -> i32;
    }
    /// Ctrl+C and Ctrl+Break are for the new cube.
    extern "system" fn ignore(event: u32) -> i32 {
        const CTRL_BREAK: u32 = 1;
        (event <= CTRL_BREAK) as i32
    }
    unsafe { SetConsoleCtrlHandler(ignore, 1) };
    // Still the path this one was started from, which the new cube has now.
    let ran = std::env::current_exe().and_then(|exe| Command::new(exe).args(args).env(UPDATED_FROM, version()).stderr(stderr).status());
    match ran {
        Ok(status) => std::process::exit(status.code().unwrap_or(1)),
        Err(e) => e,
    }
}

/// `cube update [--check]`: install the latest release now, or only say
/// whether there is one.
pub fn command(check_only: bool) -> Result<(), String> {
    let current = version();
    if numbers(current).is_none() {
        return Err("Cube was built from source. To update it, run: git pull && cargo install --path crates/cube-cli".into());
    }
    if in_an_app(&cube_dirs::exe()?) {
        return Err(PART_OF_AN_APP.into());
    }
    tidy();
    let (tag, ready) = latest(&agent(Some(ASK)))?;
    if numbers(&tag).is_none() {
        return Err(format!("Can't tell if {tag} is newer than {current}."));
    }
    if !newer(&tag, current) {
        println!("Cube is up to date ({current}).");
        return Ok(());
    }
    let Some(r) = ready else {
        println!("Cube {tag} isn't ready to download yet. Try again in a few minutes.");
        return Ok(());
    };
    if check_only {
        println!("{}", r.available());
        return Ok(());
    }
    println!("Updating to {}…", r.tag);
    r.install().map_err(|e| format!("Update failed: {e}"))?;
    println!("Updated to {}. If Cube is open, restart it.", r.tag);
    Ok(())
}

/// Ask GitHub once, in the background, whether there is a newer release
/// ready to install, when Settings › Check for updates is on. One that is arrives on
/// the receiver; a check that fails (offline) goes to the log only.
pub fn check() -> mpsc::Receiver<Release> {
    let (tx, rx) = mpsc::channel();
    if numbers(version()).is_none() || cube_dirs::exe().is_ok_and(|exe| in_an_app(&exe)) || !cube_core::config::Config::load().check_updates {
        return rx;
    }
    std::thread::spawn(move || {
        tidy();
        match latest(&agent(Some(ASK))) {
            Ok((_, Some(r))) if newer(&r.tag, version()) => _ = tx.send(r),
            Ok(_) => {}
            Err(e) => eprintln!("update check: {e}"),
        }
    });
    rx
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_release_tags() {
        assert!(newer("v1.0.2", "v1.0.1"));
        assert!(newer("v1.10.0", "v1.9.9"), "by number, not text");
        assert!(newer("v2.0", "v1.9.9"));
        assert!(!newer("v1.0.1", "v1.0.1"));
        assert!(!newer("v1.0.0", "v1.0.1"));
        assert!(!newer("v1.1.0", "dev"), "a build from source never updates");
        assert!(!newer("v1.1.0", "dev-abc1234"));
        assert!(!newer("v1.1.0-rc1", "v1.0.0"), "pre-releases aren't offered");
        assert!(!newer("v1.0.0", "v1.0") && !newer("v1.0", "v1.0.0"), "the same release");
        assert!(newer("v1.0.1+build2", "v1.0.0") && !newer("v1.0.0+build2", "v1.0.0"));
    }

    #[test]
    fn knows_a_cube_inside_a_mac_app() {
        assert!(in_a_bundle(Path::new("/Applications/Chat.app/Contents/MacOS/cube")));
        assert!(in_a_bundle(Path::new("/Applications/Chat.app/Contents/Resources/bin/cube")));
        assert!(!in_a_bundle(Path::new("/Users/z/.cargo/bin/cube")));
        assert!(!in_a_bundle(Path::new("/Users/z/my.app/cube")));
    }

    #[test]
    fn reads_sha256sums() {
        let sums = "aa11  cube-v1.0.1-linux-arm64.tar.gz\nBB22 *cube-v1.0.1-macos-arm64.tar.gz\n";
        assert_eq!(checksum_for(sums, "cube-v1.0.1-linux-arm64.tar.gz").as_deref(), Some("aa11"));
        assert_eq!(checksum_for(sums, "cube-v1.0.1-macos-arm64.tar.gz").as_deref(), Some("bb22"));
        assert_eq!(checksum_for(sums, "cube-v1.0.1-linux").as_deref(), None);
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("cube-{name}-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn left(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        v.sort();
        v
    }

    #[test]
    fn replaces_files_in_place() {
        let dir = scratch("replace");
        for (name, text) in [("cube", "old"), ("lib", "old lib"), ("new", "new"), ("new lib", "new lib")] {
            std::fs::write(dir.join(name), text).unwrap();
        }
        let staged = vec![stage(&dir.join("lib"), &dir.join("new lib")).unwrap(), stage(&dir.join("cube"), &dir.join("new")).unwrap()];
        commit(staged).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("cube")).unwrap(), "new");
        assert_eq!(std::fs::read_to_string(dir.join("lib")).unwrap(), "new lib");
        let mut want = vec!["cube", "lib", "new", "new lib"];
        if cfg!(windows) {
            want.extend(["cube.old", "lib.old"]);
        }
        want.sort();
        assert_eq!(left(&dir), want, "nothing staged is left");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// One that can't go in place puts back the ones before it.
    #[cfg(unix)]
    #[test]
    fn puts_back_what_it_replaced() {
        let dir = scratch("rollback");
        std::fs::write(dir.join("lib"), "old lib").unwrap();
        std::fs::write(dir.join("new"), "new").unwrap();
        // A folder with something in it: no file can be renamed over it.
        std::fs::create_dir_all(dir.join("cube/inside")).unwrap();
        let staged = vec![stage(&dir.join("lib"), &dir.join("new")).unwrap(), stage(&dir.join("cube"), &dir.join("new")).unwrap()];
        assert!(commit(staged).is_err());
        assert_eq!(std::fs::read_to_string(dir.join("lib")).unwrap(), "old lib");
        assert_eq!(left(&dir), ["cube", "lib", "new"]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
