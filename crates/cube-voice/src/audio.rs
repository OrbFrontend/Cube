//! The microphone and the speakers. macOS and Windows go through cpal; Linux
//! through the command-line tools every desktop has (PulseAudio's parec and
//! pacat, which PipeWire serves too, else ALSA's arecord and aplay), so
//! building needs no system libraries.

use std::time::{Duration, Instant};

/// What `record` returns: TinyASR's rate.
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
/// How much of the loudest sound is your voice: a door or a key is shorter.
const VOICE: Duration = Duration::from_millis(400);
/// What stays below this share of your voice is the room, even one that is
/// never quiet, with music, a TV or people in it (opensky 7cf6410).
const ROOM_SHARE: f32 = 0.3;
/// How much to hear before you speak to know that the room isn't quiet.
const LEAD: Duration = Duration::from_millis(300);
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
    /// For how many frames you have been quiet, in whatever room.
    pause: usize,
    /// Stays: a room that gets louder doesn't take back what you said.
    said: bool,
    any_sound: bool,
    /// How many frames the last `Moment::Pause` had, while no speech came after it.
    paused_at: Option<usize>,
}

impl Talk {
    fn new(rate: u32) -> Self {
        let frame = (rate as f64 * FRAME.as_secs_f64()) as usize;
        Self { rate, frame: frame.max(1), samples: vec![], converted: vec![], levels: vec![], threshold: 0.0, speech_frames: 0, quiet_frames: 0, pause: 0, said: false, any_sound: false, paused_at: None }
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

    /// For how many frames nothing has come near the loudness of your voice, in
    /// a room that made sounds before you spoke. In a quiet one, or if you spoke
    /// at once, it can be you, going on softly: 0.
    fn below_voice(&self) -> usize {
        let (n, word) = (self.levels.len(), self.frames_in(ENOUGH_SPEECH));
        let Some(at) = n.checked_sub(self.frames_in(VOICE)) else { return 0 };
        let voice = *self.levels.clone().select_nth_unstable_by(at, f32::total_cmp).1;
        let mut words = self.levels.windows(word).map(|w| w.iter().all(|&l| l >= ROOM_SHARE * voice));
        let (Some(first), Some(last)) = (words.clone().position(|w| w), words.rposition(|w| w)) else { return 0 };
        // Zeros are a microphone that isn't there yet.
        let on = self.levels.iter().position(|&l| l != 0.0).unwrap_or(0);
        let quiet = first < on + self.frames_in(LEAD) || self.levels[on..on + word].iter().all(|&l| l <= self.threshold);
        if quiet { 0 } else { n - last - word }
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
            self.pause = self.quiet_frames.max(self.below_voice());
            if self.said && self.pause >= self.frames_in(PAUSE_ENDS) {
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
        if self.paused_at.is_some_and(|at| self.pause < self.levels.len() - at) {
            self.paused_at = None;
            on(Moment::Speech);
        }
        if self.paused_at.is_none() && self.said && self.pause >= self.frames_in(PAUSE_MAY_END) {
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
pub use imp::record;

/// Play 16-bit mono `samples` at `rate` on the default output, until they end
/// or `stop` says so.
pub use imp::play;

/// What `record` does with a microphone: `more` waits a little and gives what
/// it heard meanwhile, at `rate`.
fn listen(rate: u32, stop: &dyn Fn() -> bool, max: Duration, on: &mut dyn FnMut(Moment), mut more: impl FnMut() -> Result<Vec<f32>, String>) -> Result<(Vec<f32>, Ended), String> {
    let mut talk = Talk::new(rate);
    let start = Instant::now();
    let ended = loop {
        let ended = talk.feed(&more()?)?;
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
    Ok((talk.recording(), ended))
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

    use super::{Ended, Moment, listen, resample};
    use crate::tinyasr::err;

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
        listen(rate, stop, max, on, || {
            std::thread::sleep(Duration::from_millis(30));
            Ok(std::mem::take(&mut *buf.lock().unwrap()))
        })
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
    use std::time::Duration;

    use super::{Ended, Moment, RECORD_RATE, listen};

    /// The first of these commands that runs.
    fn spawn(tries: &[&[&str]], stdin: bool) -> Result<Child, String> {
        for args in tries {
            let mut cmd = Command::new(args[0]);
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
        let names: Vec<&str> = tries.iter().map(|a| a[0]).collect();
        Err(format!("No audio tool found: install {} (PulseAudio or PipeWire's pulseaudio-utils, or ALSA's alsa-utils)", names.join(" or ")))
    }

    pub fn record(stop: &dyn Fn() -> bool, max: Duration, on: &mut dyn FnMut(Moment)) -> Result<(Vec<f32>, Ended), String> {
        let rate = RECORD_RATE.to_string();
        let mut child = spawn(
            &[
                &["parec", "--format=s16le", &format!("--rate={rate}"), "--channels=1", "--latency-msec=30"],
                &["arecord", "-q", "-t", "raw", "-f", "S16_LE", "-r", &rate, "-c", "1"],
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
        // Half a sample can come at the end of a piece.
        let mut bytes = vec![];
        let heard = listen(RECORD_RATE, stop, max, on, || {
            match rx.recv_timeout(Duration::from_millis(30)) {
                Ok(b) => bytes.extend(b),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return Err("The recording tool stopped: check the microphone".into()),
            }
            let new = bytes.as_chunks::<2>().0.iter().map(|&s| i16::from_le_bytes(s) as f32 / 32768.0).collect();
            bytes.drain(..bytes.len() / 2 * 2);
            Ok(new)
        });
        let _ = child.kill();
        let _ = child.wait();
        heard
    }

    pub fn play(samples: &[i16], rate: u32, stop: &dyn Fn() -> bool) -> Result<(), String> {
        let r = rate.to_string();
        let mut child = spawn(
            &[
                &["pacat", "--format=s16le", &format!("--rate={r}"), "--channels=1"],
                &["aplay", "-q", "-t", "raw", "-f", "S16_LE", "-r", &r, "-c", "1"],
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
        let audio = [noise(rate, 0.5, 0.002), tone(rate, 1.0, 0.3), noise(rate, 3.0, 0.002)].concat();
        // Typing after it doesn't keep it open.
        for audio in [typing_over(rate, audio.clone(), 1.6), audio] {
            let (ended, at) = run(rate, &audio).unwrap().unwrap();
            assert_eq!(ended, Ended::Paused);
            assert!((2.6..2.9).contains(&at), "1.2 s after the speech ended at 1.5 s: {at}");
        }
    }

    /// Nor does music, while you can go on softly where it is quiet.
    #[test]
    fn what_stays_far_below_your_voice_is_the_room_if_the_room_made_sounds() {
        let rate = 16_000;
        let notes = [0.05, 0.01, 0.06, 0.03, 0.012].map(|amp| tone(rate, 0.2, amp)).concat();
        let music = |secs: usize| notes.repeat(secs);
        let (ended, at) = run(rate, &[music(1), tone(rate, 1.0, 0.3), music(6)].concat()).unwrap().unwrap();
        assert_eq!(ended, Ended::Paused);
        assert!((3.1..3.4).contains(&at), "1.2 s after the speech ended at 2 s: {at}");
        let quiet = |secs| noise(rate, secs, 0.002);
        let softly = [quiet(1.0), tone(rate, 1.0, 0.3), quiet(0.5), tone(rate, 2.0, 0.05), quiet(3.0)].concat();
        let (_, at) = run(rate, &softly).unwrap().unwrap();
        assert!((5.6..5.9).contains(&at), "1.2 s after the soft part ended at 4.5 s: {at}");
    }

    #[test]
    fn nothing_said_gives_up() {
        let rate = 16_000;
        let (ended, at) = run(rate, &noise(rate, 10.0, 0.003)).unwrap().unwrap();
        assert_eq!(ended, Ended::NothingSaid);
        assert!((7.9..8.1).contains(&at), "{at}");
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
}
