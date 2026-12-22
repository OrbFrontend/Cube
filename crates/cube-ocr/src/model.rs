//! Myna's nets on ONNX Runtime. The readers use ONNX Runtime's contrib Attention op, so another
//! runtime can't load them (lab note 34). On Apple Silicon, ONNX Runtime is linked in; elsewhere
//! it is loaded at run time (like libpipewire), so building needs no system libraries.
//!
//! The weights (4.4 MB: detector, refine net, Latin reader) are fetched once from Hugging Face
//! (Cube's copy of Myna's files) at a pinned revision, checked by SHA-256, and kept in `$XDG_DATA_HOME/cube/myna-1.0.0`
//! (macOS: `~/Library/Application Support/Cube/myna-1.0.0`; `CUBE_MYNA_MODELS` names another folder).

use std::path::PathBuf;
use std::sync::Mutex;

use cube_onnx::Pinned;
use cube_onnx::ort;
use ort::session::Session;
use ort::value::Tensor;

use super::detect;
use super::read::{Batch, Frames, Nets};

/// An unmodified copy of these four files from greasebird/myna-ocr at cb972d4a (Apache-2.0, with
/// its LICENSE, NOTICE and DATA.md), kept so the pinned files can't go away with the upstream repo.
const WEIGHTS: Pinned = Pinned {
    what: "Myna OCR",
    repo: "chartreuse-verte/myna-ocr-min",
    revision: "a617ff88ab0e5c294699a2867f096162ad4d1487",
    files: &[
        ("det.onnx", "2eb4cbd4a7e4bc1b084e5f247663270d04b72d07f2a62f3aa2e175866f5e136a"),
        ("refine.onnx", "e81008881065530d693a0f8961e16ec1bc35b0ead998ca29da1c1499989c90ba"),
        ("rec_topk.onnx", "8b990e7657aa1a582875c0448d237abe002d7fedf6ba07c31eac6f79ecf39f0d"),
        ("meta.json", "675193e9ca3e08cc2c3d546c7c5b97fef8fcc6b5d111e377108865e32b9e352e"),
    ],
};

pub(crate) struct Myna {
    det: Session,
    refine: Session,
    /// The reader, once per thread: its batches are small, and spreading each one over threads
    /// takes longer than reading several at once (lab note 57).
    rec: Vec<Session>,
    chars: Vec<char>,
}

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
    Ok(format!("Myna OCR 1.0.0 on {}", cube_onnx::runtime().unwrap_or_default()))
}

fn load() -> Result<Myna, String> {
    let dir = models_dir()?;
    WEIGHTS.fetch(&dir)?;
    let open = |name: &str| cube_onnx::session(&dir.join(name));
    let (det, refine) = (open("det.onnx")?, open("refine.onnx")?);
    let rec = (0..cube_onnx::threads()).map(|_| cube_onnx::session_on(&dir.join("rec_topk.onnx"), 1)).collect::<Result<_, _>>()?;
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

/// `CUBE_MYNA_MODELS`, else `myna-1.0.0` in Cube's data folder.
fn models_dir() -> Result<PathBuf, String> {
    if let Some(d) = std::env::var_os("CUBE_MYNA_MODELS").filter(|d| !d.is_empty()) {
        return Ok(d.into());
    }
    Ok(cube_onnx::data_dir().join("myna-1.0.0"))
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

    fn read(&mut self, batches: Vec<Batch>) -> Result<Vec<Frames>, String> {
        let n = batches.len();
        // They come narrowest first: each thread takes the widest left, so none starts a long one last.
        let left = Mutex::new(batches.into_iter().enumerate().collect::<Vec<_>>());
        let work = |rec: &mut Session| {
            let mut out = vec![];
            loop {
                let next = left.lock().unwrap_or_else(|e| e.into_inner()).pop();
                let Some((i, batch)) = next else { return Ok(out) };
                out.push((i, read_batch(rec, batch)?));
            }
        };
        let done = std::thread::scope(|scope| {
            let workers: Vec<_> = self.rec.iter_mut().take(n).map(|rec| scope.spawn(|| work(rec))).collect();
            workers.into_iter().map(|w| w.join().expect("OCR reader panicked")).collect::<Result<Vec<_>, String>>()
        })?;
        let mut done: Vec<(usize, Frames)> = done.into_iter().flatten().collect();
        done.sort_by_key(|d| d.0);
        Ok(done.into_iter().map(|d| d.1).collect())
    }

    fn chars(&self) -> &[char] {
        &self.chars
    }
}

fn read_batch(rec: &mut Session, Batch { px, w, widths }: Batch) -> Result<Frames, String> {
    let b = widths.len();
    let x = Tensor::from_array(([b, 1, 32, w], px)).map_err(err)?;
    let wd = Tensor::from_array(([b], widths)).map_err(err)?;
    let out = rec.run(ort::inputs!["x" => x, "widths" => wd]).map_err(err)?;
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
