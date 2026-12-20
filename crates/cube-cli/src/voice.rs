//! Talking with Cube. Ctrl+T in the TUI, or `listen` from an app, records
//! what you say until you pause (or press it again); Whisper turns it into
//! text, which reaches Cube as if typed: a reply when Cube asked a question,
//! else a message. With Speak on, what Cube tells you and asks is said aloud.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cube_core::ambient::{self, Cmd, Entry, Hearing, Kind, Shared, State};
use cube_core::config::Config;
use cube_voice::speak::{self, Speech};
use cube_voice::{audio, whisper};

/// The frontends' handle on the microphone and the voice.
#[derive(Clone)]
pub struct Voice(Arc<Inner>);

struct Inner {
    shared: Arc<Mutex<Shared>>,
    settings: Mutex<Settings>,
    listen: Sender<()>,
    /// You're done talking: end the recording now.
    done: AtomicBool,
    /// Stop saying what's being said.
    hush: AtomicBool,
}

#[derive(Clone, Default)]
struct Settings {
    speak: bool,
    speech: Speech,
    language: String,
}

impl Settings {
    fn of(c: &Config) -> Self {
        Self {
            speak: c.speak,
            speech: Speech { url: c.speech_url.clone(), key: c.speech_key.clone(), model: c.speech_model.clone(), voice: c.speech_voice.clone() },
            language: c.voice_language.trim().to_string(),
        }
    }
}

/// Start the voice: one thread to listen when asked, one to speak.
pub fn start(shared: Arc<Mutex<Shared>>, tx: Sender<Cmd>, cfg: &Config) -> Voice {
    let (voice, asks) = Voice::new(shared, cfg);
    let ear = voice.clone();
    std::thread::spawn(move || ear.ear(asks, tx));
    let mouth = voice.clone();
    std::thread::spawn(move || mouth.mouth());
    voice
}

impl Voice {
    fn new(shared: Arc<Mutex<Shared>>, cfg: &Config) -> (Self, Receiver<()>) {
        let (listen, asks) = mpsc::channel();
        let inner = Inner { shared, settings: Mutex::new(Settings::of(cfg)), listen, done: AtomicBool::new(false), hush: AtomicBool::new(false) };
        (Self(Arc::new(inner)), asks)
    }

    /// A voice that never runs, for tests of what holds one.
    #[cfg(test)]
    pub fn idle(shared: Arc<Mutex<Shared>>) -> Self {
        Self::new(shared, &Config::default()).0
    }

    /// Take changed settings.
    pub fn set(&self, cfg: &Config) {
        *self.0.settings.lock().unwrap() = Settings::of(cfg);
    }

    /// Start listening, hushing the voice first. While listening: stop, and
    /// send what was said.
    pub fn listen(&self) {
        let mut s = self.0.shared.lock().unwrap();
        match s.hearing {
            Hearing::Listening => self.0.done.store(true, Ordering::SeqCst),
            Hearing::Off => {
                self.0.hush.store(true, Ordering::SeqCst);
                self.0.done.store(false, Ordering::SeqCst);
                s.hearing = Hearing::Preparing;
                s.dirty = true;
                let _ = self.0.listen.send(());
            }
            Hearing::Preparing | Hearing::Transcribing => {}
        }
    }

    /// Stop saying what's being said.
    pub fn hush(&self) {
        self.0.hush.store(true, Ordering::SeqCst);
    }

    fn show(&self, f: impl FnOnce(&mut Shared)) {
        let mut s = self.0.shared.lock().unwrap();
        f(&mut s);
        s.dirty = true;
    }

    fn log(&self, kind: Kind, text: String) {
        self.0.shared.lock().unwrap().push_log(Entry { clock: ambient::clock(), kind, text });
    }

    fn ear(&self, asks: Receiver<()>, tx: Sender<Cmd>) {
        let mut model = None;
        for () in asks {
            let heard = self.hear(&mut model);
            self.show(|s| s.hearing = Hearing::Off);
            match heard {
                Ok(text) if text.is_empty() => self.log(Kind::Info, "Heard nothing".into()),
                Ok(text) => {
                    let question = matches!(self.0.shared.lock().unwrap().state, State::Question(_));
                    let cmd = if question { Some(Cmd::Reply(text)) } else { ambient::say(&self.0.shared, &text) };
                    if let Some(cmd) = cmd {
                        let _ = tx.send(cmd);
                    }
                }
                Err(e) => self.log(Kind::Error, format!("Voice: {e}")),
            }
        }
    }

    /// Record until you pause, and say what you said.
    fn hear(&self, model: &mut Option<whisper::Whisper>) -> Result<String, String> {
        let whisper = match model {
            Some(w) => w,
            None => {
                let dir = whisper::models_dir()?;
                if !whisper::downloaded(&dir) {
                    self.log(Kind::Info, format!("Downloading Whisper for speech (250 MB, once) to {}", dir.display()));
                }
                whisper::WEIGHTS.fetch(&dir)?;
                model.insert(whisper::Whisper::load(&dir)?)
            }
        };
        self.show(|s| s.hearing = Hearing::Listening);
        let max = Duration::from_secs(whisper::MAX_SECONDS as u64);
        let (mut samples, ended) = audio::record(&|| self.0.done.load(Ordering::SeqCst), max)?;
        if ended == audio::Ended::NothingSaid {
            return Ok(String::new());
        }
        samples.truncate(whisper::MAX_SECONDS * whisper::SAMPLE_RATE);
        self.show(|s| s.hearing = Hearing::Transcribing);
        let language = self.0.settings.lock().unwrap().language.clone();
        Ok(whisper.transcribe(&samples, Some(&language).filter(|l| !l.is_empty()).map(String::as_str))?.text)
    }

    /// Say each new `tell` (Cube's messages and questions) while Speak is on,
    /// except over the microphone.
    fn mouth(&self) {
        let mut seen = self.0.shared.lock().unwrap().log_end();
        loop {
            std::thread::sleep(Duration::from_millis(100));
            let said: Vec<String> = {
                let s = self.0.shared.lock().unwrap();
                let said = s.entries_from(seen).filter(|(_, e)| e.kind == Kind::Tell).map(|(_, e)| e.text.clone()).collect();
                seen = s.log_end();
                said
            };
            let settings = self.0.settings.lock().unwrap().clone();
            if !settings.speak {
                continue;
            }
            for text in said {
                if self.0.shared.lock().unwrap().hearing != Hearing::Off {
                    break;
                }
                self.0.hush.store(false, Ordering::SeqCst);
                self.show(|s| s.speaking = true);
                let spoke = speak::speak(&text, &settings.speech, &|| self.0.hush.load(Ordering::SeqCst));
                self.show(|s| s.speaking = false);
                if let Err(e) = spoke {
                    self.log(Kind::Error, format!("Voice: {e}"));
                    break;
                }
            }
        }
    }
}

/// `cube hear [FILE.wav]`: what Whisper makes of a recording, or of what you say now.
pub fn hear_cmd(file: Option<&str>) -> Result<(), String> {
    let dir = whisper::models_dir()?;
    if !whisper::downloaded(&dir) {
        eprintln!("Downloading Whisper (250 MB, once) to {}", dir.display());
    }
    whisper::WEIGHTS.fetch(&dir)?;
    let mut model = whisper::Whisper::load(&dir)?;
    let mut samples = match file {
        Some(f) => {
            let (pcm, rate) = audio::wav(&std::fs::read(f).map_err(|e| format!("{f}: {e}"))?).map_err(|e| format!("{f}: {e}"))?;
            let pcm: Vec<f32> = pcm.iter().map(|&s| s as f32 / 32768.0).collect();
            audio::resample(&pcm, rate, whisper::SAMPLE_RATE as u32)
        }
        None => {
            eprintln!("Listening: speak, then pause.");
            let (samples, ended) = audio::record(&|| false, Duration::from_secs(whisper::MAX_SECONDS as u64))?;
            if ended == audio::Ended::NothingSaid {
                return Err("Heard nothing".into());
            }
            samples
        }
    };
    let max = whisper::MAX_SECONDS * whisper::SAMPLE_RATE;
    if samples.len() > max {
        eprintln!("Only the first {} s are read", whisper::MAX_SECONDS);
        samples.truncate(max);
    }
    let language = Config::load().voice_language.trim().to_string();
    let t = std::time::Instant::now();
    let heard = model.transcribe(&samples, Some(language.as_str()).filter(|l| !l.is_empty()))?;
    if heard.text.is_empty() {
        eprintln!("Heard nothing");
    } else {
        println!("{}", heard.text);
    }
    eprintln!("{} ms{}", t.elapsed().as_millis(), if heard.complete { "" } else { " · cut off: longer than Whisper's budget" });
    Ok(())
}

/// `cube speak TEXT...`: say it with the voice in Settings.
pub fn speak_cmd(text: &str) -> Result<(), String> {
    if text.trim().is_empty() {
        return Err("missing TEXT".into());
    }
    speak::speak(text, &Settings::of(&Config::load()).speech, &|| false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listen_starts_then_ends_the_recording() {
        let shared = Arc::new(Mutex::new(Shared::new()));
        let (voice, asks) = Voice::new(shared.clone(), &Config::default());
        voice.listen();
        assert_eq!(shared.lock().unwrap().hearing, Hearing::Preparing);
        assert!(voice.0.hush.load(Ordering::SeqCst), "the voice stops talking over you");
        // A second press while it gets ready isn't a second recording.
        voice.listen();
        assert_eq!(asks.try_iter().count(), 1);
        shared.lock().unwrap().hearing = Hearing::Listening;
        voice.listen();
        assert!(voice.0.done.load(Ordering::SeqCst));
        assert_eq!(asks.try_iter().count(), 0);
    }
}
