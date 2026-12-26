//! Speech to text with Whisper's ONNX export (onnx-community/whisper-small,
//! int8), decoded greedily. A port of Orb's recognizer
//! (backend/inference/local_models/whisper): the same log-mel front end, the
//! same token rules, the same budget.

use std::collections::HashMap;
use std::path::Path;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use cube_onnx::{Pinned, ort};
use ort::session::{RunOptions, Session};
use ort::value::{DynValue, Tensor};
use realfft::RealFftPlanner;
use serde_json::Value;

/// whisper-small, int8: 250 MB, fetched on first use.
pub const WEIGHTS: Pinned = Pinned {
    what: "Whisper",
    repo: "onnx-community/whisper-small",
    revision: "36050c46d777d46dc4b5f43f6d90574fc38f8732",
    files: &[
        ("onnx/encoder_model_int8.onnx", "2601c9eb2d345c5916d4576d36f663a7c96589740fb2273828c48c3fc2c7db75"),
        ("onnx/decoder_model_merged_int8.onnx", "ec07c3cbb64172c39791e26ee870a65ac22b458c36722bfe2776b3dbf741e0c9"),
        ("vocab.json", "50d6a919f0a0601d56a04eb583c780d18553aa388254ba3158eb6a00f13e2c1a"),
        ("config.json", "457854d452f17661e197d74aee12b8e74fb75ba30ebfaa7426d0d61ea1e08a18"),
        ("generation_config.json", "f538b28220c6a6d6f1af1458d4141cacb4ef4963df3de98a19490440c412ddf0"),
    ],
};

/// Where the weights are kept: `CUBE_WHISPER_MODELS`, else `whisper-small` in Cube's data folder.
pub fn models_dir() -> Result<std::path::PathBuf, String> {
    if let Some(d) = std::env::var_os("CUBE_WHISPER_MODELS").filter(|d| !d.is_empty()) {
        return Ok(d.into());
    }
    Ok(cube_onnx::data_dir().join("whisper-small"))
}

/// Whether all of `WEIGHTS` is in `dir` (`fetch` verifies them).
pub fn downloaded(dir: &Path) -> bool {
    WEIGHTS.files.iter().all(|(file, _)| Pinned::path(dir, file).exists())
}

pub const SAMPLE_RATE: usize = 16_000;
/// Longest clip one pass reads: Whisper's window. `in_parts` reads longer ones.
const MAX_SECONDS: usize = 30;

const N_FFT: usize = 400;
const HOP_LENGTH: usize = 160;
const CHUNK_SAMPLES: usize = MAX_SECONDS * SAMPLE_RATE;
const N_FRAMES: usize = CHUNK_SAMPLES / HOP_LENGTH;
const TOKENS_PER_SECOND: usize = 16;
const TOKEN_SLACK: usize = 16;

/// System languages ("pt-BR", "nb_NO.UTF-8") as Whisper codes.
fn own_languages(locales: impl IntoIterator<Item = String>) -> Vec<String> {
    let code = |l: String| {
        let base = l.split(['-', '_', '.', '@']).next().unwrap_or("").to_lowercase();
        match base.as_str() {
            "nb" => "no".into(),
            "fil" => "tl".into(),
            "iw" => "he".into(),
            "jv" => "jw".into(),
            _ => base,
        }
    };
    locales.into_iter().map(code).filter(|c| !matches!(c.as_str(), "" | "c" | "posix")).collect()
}

/// What to add to a language's score. Whisper easily takes a short request
/// for another language ("Abre Chrome" for Polish), so this computer's own
/// count ten times as much, and English three times, since most apps have
/// English names. On a computer that is only in English, that would drown out
/// every other language (opensky b56f7e4).
fn likelier(code: &str, own: &[String]) -> f32 {
    let weight: f32 = match code {
        _ if own.iter().all(|o| o == "en") => 1.0,
        "en" => 3.0,
        _ if own.iter().any(|o| o == code) => 10.0,
        _ => 1.0,
    };
    weight.ln()
}

/// Slaney filters from 0 to 8 kHz, one row of nonzero (bin, weight) pairs per band.
fn mel_filters(n_mels: usize) -> Vec<Vec<(usize, f64)>> {
    let hz_per_mel = 200.0 / 3.0;
    let min_log_mel = 1000.0 / hz_per_mel;
    let logstep = 6.4_f64.ln() / 27.0;
    let nyquist = SAMPLE_RATE as f64 / 2.0;
    let max_mel = min_log_mel + (nyquist / 1000.0).ln() / logstep;
    let step = max_mel / (n_mels + 1) as f64;
    let points: Vec<_> = (0..n_mels + 2)
        .map(|i| {
            let mel = i as f64 * step;
            if mel >= min_log_mel {
                1000.0 * (logstep * (mel - min_log_mel)).exp()
            } else {
                hz_per_mel * mel
            }
        })
        .collect();

    let mut filters = Vec::with_capacity(n_mels);
    for band in points.windows(3) {
        let mut row = Vec::new();
        for bin in 0..=N_FFT / 2 {
            let hz = (bin * SAMPLE_RATE) as f64 / N_FFT as f64;
            let down = (hz - band[0]) / (band[1] - band[0]);
            let up = (band[2] - hz) / (band[2] - band[1]);
            let weight = down.min(up).max(0.0) * (2.0 / (band[2] - band[0]));
            if weight > 0.0 {
                row.push((bin, weight));
            }
        }
        filters.push(row);
    }
    filters
}

/// Whisper's log-mel features for a fixed 30 s window: `n_mels` rows of 3000 frames, row-major.
pub fn log_mel(audio: &[f32], n_mels: usize) -> Vec<f32> {
    let pad = N_FFT / 2;
    let mut padded = vec![0.0; CHUNK_SAMPLES + 2 * pad];
    for (dst, &sample) in padded[pad..pad + CHUNK_SAMPLES].iter_mut().zip(audio) {
        *dst = f64::from(sample);
    }
    let last = pad + CHUNK_SAMPLES - 1;
    for i in 1..=pad {
        padded[pad - i] = padded[pad + i];
        padded[last + i] = padded[last - i];
    }

    let window: Vec<_> = (0..N_FFT)
        .map(|i| 0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / N_FFT as f64).cos())
        .collect();
    let filters = mel_filters(n_mels);
    let fft = RealFftPlanner::<f64>::new().plan_fft_forward(N_FFT);
    let mut block = fft.make_input_vec();
    let mut spectrum = fft.make_output_vec();
    let mut scratch = fft.make_scratch_vec();
    let mut power = [0.0; N_FFT / 2 + 1];
    let mut spec = vec![0.0; n_mels * N_FRAMES];
    let mut peak = f64::NEG_INFINITY;
    for frame in 0..N_FRAMES {
        for i in 0..N_FFT {
            block[i] = padded[frame * HOP_LENGTH + i] * window[i];
        }
        fft.process_with_scratch(&mut block, &mut spectrum, &mut scratch)
            .expect("buffers match the FFT plan");
        for (p, bin) in power.iter_mut().zip(&spectrum) {
            *p = bin.norm_sqr();
        }
        for (m, row) in filters.iter().enumerate() {
            let mel: f64 = row.iter().map(|&(bin, weight)| weight * power[bin]).sum();
            let value = mel.max(1e-10).log10();
            spec[m * N_FRAMES + frame] = value;
            peak = peak.max(value);
        }
    }
    spec.into_iter().map(|x| ((x.max(peak - 8.0) + 4.0) / 4.0) as f32).collect()
}

/// GPT-2's printable characters back to their original bytes.
fn byte_decoder() -> HashMap<char, u8> {
    let mut shifted = 256;
    (0..=255u8)
        .map(|byte| {
            let ch = match byte {
                b'!'..=b'~' | 0xa1..=0xac | 0xae..=0xff => char::from(byte),
                _ => {
                    let ch = char::from_u32(shifted).unwrap();
                    shifted += 1;
                    ch
                }
            };
            (ch, byte)
        })
        .collect()
}

#[derive(Clone, Debug, PartialEq)]
pub struct Transcript {
    pub text: String,
    /// False when generation hit its budget instead of ending the transcript.
    pub complete: bool,
    /// The language it was read as (a Whisper code), if anything was said.
    pub language: Option<String>,
}

/// Where the parts of a recording end that Whisper can read, the last one at
/// its end. Each cut is in the quietest moment of the 10 s before the limit,
/// between two words if there is a gap. A recording that goes on keeps the
/// cuts it had.
fn cuts(audio: &[f32]) -> Vec<usize> {
    /// The gap to look for, and how finely.
    const GAP: usize = SAMPLE_RATE / 5;
    const STEP: usize = SAMPLE_RATE / 50;
    let mut out = vec![];
    let mut start = 0;
    while audio.len() - start > CHUNK_SAMPLES {
        let last = &audio[start + CHUNK_SAMPLES * 2 / 3..start + CHUNK_SAMPLES];
        let loudness = |at: usize| last[at..at + GAP].iter().map(|s| s * s).sum::<f32>();
        let quietest = (0..=last.len() - GAP).step_by(STEP).min_by(|&a, &b| loudness(a).total_cmp(&loudness(b)));
        start += CHUNK_SAMPLES * 2 / 3 + quietest.unwrap_or(0) + GAP / 2;
        out.push(start);
    }
    out.push(audio.len());
    out
}

/// Parts of a recording already read: where each is in it, and what it says.
pub type Read = Vec<(std::ops::Range<usize>, Transcript)>;

/// Read a recording of any length with `read` (`Whisper::transcribe`), in
/// parts it can take. Without a `language`, the first part's counts for all:
/// a few words at the end are easily taken for another one. `done` keeps the
/// parts for when the same recording is read again after it went on.
pub fn in_parts(
    audio: &[f32],
    language: Option<&str>,
    done: &mut Read,
    mut read: impl FnMut(&[f32], Option<&str>) -> Result<Transcript, String>,
) -> Result<Transcript, String> {
    let mut all = Transcript { text: String::new(), complete: true, language: language.map(Into::into) };
    let mut start = 0;
    for end in cuts(audio) {
        let part = start..end;
        let heard = match done.iter().find(|(p, _)| *p == part) {
            Some((_, t)) => t.clone(),
            None => {
                let t = read(&audio[part.clone()], all.language.as_deref())?;
                // The last part may still grow.
                if end < audio.len() {
                    done.push((part, t.clone()));
                }
                t
            }
        };
        if !all.text.is_empty() && !heard.text.is_empty() {
            all.text.push(' ');
        }
        all.text += &heard.text;
        all.complete &= heard.complete;
        all.language = all.language.or(heard.language);
        start = end;
    }
    Ok(all)
}

/// Ends a `transcribe` on another thread, before or while it runs.
#[derive(Default)]
pub struct Cancel {
    cancelled: AtomicBool,
    /// Made once a run needs it: ONNX Runtime is loaded by then.
    options: OnceLock<RunOptions>,
}

impl Cancel {
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        if let Some(o) = self.options.get() {
            let _ = o.terminate();
        }
    }

    pub fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    /// The options to run with. Either this sees that it was cancelled, or
    /// `cancel` sees the options.
    fn options(&self) -> Result<&RunOptions, String> {
        if self.options.get().is_none() {
            let _ = self.options.set(RunOptions::new().map_err(err)?);
        }
        if self.cancelled() {
            return Err("cancelled".into());
        }
        Ok(self.options.get().expect("set above"))
    }
}

/// The loaded model: encoder and decoder sessions, vocabulary, and the config values decoding needs.
pub struct Whisper {
    encoder: Session,
    decoder: Session,
    n_mels: usize,
    heads: usize,
    head_dim: usize,
    vocab: Vec<Vec<u8>>,
    allowed: Vec<f32>,
    opening: Vec<f32>,
    languages: Vec<(String, usize)>,
    start: usize,
    eos: usize,
    transcribe_id: usize,
    no_timestamps: usize,
    max_length: usize,
}

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn read_json(path: &Path) -> Result<Value, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", path.display()))
}

fn number(value: &Value, name: &str) -> Result<usize, String> {
    value.as_u64().and_then(|i| usize::try_from(i).ok()).ok_or_else(|| format!("Whisper: missing or invalid {name}"))
}

impl Whisper {
    /// Load the five Whisper files kept in `dir` under their file names.
    pub fn load(dir: &Path) -> Result<Self, String> {
        let config = read_json(&Pinned::path(dir, "config.json"))?;
        let generation = read_json(&Pinned::path(dir, "generation_config.json"))?;
        let tokens = read_json(&Pinned::path(dir, "vocab.json"))?;
        let heads = number(&config["decoder_attention_heads"], "decoder_attention_heads")?;
        let head_dim = number(&config["d_model"], "d_model")?.checked_div(heads).ok_or("Whisper: zero decoder heads")?;
        let max_length = match generation["max_length"].as_u64() {
            None | Some(0) => number(&config["max_target_positions"], "max_target_positions")?,
            _ => number(&generation["max_length"], "max_length")?,
        };
        let size = number(&config["vocab_size"], "vocab_size")?;
        let token_id = |value: &Value, name: &str| {
            let id = number(value, name)?;
            if id >= size {
                return Err(format!("Whisper: {name} token {id} outside vocabulary"));
            }
            Ok(id)
        };

        let bytes = byte_decoder();
        let mut vocab = vec![Vec::new(); size];
        let mut allowed = vec![f32::NEG_INFINITY; size];
        for (token, index) in tokens.as_object().ok_or("vocab.json: expected a token map")? {
            let id = token_id(index, token)?;
            vocab[id] = token.chars().filter_map(|c| bytes.get(&c).copied()).collect();
            allowed[id] = 0.0;
        }
        let suppress = |mask: &mut [f32], key: &str| -> Result<(), String> {
            if !generation[key].is_null() {
                for index in generation[key].as_array().ok_or_else(|| format!("Whisper: invalid {key}"))? {
                    mask[token_id(index, key)?] = f32::NEG_INFINITY;
                }
            }
            Ok(())
        };
        suppress(&mut allowed, "suppress_tokens")?;
        let mut opening = allowed.clone();
        suppress(&mut opening, "begin_suppress_tokens")?;

        let mut languages = Vec::new();
        for (token, index) in generation["lang_to_id"].as_object().ok_or("Whisper: missing lang_to_id")? {
            languages.push((token.trim_matches(['<', '|', '>']).to_owned(), token_id(index, token)?));
        }
        let no_timestamps = token_id(&generation["no_timestamps_token_id"], "no_timestamps_token_id")?;
        if no_timestamps == 0 || languages.is_empty() {
            return Err("Whisper: missing no-speech or language tokens".into());
        }
        Ok(Self {
            encoder: cube_onnx::session(&Pinned::path(dir, "onnx/encoder_model_int8.onnx"))?,
            decoder: cube_onnx::session(&Pinned::path(dir, "onnx/decoder_model_merged_int8.onnx"))?,
            n_mels: number(&config["num_mel_bins"], "num_mel_bins")?,
            heads,
            head_dim,
            vocab,
            allowed,
            opening,
            languages,
            start: token_id(&generation["decoder_start_token_id"], "decoder_start_token_id")?,
            eos: token_id(&generation["eos_token_id"], "eos_token_id")?,
            transcribe_id: token_id(&generation["task_to_id"]["transcribe"], "transcribe")?,
            no_timestamps,
            max_length,
        })
    }

    /// Logits for the last token, keeping the keys and values for the next step.
    fn decode(
        &mut self,
        hidden: &DynValue,
        ids: &[usize],
        past: &mut HashMap<String, DynValue>,
        cached: bool,
        cancel: &Cancel,
    ) -> Result<Vec<f32>, String> {
        if !cached {
            past.clear();
        }
        let tokens: Vec<_> = ids.iter().map(|&id| id as i64).collect();
        let input = Tensor::from_array(([1, ids.len()], tokens)).map_err(err)?;
        let mut feed = ort::inputs!["input_ids" => input, "encoder_hidden_states" => hidden];
        for spec in self.decoder.inputs() {
            let name = spec.name();
            if name == "use_cache_branch" {
                let branch = Tensor::from_array(([1], vec![cached])).map_err(err)?;
                feed.push(("use_cache_branch".into(), branch.into()));
            } else if name.starts_with("past_key_values.") {
                let value = if cached {
                    past.get(name).ok_or_else(|| format!("Whisper: missing {name}"))?.into()
                } else {
                    let shape = spec.dtype().tensor_shape().ok_or_else(|| format!("Whisper: invalid {name}"))?;
                    let dim = |i: usize| shape.get(i).and_then(|&n| usize::try_from(n).ok());
                    let empty = [1, dim(1).unwrap_or(self.heads), 0, dim(3).unwrap_or(self.head_dim)];
                    Tensor::from_array((empty, Vec::<f32>::new())).map_err(err)?.into()
                };
                feed.push((name.to_owned().into(), value));
            }
        }

        let outputs = self.decoder.run_with_options(feed, cancel.options()?).map_err(err)?;
        let (shape, data) = outputs.get("logits").ok_or("Whisper: missing logits")?.try_extract_tensor::<f32>().map_err(err)?;
        let size = self.vocab.len();
        if shape.len() != 3 || shape[2] != size as i64 || data.len() < size {
            return Err(format!("Whisper: unexpected logits shape {shape:?}"));
        }
        let logits = data[data.len() - size..].to_vec();
        for (name, value) in outputs {
            if let Some(suffix) = name.strip_prefix("present.") {
                // Encoder keys and values are only returned on the first pass.
                if cached && name.contains(".encoder.") {
                    continue;
                }
                past.insert(format!("past_key_values.{suffix}"), value);
            }
        }
        Ok(logits)
    }

    /// Up to 30 s of 16 kHz mono samples in [-1, 1]. `language`: a Whisper code ("en", "vi"),
    /// or None to use the one the model hears, this computer's languages first (`likelier`). Empty text, complete, when the model judges the clip
    /// speechless with probability above 0.6 (Orb's host value). Err once `cancel` says so.
    pub fn transcribe(&mut self, audio: &[f32], language: Option<&str>, cancel: &Cancel) -> Result<Transcript, String> {
        if audio.len() > CHUNK_SAMPLES {
            return Err(format!("Whisper reads at most {MAX_SECONDS} s at a time"));
        }
        cancel.options()?;
        let features = Tensor::from_array(([1, self.n_mels, N_FRAMES], log_mel(audio, self.n_mels))).map_err(err)?;
        let outputs = self.encoder.run_with_options(ort::inputs!["input_features" => features], cancel.options()?).map_err(err)?;
        let (_, hidden) = outputs.into_iter().next().ok_or("Whisper: missing encoder output")?;

        let mut past = HashMap::new();
        let heard = self.decode(&hidden, &[self.start], &mut past, false, cancel)?;
        // The no-speech token immediately precedes no-timestamps.
        if f64::from(log_softmax(&heard, self.no_timestamps - 1).exp()) > 0.6 {
            return Ok(Transcript { text: String::new(), complete: true, language: None });
        }
        let own = own_languages(sys_locale::get_locales());
        let chosen = self.languages.iter().find(|(code, _)| Some(code.as_str()) == language);
        let score = |(code, id): &(String, usize)| heard[*id] + likelier(code, &own);
        let likeliest = || self.languages.iter().max_by(|a, b| score(a).total_cmp(&score(b))).expect("checked when loaded");
        let (language, language_id) = chosen.unwrap_or_else(likeliest).clone();
        let prompt = [self.start, language_id, self.transcribe_id, self.no_timestamps];
        let budget = self.max_length.saturating_sub(prompt.len())
            .min(TOKENS_PER_SECOND * audio.len() / SAMPLE_RATE + TOKEN_SLACK);
        let mut logits = self.decode(&hidden, &prompt, &mut past, false, cancel)?;
        let mut bytes = Vec::new();
        let mut complete = false;
        for step in 0..budget {
            let mask = if step == 0 { &self.opening } else { &self.allowed };
            let mut token = 0;
            let mut best = f32::NEG_INFINITY;
            for (id, (&logit, &bias)) in logits.iter().zip(mask).enumerate() {
                let score = logit + bias;
                if score > best {
                    best = score;
                    token = id;
                }
            }
            if token == self.eos {
                complete = true;
                break;
            }
            bytes.extend_from_slice(&self.vocab[token]);
            if step + 1 < budget {
                logits = self.decode(&hidden, &[token], &mut past, true, cancel)?;
            }
        }
        // Python's str.split also treats the four ASCII separators as whitespace.
        let text = String::from_utf8_lossy(&bytes)
            .split(|c: char| c.is_whitespace() || matches!(c, '\x1c'..='\x1f'))
            .filter(|word| !word.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        Ok(Transcript { text, complete, language: Some(language) })
    }
}

/// Log probability of one token among all decoder outputs.
fn log_softmax(logits: &[f32], token: usize) -> f32 {
    let max = logits.iter().copied().filter(|x| x.is_finite()).fold(f32::NEG_INFINITY, f32::max);
    let sum: f32 = logits.iter().map(|x| (x - max).exp()).sum();
    logits[token] - max - sum.ln()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::Instant;

    #[test]
    fn own_languages_are_likelier() {
        let own = |l: &[&str]| own_languages(l.iter().map(|s| s.to_string()));
        assert_eq!(own(&["pt-BR", "en_US.UTF-8", "nb-NO", "C.UTF-8", "POSIX", ""]), ["pt", "en", "no"]);
        let spanish = own(&["es-ES"]);
        assert!(likelier("es", &spanish) > likelier("en", &spanish) && likelier("en", &spanish) > likelier("pl", &spanish));
        // Likelier, not certain: a clear lead of another language stands.
        assert!(likelier("es", &spanish) < 3.0);
        for own in [own(&["en-GB"]), own(&[])] {
            assert!(["en", "es", "pl"].iter().all(|c| likelier(c, &own) == 0.0));
        }
    }

    /// Speech at 0.2 with a gap of 0.3 s at each of `gaps`, in seconds.
    fn talk(secs: f64, gaps: &[f64]) -> Vec<f32> {
        let at = |s: f64| (s * SAMPLE_RATE as f64) as usize;
        let mut audio = vec![0.2; at(secs)];
        for &g in gaps {
            audio[at(g)..at(g + 0.3)].fill(0.001);
        }
        audio
    }

    #[test]
    fn long_recordings_are_cut_in_a_gap() {
        assert_eq!(cuts(&[]), [0]);
        assert_eq!(cuts(&talk(30.0, &[25.0])), [30 * SAMPLE_RATE], "one part is enough");
        let long = talk(70.0, &[3.0, 24.0, 31.0, 50.0, 66.0]);
        let ends = cuts(&long);
        let secs: Vec<f64> = ends.iter().map(|&e| e as f64 / SAMPLE_RATE as f64).collect();
        assert!(ends.len() == 3 && (24.0..24.3).contains(&secs[0]) && (50.0..50.3).contains(&secs[1]) && secs[2] == 70.0, "{secs:?}");
        // Going on keeps the cuts.
        assert_eq!(cuts(&long[..60 * SAMPLE_RATE])[..2], ends[..2]);
        // No gap at all, and the longest recording.
        let ends = cuts(&talk(120.0, &[]));
        let mut start = 0;
        for end in ends {
            assert!(end > start && end - start <= CHUNK_SAMPLES);
            start = end;
        }
        assert_eq!(start, 120 * SAMPLE_RATE);
    }

    #[test]
    fn parts_are_read_once_and_in_one_language() {
        let mut done = vec![];
        let runs = std::cell::RefCell::new(vec![]);
        let read = |a: &[f32], language: Option<&str>| {
            let n = runs.borrow().len();
            runs.borrow_mut().push((a.len() / SAMPLE_RATE, language.map(String::from)));
            Ok(Transcript { text: format!("part{n}"), complete: true, language: Some(language.unwrap_or("vi").into()) })
        };
        let long = talk(70.0, &[24.0, 50.0]);
        // A pause at 40 s, then going on to the end.
        let early = in_parts(&long[..40 * SAMPLE_RATE], None, &mut done, read).unwrap();
        assert_eq!((early.text.as_str(), early.language.as_deref()), ("part0 part1", Some("vi")));
        let all = in_parts(&long, None, &mut done, read).unwrap();
        assert_eq!(all.text, "part0 part2 part3", "the first part isn't read again, the one that grew is");
        let vi = || Some("vi".to_string());
        assert_eq!(*runs.borrow(), [(24, None), (15, vi()), (26, vi()), (19, vi())]);
        // Silence is no part of the text, and one part cut off says so.
        let quiet = |a: &[f32], _: Option<&str>| {
            let said = a.len() < 20 * SAMPLE_RATE;
            Ok(Transcript { text: if said { "end".into() } else { String::new() }, complete: said, language: None })
        };
        let t = in_parts(&long, Some("en"), &mut vec![], quiet).unwrap();
        assert_eq!((t.text.as_str(), t.complete, t.language.as_deref()), ("end", false, Some("en")));
        // Cancelled in a later part: the finished one is kept.
        let mut done = vec![];
        let mut left = 1;
        let stopped = in_parts(&long, None, &mut done, |_, _| {
            left -= 1;
            if left < 0 { Err("cancelled".into()) } else { Ok(Transcript { text: "one".into(), complete: true, language: None }) }
        });
        assert!(stopped.is_err() && done.len() == 1);
    }

    #[test]
    fn gpt2_bytes() {
        let bytes = byte_decoder();
        assert_eq!(bytes.len(), 256);
        assert_eq!(bytes[&'Ġ'], b' ');
        assert_eq!(bytes[&'Ċ'], b'\n');
        assert_eq!(bytes[&'!'], b'!');
        assert_eq!(bytes[&'ÿ'], 255);
    }

    #[test]
    fn silence_is_flat() {
        let mel = log_mel(&[0.0; SAMPLE_RATE], 80);
        assert_eq!(mel.len(), 80 * 3000);
        assert!(mel.iter().all(|&x| x == -1.5));
    }

    #[test]
    fn mel_bands_are_nonnegative_and_nonempty() {
        let filters = mel_filters(80);
        assert_eq!(filters.len(), 80);
        for row in filters {
            assert!(row.iter().all(|&(_, w)| w >= 0.0));
            assert!(row.iter().any(|&(_, w)| w > 0.0));
        }
    }

    fn wav(dir: &Path, name: &str) -> Vec<f32> {
        let data = std::fs::read(dir.join(format!("{name}.wav"))).unwrap();
        // The speech clips have extra JUNK and FLLR chunks before the PCM.
        let start = data.windows(4).position(|tag| tag == b"data").unwrap() + 8;
        let len = u32::from_le_bytes(data[start - 4..start].try_into().unwrap()) as usize;
        let (samples, _) = data[start..start + len].as_chunks::<2>();
        samples.iter()
            .map(|&b| f32::from(i16::from_le_bytes(b)) / 32768.0)
            .collect()
    }

    #[test]
    #[ignore = "needs Whisper's weights: CUBE_WHISPER_MODELS and CUBE_VOICE_REF"]
    fn orb_log_mel() {
        let dir = PathBuf::from(std::env::var_os("CUBE_VOICE_REF").unwrap());
        let actual = log_mel(&wav(&dir, "open"), 80);
        let expected = std::fs::read(dir.join("open.mel80.f32")).unwrap();
        assert_eq!(actual.len(), 80 * 3000);
        assert_eq!(expected.len(), actual.len() * 4);
        let mut max_error = 0.0_f32;
        let (values, _) = expected.as_chunks::<4>();
        for (i, (&x, &bytes)) in actual.iter().zip(values).enumerate() {
            let y = f32::from_le_bytes(bytes);
            let error = (x - y).abs();
            assert!(error <= 1e-3, "feature {i}: got {x}, expected {y}");
            max_error = max_error.max(error);
        }
        println!("open.wav maximum absolute log-mel error: {max_error}");
    }

    #[test]
    #[ignore = "needs Whisper's weights: CUBE_WHISPER_MODELS and CUBE_VOICE_REF"]
    fn orb_transcripts() {
        let models = PathBuf::from(std::env::var_os("CUBE_WHISPER_MODELS").unwrap());
        let dir = PathBuf::from(std::env::var_os("CUBE_VOICE_REF").unwrap());
        let refs = read_json(&dir.join("refs.json")).unwrap();
        let mut whisper = Whisper::load(&models).unwrap();
        for name in ["open", "skip", "silence"] {
            let audio = wav(&dir, name);
            let start = Instant::now();
            let result = whisper.transcribe(&audio, None, &Cancel::default()).unwrap();
            println!("{name}.wav transcribe: {:.2?}", start.elapsed());
            assert_eq!(refs[name]["text"], result.text, "{name}");
            assert_eq!(refs[name]["complete"], result.complete, "{name}");
        }
    }
}
