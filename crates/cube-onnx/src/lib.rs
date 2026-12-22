//! ONNX Runtime for Cube's local models (Myna OCR, Whisper), and their weights.
//!
//! The runtime is set up once per process and shared. On Apple Silicon it is
//! linked in; elsewhere it is loaded at run time (`ORT_DYLIB_PATH`, else the
//! usual places), so building needs no system libraries.
//!
//! Weights come from Hugging Face at a pinned revision, are checked by SHA-256,
//! and are kept in Cube's data folder (`data_dir`).

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

pub use ort;
use ort::environment::Environment;
use ort::session::Session;
use sha2::{Digest, Sha256};

/// The environment, and which ONNX Runtime it runs on.
static ENV: OnceLock<(Environment, String)> = OnceLock::new();

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

/// Which ONNX Runtime Cube runs on, once it has loaded one.
pub fn runtime() -> Option<&'static str> {
    ENV.get().map(|(_, lib)| lib.as_str())
}

/// The shared environment, set up on first use.
pub fn environment() -> Result<&'static Environment, String> {
    // Two models loading at once (OCR and Whisper) must not set it up twice.
    static LOADING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = LOADING.lock().unwrap_or_else(|e| e.into_inner());
    if ENV.get().is_none() {
        let _ = ENV.set(load()?);
    }
    Ok(&ENV.get().expect("set").0)
}

/// ONNX Runtime, linked in (Apple Silicon: pyke's static build).
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn load() -> Result<(Environment, String), String> {
    Ok((ort::init().with_name("cube").build().map_err(err)?, "ONNX Runtime (linked in)".into()))
}

/// ONNX Runtime, loaded: `ORT_DYLIB_PATH`, else the first library `runtime_candidates` names that loads.
#[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
fn load() -> Result<(Environment, String), String> {
    let mut tried = vec![];
    for path in runtime_candidates() {
        match ort::init_from(&path) {
            Ok(b) => return Ok((b.with_name("cube").build().map_err(err)?, path.display().to_string())),
            // A library that isn't there says nothing; one that is (too old, broken) says why.
            Err(ort::LoadDynamicError::Dlopen { .. }) if std::env::var_os("ORT_DYLIB_PATH").is_none() => {}
            Err(e) => tried.push(e.to_string()),
        }
    }
    let why = tried.into_iter().next().map(|t| format!(" ({t})")).unwrap_or_default();
    Err(format!("ONNX Runtime not found{why}: {RUNTIME_HINT}"))
}

#[cfg(target_os = "linux")]
const RUNTIME_HINT: &str = "install ONNX Runtime 1.17 or newer (Debian/Ubuntu: sudo apt install libonnxruntime-dev), put libonnxruntime.so.1 next to cube, or set ORT_DYLIB_PATH to libonnxruntime.so";
#[cfg(all(target_os = "macos", not(target_arch = "aarch64")))]
const RUNTIME_HINT: &str = "install ONNX Runtime 1.17 or newer (brew install onnxruntime), or set ORT_DYLIB_PATH to libonnxruntime.dylib";
#[cfg(windows)]
const RUNTIME_HINT: &str = "put onnxruntime.dll (ONNX Runtime 1.17 or newer, from its GitHub releases) next to cube.exe, or set ORT_DYLIB_PATH to it";

/// `libonnxruntime.so.1` next to cube (release archives ship one), the linker's
/// `libonnxruntime.so(.1)`, then the newest `libonnxruntime.so.1.*` in the usual library folders
/// (Debian ships only versioned names).
#[cfg(target_os = "linux")]
fn runtime_candidates() -> Vec<PathBuf> {
    if let Some(p) = std::env::var_os("ORT_DYLIB_PATH").filter(|p| !p.is_empty()) {
        return vec![p.into()];
    }
    let beside = std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.join("libonnxruntime.so.1")));
    let mut out: Vec<PathBuf> = beside.into_iter().collect();
    out.extend(["libonnxruntime.so".into(), "libonnxruntime.so.1".into()]);
    let mut dirs: Vec<PathBuf> = std::env::var("LD_LIBRARY_PATH").unwrap_or_default().split(':').filter(|d| !d.is_empty()).map(PathBuf::from).collect();
    let arch = format!("{}-linux-gnu", std::env::consts::ARCH);
    for d in ["/usr/local/lib", "/usr/local/lib64", "/usr/lib64", "/usr/lib"] {
        dirs.push(d.into());
    }
    dirs.push(Path::new("/usr/lib").join(&arch));
    dirs.push(Path::new("/lib").join(&arch));
    let mut found: Vec<(Vec<u32>, PathBuf)> = vec![];
    for d in dirs {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if let Some(v) = name.strip_prefix("libonnxruntime.so.")
                && let Ok(ver) = v.split('.').map(str::parse).collect::<Result<Vec<u32>, _>>()
            {
                found.push((ver, e.path()));
            }
        }
    }
    found.sort_by(|a, b| b.0.cmp(&a.0));
    out.extend(found.into_iter().map(|(_, p)| p));
    out
}

/// Intel Macs: the linker's `libonnxruntime.dylib`, then Homebrew's.
#[cfg(all(target_os = "macos", not(target_arch = "aarch64")))]
fn runtime_candidates() -> Vec<PathBuf> {
    if let Some(p) = std::env::var_os("ORT_DYLIB_PATH").filter(|p| !p.is_empty()) {
        return vec![p.into()];
    }
    ["libonnxruntime.dylib", "/usr/local/lib/libonnxruntime.dylib", "/usr/local/opt/onnxruntime/lib/libonnxruntime.dylib"].map(PathBuf::from).to_vec()
}

/// Windows: next to cube.exe, then the DLL search path (Windows 11 ships one,
/// which may be too old: then it says so).
#[cfg(windows)]
fn runtime_candidates() -> Vec<PathBuf> {
    if let Some(p) = std::env::var_os("ORT_DYLIB_PATH").filter(|p| !p.is_empty()) {
        return vec![p.into()];
    }
    let beside = std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.join("onnxruntime.dll")));
    beside.into_iter().chain([PathBuf::from("onnxruntime.dll")]).collect()
}

/// A CPU session for the model at `path`: at most 4 threads, no spinning, and
/// no arena, so what a big input grows doesn't stay in Cube's process.
pub fn session(path: &Path) -> Result<Session, String> {
    session_on(path, threads())
}

/// The threads a model gets: at most 4.
pub fn threads() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get()).min(4)
}

/// `session` with `threads` threads of its own. One that runs next to
/// others like it takes 1.
pub fn session_on(path: &Path, threads: usize) -> Result<Session, String> {
    let env = environment()?;
    let name = path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
    // Some distro builds (Ubuntu's 1.23) print hundreds of "Schema error" lines while a session loads.
    quiet_stderr(|| {
        Session::builder(env)
            .map_err(err)?
            .with_intra_threads(threads)
            .map_err(err)?
            .with_inter_threads(1)
            .map_err(err)?
            .with_intra_op_spinning(false)
            .map_err(err)?
            .with_execution_providers([ort::ep::CPU::default().with_arena_allocator(false).build()])
            .map_err(err)?
            .with_memory_pattern(false)
            .map_err(err)?
            .commit_from_file(path)
            .map_err(|e| format!("{name}: {e}"))
    })
}

/// Hide stderr (fd 2) while `f` runs. Other threads' stderr is hidden for
/// that moment too. One at a time: two models loading at once (OCR and
/// Whisper) would otherwise save each other's /dev/null as the stderr to
/// put back. Put back even if `f` panics.
#[cfg(all(unix, not(all(target_os = "macos", target_arch = "aarch64"))))]
fn quiet_stderr<T>(f: impl FnOnce() -> T) -> T {
    /// fd 2 as it was, put back when dropped.
    struct Restore(i32);
    impl Drop for Restore {
        fn drop(&mut self) {
            // SAFETY: plain fd calls on a descriptor this owns.
            unsafe {
                libc::dup2(self.0, 2);
                libc::close(self.0);
            }
        }
    }
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    // SAFETY: plain fd calls; fd 2 is put back by `Restore`.
    let _restore = unsafe {
        let saved = libc::dup(2);
        let null = libc::open(c"/dev/null".as_ptr(), libc::O_WRONLY | libc::O_CLOEXEC);
        if null >= 0 {
            if saved >= 0 {
                libc::dup2(null, 2);
            }
            libc::close(null);
        }
        (saved >= 0).then_some(Restore(saved))
    };
    f()
}

/// The linked runtime loads quietly, and Cube prints while it does.
#[cfg(any(not(unix), all(target_os = "macos", target_arch = "aarch64")))]
fn quiet_stderr<T>(f: impl FnOnce() -> T) -> T {
    f()
}

/// Where Cube keeps model weights (`cube_dirs::data`).
pub fn data_dir() -> PathBuf {
    cube_dirs::data()
}

/// Model files at a pinned revision of a Hugging Face repo.
pub struct Pinned {
    /// What they are, for messages: "Myna OCR".
    pub what: &'static str,
    pub repo: &'static str,
    pub revision: &'static str,
    /// (path in the repo, SHA-256). Each is kept under its file name alone.
    pub files: &'static [(&'static str, &'static str)],
}

impl Pinned {
    /// Where a file is kept in `dir`.
    pub fn path(dir: &Path, file: &str) -> PathBuf {
        dir.join(file.rsplit('/').next().unwrap_or(file))
    }

    /// Make sure every file is in `dir` and verified: missing or damaged ones are
    /// downloaded (streamed to disk, so a 150 MB weight isn't held in memory).
    pub fn fetch(&self, dir: &Path) -> Result<(), String> {
        self.get(dir, true)
    }

    /// Whether every file is in `dir` and verified, without downloading:
    /// Err names the first that is missing or damaged.
    pub fn verify(&self, dir: &Path) -> Result<(), String> {
        self.get(dir, false)
    }

    fn get(&self, dir: &Path, may_download: bool) -> Result<(), String> {
        for &(file, want) in self.files {
            let path = Self::path(dir, file);
            if sha256_of(&path).is_ok_and(|h| h == want) {
                continue;
            }
            if !may_download {
                return Err(format!("{}'s {file} is missing or damaged in {}", self.what, dir.display()));
            }
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            let url = format!("https://huggingface.co/{}/resolve/{}/{file}", self.repo, self.revision);
            let tmp = part_path(&path);
            let save = || {
                let out = std::fs::File::create(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
                let got = download(&agent(None), &url, &format!("{}'s {file}", self.what), &tmp, out)?;
                if got != want {
                    return Err(format!("{}'s {file} from {url} has SHA-256 {got}, expected {want}", self.what));
                }
                std::fs::rename(&tmp, &path).map_err(|e| format!("{}: {e}", path.display()))
            };
            save().inspect_err(|_| {
                let _ = std::fs::remove_file(&tmp);
            })?;
        }
        Ok(())
    }
}

/// Each Cube process writes its own copy until the hash checks out.
fn part_path(path: &Path) -> PathBuf {
    path.with_added_extension(format!("{}.part", std::process::id()))
}

/// For downloads. `total` ends a request however slowly its answer trickles in.
pub fn agent(total: Option<Duration>) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(30)))
        .timeout_recv_response(Some(Duration::from_secs(60)))
        .timeout_per_read(Some(Duration::from_secs(60)))
        .timeout_global(total)
        .build()
        .into()
}

/// Stream `url` (`what`, for messages) into `out`, the file at `path`,
/// returning its SHA-256.
pub fn download(http: &ureq::Agent, url: &str, what: &str, path: &Path, mut out: std::fs::File) -> Result<String, String> {
    let failed = |e: &dyn std::fmt::Display| format!("downloading {what}: {e}");
    let mut resp = http.get(url).call().map_err(|e| failed(&e))?;
    let mut reader = resp.body_mut().with_config().limit(1 << 30).reader();
    let mut hash = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = reader.read(&mut buf).map_err(|e| failed(&e))?;
        if n == 0 {
            return Ok(hex(&hash.finalize()));
        }
        hash.update(&buf[..n]);
        out.write_all(&buf[..n]).map_err(|e| format!("{}: {e}", path.display()))?;
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A file's SHA-256, read in pieces.
fn sha256_of(path: &Path) -> std::io::Result<String> {
    let mut f = std::fs::File::open(path)?;
    let mut hash = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            return Ok(hex(&hash.finalize()));
        }
        hash.update(&buf[..n]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_of_a_file() {
        let dir = std::env::temp_dir().join(format!("cube-onnx-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("abc");
        std::fs::write(&path, b"abc").unwrap();
        assert_eq!(sha256_of(&path).unwrap(), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn part_name_keeps_the_file_name_and_pid() {
        let pid = std::process::id();
        assert_eq!(part_path(Path::new("/m/det.onnx")), PathBuf::from(format!("/m/det.onnx.{pid}.part")));
    }

    #[test]
    fn files_are_kept_under_their_names() {
        assert_eq!(Pinned::path(Path::new("/m"), "onnx/encoder_model_int8.onnx"), Path::new("/m/encoder_model_int8.onnx"));
        assert_eq!(Pinned::path(Path::new("/m"), "det.onnx"), Path::new("/m/det.onnx"));
    }
}
