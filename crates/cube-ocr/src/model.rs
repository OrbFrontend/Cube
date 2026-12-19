//! Myna's nets on ONNX Runtime. The readers use ONNX Runtime's contrib Attention op, so another
//! runtime can't load them (lab note 34). On Apple Silicon, ONNX Runtime is linked in; elsewhere
//! it is loaded at run time (like libpipewire), so building needs no system libraries.
//!
//! The weights (4.4 MB: detector, refine net, Latin reader) are fetched once from Hugging Face
//! (Cube's copy of Myna's files) at a pinned revision, checked by SHA-256, and kept in `$XDG_DATA_HOME/cube/myna-1.0.0`
//! (macOS: `~/Library/Application Support/Cube/myna-1.0.0`; `CUBE_MYNA_MODELS` names another folder).

use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use ort::environment::Environment;
use ort::session::Session;
use ort::value::Tensor;

use super::detect;
use super::read::{Frames, Nets};

/// An unmodified copy of these four files from greasebird/myna-ocr at cb972d4a (Apache-2.0, with
/// its LICENSE, NOTICE and DATA.md), kept so the pinned files can't go away with the upstream repo.
const REPO: &str = "chartreuse-verte/myna-ocr-min";
const REVISION: &str = "a617ff88ab0e5c294699a2867f096162ad4d1487";
const FILES: [(&str, &str); 4] = [
    ("det.onnx", "2eb4cbd4a7e4bc1b084e5f247663270d04b72d07f2a62f3aa2e175866f5e136a"),
    ("refine.onnx", "e81008881065530d693a0f8961e16ec1bc35b0ead998ca29da1c1499989c90ba"),
    ("rec_topk.onnx", "8b990e7657aa1a582875c0448d237abe002d7fedf6ba07c31eac6f79ecf39f0d"),
    ("meta.json", "675193e9ca3e08cc2c3d546c7c5b97fef8fcc6b5d111e377108865e32b9e352e"),
];
#[cfg(target_os = "linux")]
const RUNTIME_HINT: &str = "install ONNX Runtime 1.17 or newer (Debian/Ubuntu: sudo apt install libonnxruntime-dev), or set ORT_DYLIB_PATH to libonnxruntime.so";
#[cfg(all(target_os = "macos", not(target_arch = "aarch64")))]
const RUNTIME_HINT: &str = "install ONNX Runtime 1.17 or newer (brew install onnxruntime), or set ORT_DYLIB_PATH to libonnxruntime.dylib";

pub(crate) struct Myna {
    det: Session,
    refine: Session,
    rec: Session,
    chars: Vec<char>,
}

/// The environment, and which ONNX Runtime it runs on.
static ENV: OnceLock<(Environment, String)> = OnceLock::new();
static MYNA: Mutex<Loaded> = Mutex::new(Loaded::No);
/// How long a failed load is reported again before the next try: every look calls in, and a
/// download that hangs would hold each one for up to two minutes.
const RETRY: std::time::Duration = std::time::Duration::from_secs(300);

enum Loaded {
    No,
    Yes(Myna),
    Failed(String, std::time::Instant),
}

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

/// Run `f` with the nets, loading them (and fetching the weights) on first use.
pub(crate) fn with<T>(f: impl FnOnce(&mut Myna) -> Result<T, String>) -> Result<T, String> {
    use_nets(false, f)
}

/// `retry`: try a failed load again now rather than after `RETRY`.
fn use_nets<T>(retry: bool, f: impl FnOnce(&mut Myna) -> Result<T, String>) -> Result<T, String> {
    let mut g = MYNA.lock().unwrap_or_else(|e| e.into_inner());
    if let Loaded::Failed(e, at) = &*g
        && !retry
        && at.elapsed() < RETRY
    {
        return Err(e.clone());
    }
    if !matches!(*g, Loaded::Yes(_)) {
        *g = match load() {
            Ok(m) => Loaded::Yes(m),
            Err(e) => Loaded::Failed(e, std::time::Instant::now()),
        };
    }
    match &mut *g {
        Loaded::Yes(m) => f(m),
        Loaded::Failed(e, _) => Err(e.clone()),
        Loaded::No => unreachable!("just loaded"),
    }
}

/// Load everything now (again, if it failed before); describes what was loaded.
pub(crate) fn prepare() -> Result<String, String> {
    use_nets(true, |_| Ok(()))?;
    let lib = ENV.get().map(|(_, p)| p.as_str()).unwrap_or_default();
    Ok(format!("Myna OCR 1.0.0 on {lib}"))
}

fn load() -> Result<Myna, String> {
    let env = environment()?;
    let dir = models()?;
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(4);
    let open = |name: &str| -> Result<Session, String> {
        Session::builder(env)
            .map_err(err)?
            .with_intra_threads(threads)
            .map_err(err)?
            .with_inter_threads(1)
            .map_err(err)?
            .with_intra_op_spinning(false)
            .map_err(err)?
            // No arena: what a big page's detector pass grows would otherwise stay in Cube's process.
            .with_execution_providers([ort::ep::CPU::default().with_arena_allocator(false).build()])
            .map_err(err)?
            .with_memory_pattern(false)
            .map_err(err)?
            .commit_from_file(dir.join(name))
            .map_err(|e| format!("{name}: {e}"))
    };
    // Some distro builds (Ubuntu's 1.23) print hundreds of "Schema error" lines while the first session loads.
    let (det, refine, rec) = quiet_stderr(|| Ok::<_, String>((open("det.onnx")?, open("refine.onnx")?, open("rec_topk.onnx")?)))?;
    let meta: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join("meta.json")).map_err(err)?).map_err(err)?;
    let vocab = match &meta["vocab"] {
        serde_json::Value::String(s) => serde_json::from_str(s).map_err(err)?,
        v => v.clone(),
    };
    let chars = vocab["chars"]
        .as_array()
        .ok_or("meta.json: no vocab")?
        .iter()
        .map(|c| c.as_str().and_then(|s| s.chars().next()).unwrap_or('\u{fffd}'))
        .collect();
    Ok(Myna { det, refine, rec, chars })
}

/// Hide stderr (fd 2) while `f` runs. Other threads' stderr is hidden for that moment too.
fn quiet_stderr<T>(f: impl FnOnce() -> T) -> T {
    // SAFETY: plain fd calls; fd 2 is restored before returning.
    unsafe {
        let saved = libc::dup(2);
        let null = libc::open(c"/dev/null".as_ptr(), libc::O_WRONLY | libc::O_CLOEXEC);
        if saved >= 0 && null >= 0 {
            libc::dup2(null, 2);
        }
        let r = f();
        if saved >= 0 {
            libc::dup2(saved, 2);
            libc::close(saved);
        }
        if null >= 0 {
            libc::close(null);
        }
        r
    }
}

/// ONNX Runtime, linked in (Apple Silicon: pyke's static build).
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn environment() -> Result<&'static Environment, String> {
    if let Some((env, _)) = ENV.get() {
        return Ok(env);
    }
    let env = ort::init().with_name("cube").build().map_err(err)?;
    let _ = ENV.set((env, "ONNX Runtime (linked in)".into()));
    Ok(&ENV.get().expect("set").0)
}

/// ONNX Runtime, loaded once: `ORT_DYLIB_PATH`, else the first library `runtime_candidates` names that loads.
#[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
fn environment() -> Result<&'static Environment, String> {
    if let Some((env, _)) = ENV.get() {
        return Ok(env);
    }
    let mut tried = vec![];
    for path in runtime_candidates() {
        match ort::init_from(&path) {
            Ok(b) => {
                let env = b.with_name("cube").build().map_err(err)?;
                let _ = ENV.set((env, path.display().to_string()));
                return Ok(&ENV.get().expect("set").0);
            }
            // A library that isn't there says nothing; one that is (too old, broken) says why.
            Err(ort::LoadDynamicError::Dlopen { .. }) if std::env::var_os("ORT_DYLIB_PATH").is_none() => {}
            Err(e) => tried.push(e.to_string()),
        }
    }
    let why = tried.into_iter().next().map(|t| format!(" ({t})")).unwrap_or_default();
    Err(format!("ONNX Runtime not found{why}: {RUNTIME_HINT}"))
}

/// The linker's `libonnxruntime.so(.1)`, then the newest `libonnxruntime.so.1.*` in the usual
/// library folders (Debian ships only versioned names).
#[cfg(target_os = "linux")]
fn runtime_candidates() -> Vec<PathBuf> {
    use std::path::Path;
    if let Some(p) = std::env::var_os("ORT_DYLIB_PATH").filter(|p| !p.is_empty()) {
        return vec![p.into()];
    }
    let mut out: Vec<PathBuf> = vec!["libonnxruntime.so".into(), "libonnxruntime.so.1".into()];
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

fn models_dir() -> Result<PathBuf, String> {
    if let Some(d) = std::env::var_os("CUBE_MYNA_MODELS").filter(|d| !d.is_empty()) {
        return Ok(d.into());
    }
    let home = std::env::var_os("HOME").filter(|h| !h.is_empty()).map(PathBuf::from);
    if cfg!(target_os = "macos") {
        // Beside Cube's settings (cube-cli config::dir).
        return Ok(home.ok_or("no HOME")?.join("Library/Application Support/Cube/myna-1.0.0"));
    }
    let data = std::env::var_os("XDG_DATA_HOME")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .or_else(|| home.map(|h| h.join(".local/share")))
        .ok_or("no HOME or XDG_DATA_HOME")?;
    Ok(data.join("cube/myna-1.0.0"))
}

fn sha256(bytes: &[u8]) -> String {
    aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, bytes).as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

/// The weights folder, every file present and verified; missing or damaged files are fetched.
fn models() -> Result<PathBuf, String> {
    let dir = models_dir()?;
    for (name, want) in FILES {
        let path = dir.join(name);
        if std::fs::read(&path).is_ok_and(|b| sha256(&b) == want) {
            continue;
        }
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let url = format!("https://huggingface.co/{REPO}/resolve/{REVISION}/{name}");
        let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(std::time::Duration::from_secs(120))).build().into();
        let bytes = agent
            .get(&url)
            .call()
            .map_err(|e| format!("downloading Myna OCR's {name}: {e}"))?
            .body_mut()
            .with_config()
            .limit(64 << 20)
            .read_to_vec()
            .map_err(|e| format!("downloading Myna OCR's {name}: {e}"))?;
        let got = sha256(&bytes);
        if got != want {
            return Err(format!("Myna OCR's {name} from {url} has SHA-256 {got}, expected {want}"));
        }
        let tmp = path.with_extension("part");
        std::fs::write(&tmp, &bytes).and_then(|_| std::fs::rename(&tmp, &path)).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(dir)
}

impl detect::Net for Myna {
    fn detect(&mut self, ink: Vec<f32>, h: usize, w: usize) -> Result<(Vec<f32>, usize, usize), String> {
        let x = Tensor::from_array(([1usize, 1, h, w], ink)).map_err(err)?;
        let out = self.det.run(ort::inputs!["x" => x]).map_err(err)?;
        let (shape, data) = out["out"].try_extract_tensor::<f32>().map_err(err)?;
        if shape.len() != 4 {
            return Err(format!("det.onnx gave shape {shape:?}"));
        }
        Ok((data.to_vec(), shape[2] as usize, shape[3] as usize))
    }
}

impl Nets for Myna {
    fn refine(&mut self, x: Vec<f32>, b: usize, w: usize, widths: Vec<i64>) -> Result<Vec<[f32; 2]>, String> {
        let x = Tensor::from_array(([b, 1, 48, w], x)).map_err(err)?;
        let wd = Tensor::from_array(([b], widths)).map_err(err)?;
        let out = self.refine.run(ort::inputs!["x" => x, "w" => wd]).map_err(err)?;
        let (_, data) = out["out"].try_extract_tensor::<f32>().map_err(err)?;
        Ok(data.chunks(2).map(|p| [p[0], p[1]]).collect())
    }

    fn read(&mut self, x: Vec<f32>, b: usize, w: usize, widths: Vec<i64>) -> Result<Frames, String> {
        let x = Tensor::from_array(([b, 1, 32, w], x)).map_err(err)?;
        let wd = Tensor::from_array(([b], widths)).map_err(err)?;
        let out = self.rec.run(ort::inputs!["x" => x, "widths" => wd]).map_err(err)?;
        let (shape, ids) = out["ids"].try_extract_tensor::<i64>().map_err(err)?;
        let (_, conf) = out["conf"].try_extract_tensor::<f32>().map_err(err)?;
        let (_, lengths) = out["lengths"].try_extract_tensor::<i64>().map_err(err)?;
        let t = shape.get(1).copied().unwrap_or(0) as usize;
        let lines = (0..b)
            .map(|k| {
                let n = (lengths.get(k).copied().unwrap_or(0).max(0) as usize).min(t);
                (0..n).map(|f| (ids[k * t + f], conf[k * t + f])).collect()
            })
            .collect();
        Ok((lines, t))
    }

    fn chars(&self) -> &[char] {
        &self.chars
    }
}
