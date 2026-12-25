//! Talking with Cube. Ctrl+T in the TUI, or `listen` from an app, records
//! what you say until you pause (or press it again); Whisper turns it into
//! text, which reaches Cube as if typed: a reply when Cube asked a question,
//! else a message. With Speak on, what Cube tells you and asks is said aloud.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cube_core::ambient::{self, Entry, Handle, Hearing, Kind};
use cube_core::config::Config;
use cube_voice::speak::{self, Speech};
use cube_voice::{audio, whisper};

/// The frontends' handle on the microphone and the voice.
#[derive(Clone)]
pub struct Voice(Arc<Inner>);

struct Inner {
    cube: Handle,
    settings: Mutex<Settings>,
    listen: Sender<()>,
    /// You're done talking: end the recording now.
    done: AtomicBool,
    /// Stop saying what's being said.
    hush: AtomicBool,
    /// The listening asked for may download Whisper (250 MB) if it must.
    may_download: AtomicBool,
    /// The voice is no longer wanted: its threads end.
    stopped: AtomicBool,
}

#[derive(Clone, Default)]
struct Settings {
    speak: bool,
    speech: Speech,
    language: String,
}

impl Settings {
    fn of(c: &Config) -> Self {
        Self { speak: c.speak, speech: speech(c), language: c.voice_language.trim().to_string() }
    }
}

/// How replies are spoken, from the settings.
pub fn speech(c: &Config) -> Speech {
    Speech { url: c.speech_url.clone(), key: c.speech_key.clone(), model: c.speech_model.clone(), voice: c.speech_voice.clone() }
}

/// Whether Whisper is downloaded: the first `listen` downloads it otherwise.
pub fn downloaded() -> bool {
    whisper::models_dir().is_ok_and(|d| whisper::downloaded(&d))
}

/// Start the voice: one thread to listen when asked, one to speak.
pub fn start(cube: Handle, cfg: &Config) -> Voice {
    let (voice, asks) = Voice::new(cube, cfg);
    let ear = voice.clone();
    std::thread::spawn(move || ear.ear(asks));
    let mouth = voice.clone();
    std::thread::spawn(move || mouth.mouth());
    voice
}

impl Voice {
    fn new(cube: Handle, cfg: &Config) -> (Self, Receiver<()>) {
        let (listen, asks) = mpsc::channel();
        let inner = Inner { cube, settings: Mutex::new(Settings::of(cfg)), listen, done: AtomicBool::new(false), hush: AtomicBool::new(false), may_download: AtomicBool::new(false), stopped: AtomicBool::new(false) };
        (Self(Arc::new(inner)), asks)
    }

    /// A voice that never runs, for tests of what holds one.
    #[doc(hidden)]
    pub fn idle(cube: Handle) -> Self {
        Self::new(cube, &Config::default()).0
    }

    /// Take changed settings.
    pub fn set(&self, cfg: &Config) {
        *self.0.settings.lock().unwrap() = Settings::of(cfg);
    }

    /// Start listening, hushing the voice first. While listening: stop, and
    /// send what was said. Whisper is downloaded (250 MB, once) only if
    /// `may_download`: else, until it is, listening fails and says why.
    pub fn listen(&self, may_download: bool) {
        let mut s = self.0.cube.shared.lock();
        match s.hearing {
            Hearing::Listening => self.0.done.store(true, Ordering::SeqCst),
            Hearing::Off => {
                self.0.hush.store(true, Ordering::SeqCst);
                self.0.done.store(false, Ordering::SeqCst);
                self.0.may_download.store(may_download, Ordering::SeqCst);
                s.hearing = Hearing::Preparing;
                let _ = self.0.listen.send(());
            }
            Hearing::Preparing | Hearing::Transcribing => {}
        }
    }

    /// Stop saying what's being said.
    pub fn hush(&self) {
        self.0.hush.store(true, Ordering::SeqCst);
    }

    /// End the voice's threads (what is being said or heard is cut short).
    pub fn stop(&self) {
        self.0.stopped.store(true, Ordering::SeqCst);
        self.0.hush.store(true, Ordering::SeqCst);
        self.0.done.store(true, Ordering::SeqCst);
        let _ = self.0.listen.send(());
    }

    fn log(&self, kind: Kind, text: String) {
        self.0.cube.shared.lock().push_log(Entry::new(ambient::clock(), kind, text));
    }

    fn hearing(&self, h: Hearing) {
        self.0.cube.shared.lock().hearing = h;
    }

    fn ear(&self, asks: Receiver<()>) {
        let mut model = None;
        for () in asks {
            if self.0.stopped.load(Ordering::SeqCst) {
                return;
            }
            let heard = self.hear(&mut model);
            self.hearing(Hearing::Off);
            // Stopped while listening: what was heard goes nowhere.
            if self.0.stopped.load(Ordering::SeqCst) {
                return;
            }
            match heard {
                Ok(text) if text.is_empty() => self.log(Kind::Info, "Heard nothing".into()),
                Ok(text) => {
                    if let Err(e) = self.0.cube.input(&text) {
                        self.log(Kind::Error, format!("Voice: {e}"));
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
                if !self.0.may_download.load(Ordering::SeqCst) {
                    whisper::WEIGHTS.verify(&dir).map_err(|e| format!("{e}: Whisper has to be downloaded first (250 MB)"))?;
                } else {
                    if !whisper::downloaded(&dir) {
                        self.log(Kind::Info, format!("Downloading Whisper for speech (250 MB, once) to {}", dir.display()));
                    }
                    whisper::WEIGHTS.fetch(&dir)?;
                }
                model.insert(whisper::Whisper::load(&dir)?)
            }
        };
        self.hearing(Hearing::Listening);
        let max = Duration::from_secs(whisper::MAX_SECONDS as u64);
        let (mut samples, ended) = audio::record(&|| self.0.done.load(Ordering::SeqCst), max)?;
        if ended == audio::Ended::NothingSaid {
            return Ok(String::new());
        }
        samples.truncate(whisper::MAX_SECONDS * whisper::SAMPLE_RATE);
        self.hearing(Hearing::Transcribing);
        let language = self.0.settings.lock().unwrap().language.clone();
        let heard = whisper.transcribe(&samples, Some(&language).filter(|l| !l.is_empty()).map(String::as_str))?;
        if !heard.complete {
            self.log(Kind::Info, "Voice: what you said was cut off, longer than Whisper's budget: only the start is sent".into());
        }
        Ok(heard.text)
    }

    /// How to say Cube's words aloud now, if they are to be: Speak is on, and
    /// no connected app says them in a voice of its own.
    fn aloud(&self) -> Option<Speech> {
        let settings = self.0.settings.lock().unwrap();
        (settings.speak && !self.0.cube.app_speaks()).then(|| settings.speech.clone())
    }

    /// Say each new `tell` (Cube's messages and questions) while Speak is on,
    /// except over the microphone.
    fn mouth(&self) {
        let board = &self.0.cube.shared;
        let (mut version, mut seen) = (board.version(), board.lock().log_end());
        while !self.0.stopped.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(100));
            if board.version() == version {
                continue;
            }
            let said: Vec<String> = {
                let s = board.lock();
                version = board.version();
                let said = s.entries_from(seen).filter(|(_, e)| e.kind == Kind::Tell && !e.restored).map(|(_, e)| e.text.clone()).collect();
                seen = s.log_end();
                said
            };
            let Some(speech) = self.aloud() else { continue };
            for text in said {
                if board.lock().hearing != Hearing::Off || self.0.stopped.load(Ordering::SeqCst) {
                    break;
                }
                self.0.hush.store(false, Ordering::SeqCst);
                // `stop` sets `stopped` before `hush`: seen clear here, its hush still comes.
                if self.0.stopped.load(Ordering::SeqCst) {
                    break;
                }
                board.lock().speaking = true;
                let spoke = speak::speak(&text, &speech, &|| self.0.hush.load(Ordering::SeqCst));
                board.lock().speaking = false;
                if let Err(e) = spoke {
                    self.log(Kind::Error, format!("Voice: {e}"));
                    break;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A pet with a voice of its own isn't talked over.
    #[test]
    fn quiet_while_an_app_speaks() {
        let (cube, _rx) = ambient::channel();
        let (voice, _asks) = Voice::new(cube.clone(), &Config { speak: true, ..Config::default() });
        assert!(voice.aloud().is_some());
        cube.frontends.lock().unwrap().push(ambient::Frontend { speaks: true, ..Default::default() });
        assert!(voice.aloud().is_none());
        cube.frontends.lock().unwrap().clear();
        assert!(voice.aloud().is_some(), "Cube's own voice is back once it leaves");
        voice.set(&Config::default());
        assert!(voice.aloud().is_none(), "off in Settings");
    }

    #[test]
    fn listen_starts_then_ends_the_recording() {
        let (cube, _rx) = ambient::channel();
        let (voice, asks) = Voice::new(cube.clone(), &Config::default());
        voice.listen(true);
        assert_eq!(cube.shared.lock().hearing, Hearing::Preparing);
        assert!(voice.0.hush.load(Ordering::SeqCst), "the voice stops talking over you");
        // A second press while it gets ready isn't a second recording.
        voice.listen(true);
        assert_eq!(asks.try_iter().count(), 1);
        cube.shared.lock().hearing = Hearing::Listening;
        voice.listen(true);
        assert!(voice.0.done.load(Ordering::SeqCst));
        assert_eq!(asks.try_iter().count(), 0);
    }
}
