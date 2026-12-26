//! The microphone and the speakers. macOS and Windows go through cpal; Linux
//! through the command-line tools every desktop has (PulseAudio's parec and
//! pacat, which PipeWire serves too, else ALSA's arecord and aplay), so
//! building needs no system libraries.

use std::time::Duration;

/// What `record` returns: Whisper's rate.
pub const RECORD_RATE: u32 = 16_000;

/// The longest to listen at once, for `record`: a room that never goes quiet
/// can't record forever.
pub const LONGEST: Duration = Duration::from_secs(120);

/// How long `record` waits for speech to start before giving up.
const WAIT_FOR_SPEECH: Duration = Duration::from_secs(8);
/// How long a pause ends what you're saying.
const PAUSE_ENDS: Duration = Duration::from_millis(1200);
/// How long a pause may be the end: worth a transcript ahead of time.
const PAUSE_MAY_END: Duration = Duration::from_millis(400);
/// How much speech counts as having said something.
const ENOUGH_SPEECH: Duration = Duration::from_millis(100);
/// How far back to look for the room's noise.
const ROOM: Duration = Duration::from_secs(3);
/// How much to hear before judging any of it.
const FIRST: Duration = Duration::from_millis(200);
/// Quieter than this is never speech, however quiet the room.
const MIN_SPEECH_RMS: f32 = 0.01;
/// Speech this loud needn't be three times the room's noise.
const CLEAR_SPEECH_RMS: f32 = 0.125;
/// A sample counts for at most this many times the speech threshold: a key tap
/// is a peak of a millisecond, louder than a vowel over a whole frame (lab 59).
const PEAK: f32 = 4.0;
/// One step of the speech detector.
const FRAME: Duration = Duration::from_millis(20);
/// A microphone that gives only exact zeros this long is off (macOS gives
/// silence when the terminal isn't allowed to use it).
const DEAD_MIC: Duration = Duration::from_millis(1500);

/// Why a recording ended.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Ended {
    /// Speech, then a pause.
    Paused,
    /// No speech within `WAIT_FOR_SPEECH`.
    NothingSaid,
    /// `stop` said so.
    Stopped,
    /// The time allowed ran out.
    TimeUp,
}

/// What `record` tells while it runs, so a transcript can begin during the
/// pause that may end the recording.
pub enum Moment {
    /// You said something and have been quiet for a moment: the recording so
    /// far, as `record` returns it.
    Pause(Vec<f32>),
    /// You went on: the last `Pause` isn't all of it.
    Speech,
}

/// The loudness of a frame, no sample counting for more than `cap`.
fn rms(frame: &[f32], cap: f32) -> f32 {
    (frame.iter().map(|s| s.abs().min(cap).powi(2)).sum::<f32>() / frame.len() as f32).sqrt()
}

/// Follows a recording as it comes in and says when you've finished talking:
/// speech is a frame well above the room's noise. The room is the quietest
/// moments of the last seconds, so talking at once isn't taken for it, and a
/// fan that starts meanwhile doesn't keep the recording open (opensky a4667a7).
/// What was heard before is judged again as the room gets clearer.
struct Talk {
    rate: u32,
    frame: usize,
    /// The recording so far; `levels` has the loudness of each whole frame.
    samples: Vec<f32>,
    /// Its beginning at `RECORD_RATE`, as far as later samples can't change it.
    converted: Vec<f32>,
    levels: Vec<f32>,
    /// What the counts below were made with.
    threshold: f32,
    speech_frames: usize,
    quiet_frames: usize,
    /// Stays: a room that gets louder doesn't take back what you said.
    said: bool,
    any_sound: bool,
    /// How many frames the last `Moment::Pause` had, while no speech came after it.
    paused_at: Option<usize>,
}

impl Talk {
    fn new(rate: u32) -> Self {
        let frame = (rate as f64 * FRAME.as_secs_f64()) as usize;
        Self { rate, frame: frame.max(1), samples: vec![], converted: vec![], levels: vec![], threshold: 0.0, speech_frames: 0, quiet_frames: 0, said: false, any_sound: false, paused_at: None }
    }

    fn frames_in(&self, d: Duration) -> usize {
        (d.as_secs_f64() / FRAME.as_secs_f64()).round() as usize
    }

    /// How loud speech is at least, by the room of late.
    fn speech_level(&self) -> f32 {
        let mut recent = self.levels[self.levels.len().saturating_sub(self.frames_in(ROOM))..].to_vec();
        let at = recent.len() / 20;
        let floor = *recent.select_nth_unstable_by(at, f32::total_cmp).1;
        (3.0 * floor).min(CLEAR_SPEECH_RMS).max(1.7 * floor).max(MIN_SPEECH_RMS)
    }

    fn count(&mut self, i: usize) {
        let f = &self.samples[i * self.frame..(i + 1) * self.frame];
        if rms(f, PEAK * self.threshold) > self.threshold {
            self.speech_frames += 1;
            self.quiet_frames = 0;
        } else {
            self.quiet_frames += 1;
        }
    }

    /// Mono samples at `rate`, as they arrive. Some when the recording should end.
    fn feed(&mut self, samples: &[f32]) -> Result<Option<Ended>, String> {
        self.samples.extend_from_slice(samples);
        while (self.levels.len() + 1) * self.frame <= self.samples.len() {
            let i = self.levels.len();
            let f = &self.samples[i * self.frame..(i + 1) * self.frame];
            self.any_sound |= f.iter().any(|&s| s != 0.0);
            self.levels.push(rms(f, f32::INFINITY));
            let frames = i + 1;
            if frames < self.frames_in(FIRST) {
                continue;
            }
            if !self.any_sound && frames >= self.frames_in(DEAD_MIC) {
                return Err(NO_SOUND.into());
            }
            let threshold = self.speech_level();
            if (threshold / self.threshold - 1.0).abs() > 0.1 {
                (self.threshold, self.speech_frames, self.quiet_frames) = (threshold, 0, 0);
                (0..frames).for_each(|i| self.count(i));
            } else {
                self.count(i);
            }
            self.said |= self.speech_frames >= self.frames_in(ENOUGH_SPEECH);
            if self.said && self.quiet_frames >= self.frames_in(PAUSE_ENDS) {
                return Ok(Some(Ended::Paused));
            }
            if !self.said && frames >= self.frames_in(WAIT_FOR_SPEECH) {
                return Ok(Some(Ended::NothingSaid));
            }
        }
        Ok(None)
    }

    /// Tell what changed since the last time. After every `feed`, also the
    /// one that ends the recording: it may have brought speech.
    fn tell(&mut self, on: &mut dyn FnMut(Moment)) {
        if self.paused_at.is_some_and(|at| self.quiet_frames < self.levels.len() - at) {
            self.paused_at = None;
            on(Moment::Speech);
        }
        if self.paused_at.is_none() && self.said && self.quiet_frames >= self.frames_in(PAUSE_MAY_END) {
            self.paused_at = Some(self.levels.len());
            on(Moment::Pause(self.recording()));
        }
    }

    /// The recording so far at `RECORD_RATE`. Only what is new is converted:
    /// two minutes at once take 0.75 s.
    fn recording(&mut self) -> Vec<f32> {
        let new = resample_from(&self.samples, self.rate, RECORD_RATE, self.converted.len());
        self.converted.extend(new);
        let all = self.converted.clone();
        let heard = self.samples.len().saturating_sub(TAPS as usize + 1);
        self.converted.truncate((heard as f64 * RECORD_RATE as f64 / self.rate as f64) as usize);
        all
    }
}

#[cfg(target_os = "macos")]
const NO_SOUND: &str = "No sound from the microphone: allow it for your terminal app in System Settings › Privacy & Security › Microphone";
#[cfg(not(target_os = "macos"))]
const NO_SOUND: &str = "No sound from the microphone: check that one is connected and not muted";

/// Record from the default microphone until you stop talking, `stop` says so,
/// or `max` passes: 16 kHz mono samples in [-1, 1], and why it ended.
/// `on` hears of pauses meanwhile; it must not take long.
pub fn record(stop: &dyn Fn() -> bool, max: Duration, on: &mut dyn FnMut(Moment)) -> Result<(Vec<f32>, Ended), String> {
    imp::record(stop, max, on)
}

/// Play 16-bit mono `samples` at `rate` on the default output, until they end
/// or `stop` says so.
pub fn play(samples: &[i16], rate: u32, stop: &dyn Fn() -> bool) -> Result<(), String> {
    imp::play(samples, rate, stop)
}

/// Mono audio from `from` Hz to `to` Hz: windowed sinc, low-passed below the
/// lower of the two Nyquist rates so nothing folds back.
pub fn resample(input: &[f32], from: u32, to: u32) -> Vec<f32> {
    resample_from(input, from, to, 0)
}

/// How many samples on each side of a moment `resample` looks at.
const TAPS: i64 = 16;

/// `resample` without its first `skip` samples.
fn resample_from(input: &[f32], from: u32, to: u32, skip: usize) -> Vec<f32> {
    if from == to || input.is_empty() {
        return input.get(skip..).unwrap_or_default().to_vec();
    }
    let ratio = to as f64 / from as f64;
    let cutoff = ratio.min(1.0) * 0.95;
    let out_len = (input.len() as f64 * ratio).round() as usize;
    let sinc = |x: f64| if x.abs() < 1e-9 { 1.0 } else { (std::f64::consts::PI * x).sin() / (std::f64::consts::PI * x) };
    (skip..out_len)
        .map(|i| {
            let t = i as f64 / ratio;
            let centre = t.floor() as i64;
            let mut acc = 0.0;
            for k in centre - TAPS + 1..=centre + TAPS {
                let Some(&s) = usize::try_from(k).ok().and_then(|k| input.get(k)) else { continue };
                let x = t - k as f64;
                let window = 0.5 + 0.5 * (std::f64::consts::PI * x / TAPS as f64).cos();
                acc += s as f64 * cutoff * sinc(cutoff * x) * window;
            }
            acc as f32
        })
        .collect()
}

/// 16-bit PCM WAV to mono samples and their rate. A streamed WAV's sizes may
/// be unknown (0 or 0xFFFFFFFF): then the data runs to the end.
pub fn wav(bytes: &[u8]) -> Result<(Vec<i16>, u32), String> {
    if bytes.len() < 12 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err("not WAV audio".into());
    }
    let u16_at = |i: usize| u16::from_le_bytes([bytes[i], bytes[i + 1]]);
    let u32_at = |i: usize| u32::from_le_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]);
    let mut at = 12;
    let mut format = None;
    while at + 8 <= bytes.len() {
        let (id, size) = (&bytes[at..at + 4], u32_at(at + 4) as usize);
        let body = at + 8;
        if id == b"fmt " && body + 16 <= bytes.len() {
            // PCM, or WAVE_FORMAT_EXTENSIBLE (whose sub-format we take to be PCM).
            let (tag, channels, rate, bits) = (u16_at(body), u16_at(body + 2), u32_at(body + 4), u16_at(body + 14));
            if !(tag == 1 || tag == 0xFFFE) || bits != 16 || channels == 0 {
                return Err(format!("WAV format {tag} with {bits}-bit samples isn't supported: ask for 16-bit PCM"));
            }
            format = Some((channels as usize, rate));
        } else if id == b"data" {
            let (channels, rate) = format.ok_or("WAV data before its format")?;
            let end = if size == 0 || size == u32::MAX as usize { bytes.len() } else { (body + size).min(bytes.len()) };
            let frame = 2 * channels;
            let samples = bytes[body..end]
                .chunks_exact(frame)
                .map(|f| (f.as_chunks::<2>().0.iter().map(|&s| i16::from_le_bytes(s) as i32).sum::<i32>() / channels as i32) as i16)
                .collect();
            return Ok((samples, rate));
        }
        at = body + size + (size & 1);
    }
    Err("WAV without audio data".into())
}

#[cfg(any(target_os = "macos", windows))]
mod imp {
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use cpal::{SampleFormat, Stream, StreamConfig};

    use super::{Ended, Moment, Talk, resample};

    fn err(e: impl std::fmt::Display) -> String {
        e.to_string()
    }

    /// An input stream that mixes to mono into `into`.
    fn input(device: &cpal::Device, config: StreamConfig, format: SampleFormat, into: Arc<Mutex<Vec<f32>>>) -> Result<Stream, String> {
        let channels = config.channels.max(1) as usize;
        let failed = |e: cpal::Error| eprintln!("microphone: {e}");
        macro_rules! build {
            ($t:ty, $to_f32:expr) => {
                device.build_input_stream::<$t, _, _>(
                    config,
                    move |data: &[$t], _| {
                        let mut buf = into.lock().unwrap();
                        buf.extend(data.chunks(channels).map(|c| c.iter().map(|&s| $to_f32(s)).sum::<f32>() / channels as f32));
                    },
                    failed,
                    None,
                )
            };
        }
        match format {
            SampleFormat::F32 => build!(f32, |s: f32| s),
            SampleFormat::I16 => build!(i16, |s: i16| s as f32 / 32768.0),
            SampleFormat::I32 => build!(i32, |s: i32| s as f32 / 2147483648.0),
            other => return Err(format!("the microphone's sample format {other:?} isn't supported")),
        }
        .map_err(err)
    }

    pub fn record(stop: &dyn Fn() -> bool, max: Duration, on: &mut dyn FnMut(Moment)) -> Result<(Vec<f32>, Ended), String> {
        let device = cpal::default_host().default_input_device().ok_or("No microphone found")?;
        let supported = device.default_input_config().map_err(err)?;
        let rate = supported.sample_rate();
        let buf = Arc::new(Mutex::new(Vec::new()));
        let stream = input(&device, supported.config(), supported.sample_format(), buf.clone())?;
        stream.play().map_err(err)?;
        let mut talk = Talk::new(rate);
        let start = Instant::now();
        let ended = loop {
            std::thread::sleep(Duration::from_millis(30));
            let new = std::mem::take(&mut *buf.lock().unwrap());
            let ended = talk.feed(&new)?;
            talk.tell(on);
            if let Some(e) = ended {
                break e;
            }
            if stop() {
                break Ended::Stopped;
            }
            if start.elapsed() >= max {
                break Ended::TimeUp;
            }
        };
        drop(stream);
        Ok((talk.recording(), ended))
    }

    pub fn play(samples: &[i16], rate: u32, stop: &dyn Fn() -> bool) -> Result<(), String> {
        let device = cpal::default_host().default_output_device().ok_or("No speakers found")?;
        let supported = device.default_output_config().map_err(err)?;
        let out_rate = supported.sample_rate();
        let channels = supported.channels().max(1) as usize;
        let mono: Vec<f32> = samples.iter().map(|&s| s as f32 / 32768.0).collect();
        let sound = Arc::new(resample(&mono, rate, out_rate));
        let at = Arc::new(Mutex::new(0usize));
        let config = supported.config();
        let failed = |e: cpal::Error| eprintln!("speakers: {e}");
        macro_rules! build {
            ($t:ty, $from_f32:expr) => {{
                let (sound, at) = (sound.clone(), at.clone());
                device.build_output_stream::<$t, _, _>(
                    config,
                    move |out: &mut [$t], _| {
                        let mut i = at.lock().unwrap();
                        for frame in out.chunks_mut(channels) {
                            let s = sound.get(*i).copied().unwrap_or(0.0);
                            *i += 1;
                            frame.fill($from_f32(s));
                        }
                    },
                    failed,
                    None,
                )
            }};
        }
        let stream = match supported.sample_format() {
            SampleFormat::F32 => build!(f32, |s: f32| s),
            SampleFormat::I16 => build!(i16, |s: f32| (s.clamp(-1.0, 1.0) * 32767.0) as i16),
            SampleFormat::I32 => build!(i32, |s: f32| (s.clamp(-1.0, 1.0) as f64 * 2147483647.0) as i32),
            other => return Err(format!("the speakers' sample format {other:?} isn't supported")),
        }
        .map_err(err)?;
        stream.play().map_err(err)?;
        // Until the last sample has gone out, and a moment for the device's buffer.
        let tail = Duration::from_millis(150);
        let mut done_at = None;
        while !stop() {
            std::thread::sleep(Duration::from_millis(20));
            if *at.lock().unwrap() >= sound.len() {
                let t = *done_at.get_or_insert_with(Instant::now);
                if t.elapsed() >= tail {
                    break;
                }
            }
        }
        Ok(())
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use std::io::{Read, Write};
    use std::process::{Child, Command, Stdio};
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    use super::{Ended, Moment, RECORD_RATE, Talk};

    /// The first of these commands that runs.
    fn spawn(tries: &[Vec<String>], stdin: bool) -> Result<Child, String> {
        for args in tries {
            let mut cmd = Command::new(&args[0]);
            cmd.args(&args[1..]).stderr(Stdio::null());
            if stdin {
                cmd.stdin(Stdio::piped()).stdout(Stdio::null());
            } else {
                cmd.stdout(Stdio::piped()).stdin(Stdio::null());
            }
            match cmd.spawn() {
                Ok(c) => return Ok(c),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(format!("{}: {e}", args[0])),
            }
        }
        let names: Vec<&str> = tries.iter().map(|a| a[0].as_str()).collect();
        Err(format!("No audio tool found: install {} (PulseAudio or PipeWire's pulseaudio-utils, or ALSA's alsa-utils)", names.join(" or ")))
    }

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    pub fn record(stop: &dyn Fn() -> bool, max: Duration, on: &mut dyn FnMut(Moment)) -> Result<(Vec<f32>, Ended), String> {
        let rate = RECORD_RATE.to_string();
        let mut child = spawn(
            &[
                args(&["parec", "--format=s16le", &format!("--rate={rate}"), "--channels=1", "--latency-msec=30"]),
                args(&["arecord", "-q", "-t", "raw", "-f", "S16_LE", "-r", &rate, "-c", "1"]),
            ],
            false,
        )?;
        let mut out = child.stdout.take().expect("piped");
        let (tx, rx) = mpsc::channel::<Vec<u8>>();
        std::thread::spawn(move || {
            let mut buf = vec![0u8; 4096];
            while let Ok(n) = out.read(&mut buf) {
                if n == 0 || tx.send(buf[..n].to_vec()).is_err() {
                    break;
                }
            }
        });
        let mut talk = Talk::new(RECORD_RATE);
        let mut odd: Option<u8> = None;
        let start = Instant::now();
        let ended = loop {
            let bytes = match rx.recv_timeout(Duration::from_millis(30)) {
                Ok(b) => b,
                Err(mpsc::RecvTimeoutError::Timeout) => vec![],
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("The recording tool stopped: check the microphone".into());
                }
            };
            let mut bytes = bytes;
            if let Some(b) = odd.take() {
                bytes.insert(0, b);
            }
            if bytes.len() % 2 == 1 {
                odd = bytes.pop();
            }
            let new: Vec<f32> = bytes.chunks(2).map(|p| i16::from_le_bytes([p[0], p[1]]) as f32 / 32768.0).collect();
            let ended = talk.feed(&new);
            talk.tell(on);
            match ended {
                Ok(Some(e)) => break e,
                Ok(None) => {}
                Err(e) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(e);
                }
            }
            if stop() {
                break Ended::Stopped;
            }
            if start.elapsed() >= max {
                break Ended::TimeUp;
            }
        };
        let _ = child.kill();
        let _ = child.wait();
        Ok((talk.samples, ended))
    }

    pub fn play(samples: &[i16], rate: u32, stop: &dyn Fn() -> bool) -> Result<(), String> {
        let r = rate.to_string();
        let mut child = spawn(
            &[
                args(&["pacat", "--format=s16le", &format!("--rate={r}"), "--channels=1"]),
                args(&["aplay", "-q", "-t", "raw", "-f", "S16_LE", "-r", &r, "-c", "1"]),
            ],
            true,
        )?;
        let mut stdin = child.stdin.take().expect("piped");
        let bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        // A tenth of a second at a time, so `stop` is heard.
        for chunk in bytes.chunks((rate as usize / 10).max(1) * 2) {
            if stop() || stdin.write_all(chunk).is_err() {
                break;
            }
        }
        drop(stdin);
        loop {
            if stop() {
                let _ = child.kill();
                break;
            }
            if child.try_wait().map_err(|e| e.to_string())?.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        let _ = child.wait();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(rate: u32, secs: f64, amp: f32) -> Vec<f32> {
        (0..(rate as f64 * secs) as usize).map(|i| amp * (i as f32 * 440.0 * std::f32::consts::TAU / rate as f32).sin()).collect()
    }

    fn noise(rate: u32, secs: f64, amp: f32) -> Vec<f32> {
        let mut x = 12345u32;
        (0..(rate as f64 * secs) as usize)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                amp * (x as f32 / u32::MAX as f32 * 2.0 - 1.0)
            })
            .collect()
    }

    /// Feed in 30 ms pieces, as the recorders do; when it ended, in seconds.
    fn run(rate: u32, audio: &[f32]) -> Result<Option<(Ended, f64)>, String> {
        let talk = &mut Talk::new(rate);
        let step = (rate as usize * 30) / 1000;
        for (i, piece) in audio.chunks(step).enumerate() {
            if let Some(e) = talk.feed(piece)? {
                return Ok(Some((e, (i + 1) as f64 * 0.03)));
            }
        }
        Ok(None)
    }

    #[test]
    fn a_pause_after_speech_ends_it() {
        let rate = 48_000;
        let mut audio = noise(rate, 0.5, 0.002);
        audio.extend(tone(rate, 1.0, 0.3));
        audio.extend(noise(rate, 3.0, 0.002));
        let (ended, at) = run(rate, &audio).unwrap().unwrap();
        assert_eq!(ended, Ended::Paused);
        assert!((2.6..2.9).contains(&at), "1.2 s after the speech ended at 1.5 s: {at}");
    }

    #[test]
    fn nothing_said_gives_up() {
        let rate = 16_000;
        let (ended, at) = run(rate, &noise(rate, 10.0, 0.003)).unwrap().unwrap();
        assert_eq!(ended, Ended::NothingSaid);
        assert!((7.9..8.1).contains(&at), "{at}");
    }

    #[test]
    fn a_recording_is_converted_as_it_grows() {
        for rate in [16_000, 44_100, 48_000] {
            let audio = [tone(rate, 1.0, 0.2), noise(rate, 1.3, 0.1)].concat();
            let mut talk = Talk::new(rate);
            for part in audio.chunks(rate as usize / 3 + 7) {
                talk.samples.extend_from_slice(part);
                assert_eq!(talk.recording(), resample(&talk.samples, rate, RECORD_RATE), "{rate}");
            }
            assert!(talk.converted.len() > 36_000, "most of it is kept: {}", talk.converted.len());
        }
    }

    /// Syllables: 120 ms of tone, 60 ms of room.
    fn speech(rate: u32, secs: f64, amp: f32) -> Vec<f32> {
        (0..(secs / 0.18) as usize).flat_map(|_| [tone(rate, 0.12, amp), noise(rate, 0.06, 0.002)].concat()).collect()
    }

    /// The start used to be taken for the room, so the rest was never louder.
    #[test]
    fn talking_at_once_is_heard() {
        for (rate, amp, secs) in [(16_000, 0.05, 0.36), (48_000, 0.1, 1.0), (16_000, 0.1, 6.0), (48_000, 0.6, 2.0)] {
            let audio = [speech(rate, secs, amp), noise(rate, 9.0, 0.002)].concat();
            let (ended, at) = run(rate, &audio).unwrap().unwrap();
            assert_eq!(ended, Ended::Paused, "{amp} for {secs} s");
            assert!((secs + 0.9..secs + 1.4).contains(&at), "{amp} for {secs} s ended at {at}");
        }
    }

    /// What `tell` said and when, in seconds, with pauses as the seconds of
    /// audio they had.
    fn told(rate: u32, audio: &[f32], piece: f64) -> Vec<(f64, Option<f64>)> {
        let (mut talk, mut out) = (Talk::new(rate), vec![]);
        for (i, new) in audio.chunks((rate as f64 * piece) as usize).enumerate() {
            let ended = talk.feed(new).unwrap();
            talk.tell(&mut |m| {
                let had = match m {
                    Moment::Pause(s) => Some(s.len() as f64 / RECORD_RATE as f64),
                    Moment::Speech => None,
                };
                out.push(((i + 1) as f64 * piece, had));
            });
            if ended.is_some() {
                break;
            }
        }
        out
    }

    #[test]
    fn pauses_are_told_and_taken_back() {
        let near = |a: f64, b: f64| (a - b).abs() < 0.1;
        for rate in [16_000, 48_000] {
            let room = |secs| noise(rate, secs, 0.002);
            // One pause, and it was the end.
            let once = [room(0.5), tone(rate, 1.0, 0.3), room(3.0)].concat();
            let t = told(rate, &once, 0.03);
            assert!(matches!(t[..], [(at, Some(had))] if near(at, 1.9) && near(had, 1.9)), "{t:?}");
            // Words with short gaps, then a pause, more words, and the end.
            let on = [room(0.5), tone(rate, 1.0, 0.3), room(0.3), tone(rate, 0.5, 0.3), room(0.7), tone(rate, 1.0, 0.3), room(3.0)].concat();
            let t = told(rate, &on, 0.03);
            assert!(matches!(t[..], [(a, Some(_)), (b, None), (c, Some(had))] if near(a, 2.7) && near(b, 3.0) && near(c, 4.4) && near(had, 4.4)), "{t:?}");
            // Speech and the pause that ends it in one piece: still taken back.
            let t = told(rate, &on, 1.5);
            let last = t.iter().rposition(|(_, had)| had.is_some()).unwrap();
            assert!(near(t[last].1.unwrap(), t[last].0) && t[last].1.unwrap() > 4.0, "{t:?}");
            assert!(told(rate, &room(9.0), 0.03).is_empty(), "nothing said");
        }
    }

    #[test]
    fn a_fan_that_starts_doesnt_keep_it_open() {
        let rate = 16_000;
        let mut audio = [noise(rate, 0.5, 0.002), speech(rate, 1.5, 0.3), noise(rate, 12.0, 0.002)].concat();
        for (s, fan) in audio[rate as usize..].iter_mut().zip(noise(rate, 13.0, 0.05)) {
            *s += fan;
        }
        let (ended, at) = run(rate, &audio).unwrap().unwrap();
        assert_eq!(ended, Ended::Paused);
        assert!(at < 5.5, "{at}");
        // One that ran all along isn't speech.
        assert_eq!(run(rate, &noise(rate, 10.0, 0.15)).unwrap().unwrap().0, Ended::NothingSaid);
    }

    #[test]
    fn a_click_isnt_speech() {
        let rate = 16_000;
        let mut audio = noise(rate, 0.5, 0.002);
        audio.extend(tone(rate, 0.04, 0.5));
        audio.extend(noise(rate, 9.0, 0.002));
        assert_eq!(run(rate, &audio).unwrap().unwrap().0, Ended::NothingSaid);
    }

    /// `audio` with a loud 1 ms key tap every 150 ms from `from` seconds on.
    fn typing_over(rate: u32, mut audio: Vec<f32>, from: f64) -> Vec<f32> {
        let (start, every, tap) = ((rate as f64 * from) as usize, rate as usize * 150 / 1000, rate as usize / 1000);
        for at in (start..audio.len() - tap).step_by(every) {
            for (i, s) in audio[at..at + tap].iter_mut().enumerate() {
                *s = if i % 2 == 0 { 0.9 } else { -0.9 };
            }
        }
        audio
    }

    #[test]
    fn typing_isnt_speech() {
        for rate in [16_000, 48_000] {
            let audio = typing_over(rate, noise(rate, 10.0, 0.002), 0.5);
            assert_eq!(run(rate, &audio).unwrap().unwrap().0, Ended::NothingSaid);
        }
    }

    #[test]
    fn typing_after_speech_doesnt_keep_it_open() {
        let rate = 48_000;
        let mut audio = noise(rate, 0.5, 0.002);
        audio.extend(tone(rate, 1.0, 0.3));
        audio.extend(noise(rate, 3.0, 0.002));
        let (ended, at) = run(rate, &typing_over(rate, audio, 1.6)).unwrap().unwrap();
        assert_eq!(ended, Ended::Paused);
        assert!((2.6..2.9).contains(&at), "{at}");
    }

    #[test]
    fn a_dead_microphone_says_so() {
        assert_eq!(run(16_000, &vec![0.0; 16_000 * 3]), Err(NO_SOUND.into()));
    }

    fn wav_bytes(channels: u16, rate: u32, samples: &[i16], data_size: Option<u32>) -> Vec<u8> {
        let data: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        let mut b = b"RIFF\0\0\0\0WAVE".to_vec();
        b.extend(b"LIST\x04\0\0\0INFO");
        b.extend(b"fmt \x10\0\0\0");
        b.extend(1u16.to_le_bytes());
        b.extend(channels.to_le_bytes());
        b.extend(rate.to_le_bytes());
        b.extend((rate * 2 * channels as u32).to_le_bytes());
        b.extend((2 * channels).to_le_bytes());
        b.extend(16u16.to_le_bytes());
        b.extend(b"data");
        b.extend(data_size.unwrap_or(data.len() as u32).to_le_bytes());
        b.extend(data);
        b
    }

    #[test]
    fn reads_wav() {
        assert_eq!(wav(&wav_bytes(1, 24_000, &[1, -2, 3], None)), Ok((vec![1, -2, 3], 24_000)));
        // Stereo to mono; a streamed WAV whose size is unknown.
        assert_eq!(wav(&wav_bytes(2, 22_050, &[10, 20, -10, -30], Some(u32::MAX))), Ok((vec![15, -20], 22_050)));
        assert!(wav(b"ID3 not a wav").is_err());
        let mut float = wav_bytes(1, 24_000, &[0, 0], None);
        float[46] = 32; // bits per sample: after RIFF (12), LIST (12) and 14 bytes into fmt's body
        assert!(wav(&float).unwrap_err().contains("16-bit PCM"));
    }

    #[test]
    fn resampling_keeps_a_tone_and_drops_what_cant_fit() {
        let low = resample(&tone(48_000, 1.0, 0.5), 48_000, 16_000);
        assert_eq!(low.len(), 16_000);
        let rms = |s: &[f32]| (s.iter().map(|x| x * x).sum::<f32>() / s.len() as f32).sqrt();
        // 440 Hz keeps its level (0.5 / √2), away from the edges.
        assert!((rms(&low[1000..15000]) - 0.3536).abs() < 0.01, "{}", rms(&low[1000..15000]));
        // 12 kHz is above 16 kHz's Nyquist: gone, not folded down to 4 kHz.
        let high: Vec<f32> = (0..48_000).map(|i| 0.5 * (i as f32 * 12_000.0 * std::f32::consts::TAU / 48_000.0).sin()).collect();
        assert!(rms(&resample(&high, 48_000, 16_000)[1000..15000]) < 0.01);
        // And back up.
        assert_eq!(resample(&low, 16_000, 24_000).len(), 24_000);
    }
}
