//! Talking with Cube. Ctrl+T in the TUI, or `listen` from an app, records
//! what you say until you pause (or press it again); TinyASR turns it into
//! text, which reaches Cube as if typed: a reply when Cube asked a question,
//! else a message. With Speak on, what Cube tells you and asks is said aloud.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use cube_core::ambient::{self, Entry, Handle, Hearing, Kind};
use cube_core::config::Config;
use cube_voice::speak::{self, Speech};
use cube_voice::audio::{self, Moment};
use cube_voice::tinyasr::{self, Cancel, NotRead, Pack, Pinned, TinyAsr, Transcript};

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
    /// The listening asked for may download what it needs of TinyASR.
    may_download: AtomicBool,
    /// The voice is no longer wanted: its threads end.
    stopped: AtomicBool,
    /// The thread that speaks.
    mouth: Mutex<Option<JoinHandle<()>>>,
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

/// Start the voice: one thread to listen when asked, one to speak.
pub fn start(cube: Handle, cfg: &Config) -> Voice {
    let (voice, asks) = Voice::new(cube, cfg);
    let ear = voice.clone();
    std::thread::spawn(move || ear.ear(asks));
    let mouth = voice.clone();
    let mouth = std::thread::spawn(move || mouth.mouth());
    *voice.0.mouth.lock().unwrap() = Some(mouth);
    voice
}

/// How long quitting waits for the voice to fall silent.
const ENDS_WITHIN: Duration = Duration::from_millis(500);

const TO_DOWNLOAD: &str = "it has to be downloaded first (about 40 MB)";

/// Why there is no transcript.
#[derive(Debug, PartialEq)]
enum NotHeard {
    /// The files every language needs are missing or damaged.
    Damaged(String),
    /// What was said is in a language of this pack, which is missing or damaged.
    Needs(&'static Pack, Vec<f32>),
    Failed(String),
}

/// A recording to transcribe, and where the text goes.
type Job = (Vec<f32>, Arc<Cancel>, Sender<Result<Transcript, NotHeard>>);

/// Record with `record` and transcribe what was said; None: nothing was.
/// The model loads (once) and runs on a thread of its own. It starts on each
/// pause that may be the end: if it was, the text is ready sooner; if you go
/// on, that run is cancelled, and ends after the piece it is at.
/// `record` gets a flag that says loading failed: end the recording then.
fn listen<M: Send>(
    model: &mut Option<M>,
    load: impl FnOnce() -> Result<M, NotHeard> + Send,
    transcribe: impl Fn(&mut M, &[f32], &Cancel) -> Result<Transcript, NotRead> + Send,
    record: impl FnOnce(&AtomicBool, &mut dyn FnMut(Moment)) -> Result<(Vec<f32>, audio::Ended), String>,
) -> Result<Option<Transcript>, NotHeard> {
    let failed = &AtomicBool::new(false);
    let (jobs, todo) = mpsc::channel::<Job>();
    std::thread::scope(|s| {
        let worker = s.spawn(move || {
            let model = match model {
                Some(m) => m,
                None => model.insert(load().inspect_err(|_| failed.store(true, Ordering::SeqCst))?),
            };
            for (samples, cancel, text) in todo {
                let heard = transcribe(model, &samples, &cancel).map_err(|e| match e {
                    NotRead::Needs(pack) => NotHeard::Needs(pack, samples),
                    NotRead::Failed(e) => NotHeard::Failed(e),
                });
                let _ = text.send(heard);
            }
            Ok(())
        });
        let start = |samples| {
            let (cancel, (tx, rx)) = (Arc::new(Cancel::default()), mpsc::channel());
            // Fails only once loading did: `text` then says so.
            let _ = jobs.send((samples, cancel.clone(), tx));
            (cancel, rx)
        };
        let mut draft: Option<(Arc<Cancel>, Receiver<_>)> = None;
        let recorded = record(failed, &mut |m| {
            if let Some((cancel, _)) = draft.take() {
                cancel.cancel();
            }
            if let Moment::Pause(samples) = m {
                draft = Some(start(samples));
            }
        });
        let text = match recorded {
            Ok((samples, ended)) if ended != audio::Ended::NothingSaid => {
                let (_, text) = draft.unwrap_or_else(|| start(samples));
                Ok(text.recv().ok())
            }
            other => {
                if let Some((cancel, _)) = draft {
                    cancel.cancel();
                }
                other.map(|_| None).map_err(NotHeard::Failed)
            }
        };
        drop(jobs);
        // Why loading failed comes first: the recording ended for it.
        worker.join().unwrap_or_else(|_| Err(NotHeard::Failed("TinyASR stopped working".into())))?;
        text.and_then(Option::transpose)
    })
}

impl Voice {
    fn new(cube: Handle, cfg: &Config) -> (Self, Receiver<()>) {
        let (listen, asks) = mpsc::channel();
        let inner = Inner { cube, settings: Mutex::new(Settings::of(cfg)), listen, done: AtomicBool::new(false), hush: AtomicBool::new(false), may_download: AtomicBool::new(false), stopped: AtomicBool::new(false), mouth: Mutex::default() };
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
    /// send what was said. TinyASR (about 40 MB) and packs for more languages
    /// are downloaded, once, only if `may_download`: else, until they are,
    /// listening fails and says why.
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

    /// Whether listening can start without a download.
    pub fn downloaded(&self) -> bool {
        let language = self.0.settings.lock().unwrap().language.clone();
        tinyasr::models_dir().is_ok_and(|d| tinyasr::downloaded(&d, &language))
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

    /// `stop`, and wait until nothing is said any more, at most `ENDS_WITHIN`:
    /// the system voice is a process of its own, and would talk on after Cube.
    pub fn end(&self) {
        self.stop();
        let mouth = self.0.mouth.lock().unwrap();
        let Some(mouth) = mouth.as_ref() else { return };
        mouth.thread().unpark();
        let since = Instant::now();
        while !mouth.is_finished() && since.elapsed() < ENDS_WITHIN {
            std::thread::sleep(Duration::from_millis(5));
        }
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

    /// Record until you pause, and say what you said. The microphone opens at
    /// once: TinyASR loads meanwhile. Only a download comes before it, or after
    /// it if you turn out to speak a language whose pack isn't there.
    fn hear(&self, model: &mut Option<TinyAsr>) -> Result<String, String> {
        let dir = tinyasr::models_dir()?;
        let language = self.0.settings.lock().unwrap().language.clone();
        if !tinyasr::downloaded(&dir, &language) {
            self.download(&dir, "TinyASR for speech (about 40 MB, once)", &[&tinyasr::SHARED, &tinyasr::expected(&language).weights])?;
        }
        let heard = match self.record(model, &dir, &language) {
            // Found damaged while you talked: what you said is lost.
            Err(NotHeard::Damaged(_)) if self.0.may_download.load(Ordering::SeqCst) => {
                self.hearing(Hearing::Preparing);
                self.download(&dir, "TinyASR again", &[&tinyasr::SHARED])?;
                self.0.done.store(false, Ordering::SeqCst);
                // `stop` sets `stopped` before `done`: seen clear here, its `done` still comes.
                if self.0.stopped.load(Ordering::SeqCst) {
                    return Ok(String::new());
                }
                self.log(Kind::Info, "Voice: TinyASR is repaired, say it again".into());
                self.record(model, &dir, &language)
            }
            heard => heard,
        };
        match heard {
            Ok(heard) => Ok(heard.map(|h| h.text).unwrap_or_default()),
            // What you said is kept meanwhile.
            Err(NotHeard::Needs(pack, samples)) => {
                self.hearing(Hearing::Preparing);
                self.download(&dir, &format!("TinyASR's language pack {} (about 35 MB, once)", pack.name), &[&pack.weights])?;
                self.hearing(Hearing::Transcribing);
                let model = model.as_mut().expect("loaded: it named the pack");
                Ok(model.transcribe(&samples, &language, &Cancel::default()).map_err(|e| e.to_string())?.text)
            }
            Err(NotHeard::Damaged(e)) => Err(format!("{e}: {TO_DOWNLOAD}")),
            Err(NotHeard::Failed(e)) => Err(e),
        }
    }

    /// Fetch the files of `weights` that are missing or damaged, if the
    /// listening asked for may.
    fn download(&self, dir: &Path, what: &str, weights: &[&Pinned]) -> Result<(), String> {
        if !self.0.may_download.load(Ordering::SeqCst) {
            return weights.iter().try_for_each(|w| w.verify(dir)).map_err(|e| format!("{e}: {TO_DOWNLOAD}"));
        }
        self.log(Kind::Info, format!("Downloading {what} to {}", dir.display()));
        weights.iter().try_for_each(|w| w.fetch(dir))
    }

    fn record(&self, model: &mut Option<TinyAsr>, dir: &Path, language: &str) -> Result<Option<Transcript>, NotHeard> {
        let load = || {
            tinyasr::SHARED.verify(dir).map_err(NotHeard::Damaged)?;
            let mut model = TinyAsr::load(dir).map_err(NotHeard::Failed)?;
            model.prepare(language);
            Ok(model)
        };
        let transcribe = |w: &mut TinyAsr, samples: &[f32], cancel: &Cancel| w.transcribe(samples, language, cancel);
        self.hearing(Hearing::Listening);
        let recorder = |failed: &AtomicBool, on: &mut dyn FnMut(Moment)| {
            let recorded = audio::record(&|| self.0.done.load(Ordering::SeqCst) || failed.load(Ordering::SeqCst), audio::LONGEST, on);
            self.hearing(Hearing::Transcribing);
            if matches!(recorded, Ok((_, audio::Ended::TimeUp))) {
                self.log(Kind::Info, format!("Voice: Cube listens for {} minutes at most, and sends what you said until now", audio::LONGEST.as_secs() / 60));
            }
            recorded
        };
        listen(model, load, transcribe, recorder)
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
            // `end` wakes it.
            std::thread::park_timeout(Duration::from_millis(100));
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
    use cube_voice::audio::Ended;

    /// `listen` with a model that says how many samples it got, and takes
    /// until it is cancelled for an odd number. Also what it ran on.
    fn listened(
        model: &mut Option<()>,
        load: impl FnOnce() -> Result<(), NotHeard> + Send,
        record: impl FnOnce(&AtomicBool, &mut dyn FnMut(Moment)) -> Result<(Vec<f32>, Ended), String>,
    ) -> (Result<Option<String>, NotHeard>, Vec<usize>) {
        let runs = Mutex::new(vec![]);
        let transcribe = |_: &mut (), samples: &[f32], cancel: &Cancel| {
            runs.lock().unwrap().push(samples.len());
            while samples.len() % 2 == 1 {
                if cancel.cancelled() {
                    return Err(NotRead::Failed("cancelled".into()));
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            if samples.len() == 6 {
                return Err(NotRead::Needs(tinyasr::expected("fr")));
            }
            Ok(Transcript { text: samples.len().to_string(), language: "en" })
        };
        let heard = listen(model, load, transcribe, record).map(|t| t.map(|t| t.text));
        (heard, runs.into_inner().unwrap())
    }

    fn said(n: usize) -> Vec<f32> {
        vec![0.1; n]
    }

    #[test]
    fn talking_ends_before_the_model_is_there() {
        let mut model = None;
        let slow = || {
            std::thread::sleep(Duration::from_millis(100));
            Ok(())
        };
        let (heard, runs) = listened(&mut model, slow, |_, on| {
            on(Moment::Pause(said(4)));
            Ok((said(10), Ended::Paused))
        });
        assert_eq!((heard, runs), (Ok(Some("4".into())), vec![4]));
        assert!(model.is_some(), "kept for the next time");
    }

    #[test]
    fn a_model_that_cant_load_ends_the_recording() {
        let mut model = None;
        let (heard, runs) = listened(&mut model, || Err(NotHeard::Damaged("bad file".into())), |failed, on| {
            on(Moment::Pause(said(4)));
            while !failed.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(1));
            }
            Ok((said(10), Ended::Stopped))
        });
        assert_eq!((heard, runs), (Err(NotHeard::Damaged("bad file".into())), vec![]));
        assert!(model.is_none());
    }

    #[test]
    fn what_was_said_is_kept_when_its_language_needs_a_pack() {
        let (heard, _) = listened(&mut Some(()), || Ok(()), |_, _| Ok((said(6), Ended::Paused)));
        assert_eq!(heard, Err(NotHeard::Needs(tinyasr::expected("fr"), said(6))));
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
