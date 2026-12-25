//! ONNX Runtime for Cube's local models (Myna OCR, Whisper), and their weights.
//!
//! The runtime is set up once per process and shared. On Apple Silicon it is
//! linked in; elsewhere it is loaded at run time (`ORT_DYLIB_PATH`, else the
//! usual places), so building needs no system libraries.
//!
//! Weights come from Hugging Face at a pinned revision, are checked by SHA-256,
//! and are kept in Cube's data folder (`data_dir`).

use std::io::{Read, Seek, SeekFrom, Write};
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
    cube_http::public()
        .timeout_connect(Some(Duration::from_secs(30)))
        .timeout_recv_response(Some(Duration::from_secs(60)))
        .timeout_per_read(Some(Duration::from_secs(60)))
        .timeout_global(total)
        .build()
        .into()
}

/// How often a download is tried without getting anywhere, waiting 1, 2 and 4 s.
const TRIES: u32 = 4;
/// Getting this much further starts the count again.
const PROGRESS: u64 = 1 << 20;

/// Stream `url` (`what`, for messages) into `out`, the empty file at `path`,
/// returning its SHA-256. A dropped connection or a busy host is tried again,
/// carrying on from what is there (opensky 49b7f5b, f08d3d6).
pub fn download(http: &ureq::Agent, url: &str, what: &str, path: &Path, out: std::fs::File) -> Result<String, String> {
    let mut part = Part { out, hash: Sha256::new(), len: 0 };
    let (mut tries, mut from) = (0, 0);
    loop {
        let e = match part.fetch(http, url) {
            Ok(()) => return Ok(hex(&part.hash.finalize())),
            Err(Failed::Disk(e)) => return Err(format!("{}: {e}", path.display())),
            Err(Failed::Net(e)) => e,
        };
        if part.len >= from + PROGRESS {
            (tries, from) = (0, part.len);
        }
        tries += 1;
        if tries >= TRIES || !passing(&e) {
            return Err(format!("downloading {what}: {e}"));
        }
        std::thread::sleep(Duration::from_secs(1 << (tries - 1)));
    }
}

/// Whether trying again may help. Not once the time for all of it is up.
fn passing(e: &ureq::Error) -> bool {
    use ureq::Error as E;
    match e {
        E::StatusCode(s) => matches!(s, 408 | 429 | 500..),
        E::Timeout(t) => !matches!(t, ureq::Timeout::Global),
        E::Io(_) | E::ConnectionFailed | E::HostNotFound | E::Protocol(_) => true,
        _ => false,
    }
}

enum Failed {
    Net(ureq::Error),
    Disk(std::io::Error),
}

/// A file as far as it is downloaded.
struct Part {
    out: std::fs::File,
    hash: Sha256,
    len: u64,
}

impl Part {
    /// Get what is missing, or everything where the server can't carry on.
    fn fetch(&mut self, http: &ureq::Agent, url: &str) -> Result<(), Failed> {
        // Compressed on the way, a range would count other bytes.
        let whole = || http.get(url).header("Accept-Encoding", "identity");
        let mut req = whole();
        if self.len > 0 {
            req = req.header("Range", format!("bytes={}-", self.len));
        }
        let mut resp = match req.call() {
            // The range starts past the end: what is there can't be right.
            Err(ureq::Error::StatusCode(416)) if self.len > 0 => {
                self.restart().map_err(Failed::Disk)?;
                whole().call()
            }
            r => r,
        }
        .map_err(Failed::Net)?;
        let goes_on = resp.status() == 206
            && resp.headers().get("Content-Range").and_then(|v| v.to_str().ok()).is_some_and(|r| r.starts_with(&format!("bytes {}-", self.len)));
        if self.len > 0 && !goes_on {
            self.restart().map_err(Failed::Disk)?;
            if resp.status() == 206 {
                resp = whole().call().map_err(Failed::Net)?;
            }
        }
        let mut reader = resp.body_mut().with_config().limit(1 << 30).reader();
        let mut buf = vec![0u8; 1 << 16];
        loop {
            let n = reader.read(&mut buf).map_err(|e| Failed::Net(e.into()))?;
            if n == 0 {
                return Ok(());
            }
            self.out.write_all(&buf[..n]).map_err(Failed::Disk)?;
            self.hash.update(&buf[..n]);
            self.len += n as u64;
        }
    }

    fn restart(&mut self) -> std::io::Result<()> {
        self.out.set_len(0)?;
        self.out.seek(SeekFrom::Start(0))?;
        (self.hash, self.len) = (Sha256::new(), 0);
        Ok(())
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

    /// Each answer to the next request in turn; what each asked for as its range.
    fn serve(answers: Vec<String>) -> (String, std::thread::JoinHandle<Vec<Option<String>>>) {
        use std::io::{BufRead, BufReader};
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let url = format!("http://{}/file", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let mut asked = vec![];
            for answer in answers {
                let mut c = BufReader::new(listener.accept().unwrap().0);
                let head: Vec<String> = c.by_ref().lines().map(Result::unwrap).take_while(|l| !l.is_empty()).collect();
                asked.push(head.iter().find_map(|l| l.to_lowercase().strip_prefix("range: ").map(String::from)));
                c.get_mut().write_all(answer.as_bytes()).unwrap();
            }
            asked
        });
        (url, server)
    }

    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn a_dropped_download_carries_on() {
        let dir = std::env::temp_dir().join(format!("cube-onnx-resume-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let get = |name: &str, answers: Vec<String>| {
            let path = dir.join(name);
            let (url, server) = serve(answers);
            let http: ureq::Agent = cube_http::to(&url).timeout_per_read(Some(Duration::from_secs(5))).build().into();
            let got = download(&http, &url, "a file", &path, std::fs::File::create(&path).unwrap());
            (got, std::fs::read_to_string(&path).unwrap(), server.join().unwrap())
        };
        let abc = || Ok("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".to_string());
        let cut = "HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\na".to_string();
        let rest = "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 1-2/3\r\nContent-Length: 2\r\nConnection: close\r\n\r\nbc";
        assert_eq!(get("resumed", vec![cut.clone(), rest.into()]), (abc(), "abc".into(), vec![None, Some("bytes=1-".into())]));
        // A server without ranges sends all of it again.
        let all = "HTTP/1.1 200 OK\r\nContent-Length: 3\r\nConnection: close\r\n\r\nabc".to_string();
        assert_eq!(get("whole", vec![cut, all.clone()]).0, abc());
        let busy = "HTTP/1.1 503 Busy\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string();
        assert_eq!(get("busy", vec![busy, all]).0, abc());
        // Asking again won't bring it back.
        let gone = "HTTP/1.1 404 Gone\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string();
        assert!(get("gone", vec![gone]).0.unwrap_err().contains("404"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Over the network (by hand): a host behind a redirect carries on too.
    #[test]
    #[ignore]
    fn live_resume() {
        let url = "https://huggingface.co/openai/whisper-tiny/resolve/main/vocab.json";
        let http = agent(None);
        let path = std::env::temp_dir().join(format!("cube-onnx-live-{}", std::process::id()));
        let get = |part: &mut Part| part.fetch(&http, url).map_err(|_| "failed").unwrap();
        let new = || Part { out: std::fs::File::create(&path).unwrap(), hash: Sha256::new(), len: 0 };
        let mut whole = new();
        get(&mut whole);
        let bytes = std::fs::read(&path).unwrap();
        let mut part = new();
        part.out.write_all(&bytes[..1000]).unwrap();
        part.hash.update(&bytes[..1000]);
        part.len = 1000;
        get(&mut part);
        assert_eq!((part.len, hex(&part.hash.finalize())), (whole.len, hex(&whole.hash.finalize())));
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        let _ = std::fs::remove_file(&path);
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
