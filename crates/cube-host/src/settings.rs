//! The settings of this Cube, for all its frontends: the TUI and connected
//! apps change them here, so that each keeps the others' changes. The file
//! and the voice follow each change; the engine, once it is sent.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};

use cube_core::ambient::Handle;
use cube_core::config::Config;
use cube_core::settings::Keeper;

use crate::voice::Voice;

#[derive(Clone)]
pub struct Settings(Arc<Inner>);

struct Inner {
    cube: Handle,
    voice: Voice,
    now: Mutex<Now>,
    version: AtomicU64,
    /// Off for tests and rehearsals: never over the user's.
    on_disk: bool,
}

struct Now {
    cfg: Config,
    /// As last read or saved: what differs is this Cube's change.
    saved: Config,
}

/// The settings after a change.
pub struct Changed {
    pub cfg: Config,
    pub version: u64,
    /// Why they couldn't be saved. They count all the same, until Cube quits.
    pub unsaved: Option<String>,
}

impl Settings {
    pub(crate) fn new(cube: Handle, voice: Voice, cfg: &Config) -> Self {
        Self::with(cube, voice, cfg, true)
    }

    /// Settings that are never saved, for tests and rehearsals.
    #[doc(hidden)]
    pub fn in_memory(cube: Handle, voice: Voice, cfg: &Config) -> Self {
        Self::with(cube, voice, cfg, false)
    }

    fn with(cube: Handle, voice: Voice, cfg: &Config, on_disk: bool) -> Self {
        let now = Mutex::new(Now { cfg: cfg.clone(), saved: cfg.clone() });
        Self(Arc::new(Inner { cube, voice, now, version: AtomicU64::new(1), on_disk }))
    }

    /// The engine's way to them, for what the model changes.
    pub(crate) fn keeper(&self) -> impl Keeper + use<> {
        Reached(Arc::downgrade(&self.0))
    }

    /// Counts up with each change.
    pub fn version(&self) -> u64 {
        self.0.version.load(Ordering::SeqCst)
    }

    /// The settings now, and their version.
    pub fn now(&self) -> (Config, u64) {
        let now = self.0.now.lock().unwrap();
        (now.cfg.clone(), self.version())
    }

    /// Change them, from what they are now. The engine hears of it with `send`.
    pub fn change(&self, to: impl FnOnce(&Config) -> Result<Config, String>) -> Result<Changed, String> {
        let mut now = self.0.now.lock().unwrap();
        let cfg = to(&now.cfg)?;
        let mut unsaved = None;
        if cfg != now.cfg {
            if self.0.on_disk {
                unsaved = cfg.save(&now.saved).err();
            }
            if unsaved.is_none() {
                now.saved = cfg.clone();
            }
            self.0.voice.set(&cfg);
            now.cfg = cfg.clone();
            self.0.version.fetch_add(1, Ordering::SeqCst);
            // Apps see the version in `status`.
            self.0.cube.shared.touch();
        }
        Ok(Changed { cfg, version: self.version(), unsaved })
    }

    /// Have the engine take them as they are now. Under the lock, so that the
    /// last to get there is the newest.
    pub fn send(&self) -> Result<(), String> {
        let now = self.0.now.lock().unwrap();
        self.0.cube.configure(now.cfg.clone())
    }
}

/// The settings as the engine has them: it ends once every frontend is gone,
/// so it must not keep their `Handle`.
struct Reached(Weak<Inner>);

impl Reached {
    fn settings(&self) -> Result<Settings, String> {
        self.0.upgrade().map(Settings).ok_or_else(|| "Cube is closing".into())
    }
}

impl Keeper for Reached {
    fn now(&self) -> Result<Config, String> {
        Ok(self.settings()?.now().0)
    }

    fn change(&self, to: &dyn Fn(&Config) -> Result<Config, String>) -> Result<Option<String>, String> {
        let settings = self.settings()?;
        let was = settings.version();
        let changed = settings.change(to)?;
        if changed.version != was {
            settings.send()?;
        }
        Ok(changed.unsaved)
    }
}

#[cfg(test)]
mod tests {
    use cube_core::ambient::{self, Cmd};

    use super::*;

    /// What the model changes reaches the engine, and the way there doesn't
    /// keep Cube open.
    #[test]
    fn the_engine_changes_them_for_everyone() {
        let (cube, rx) = ambient::channel();
        let settings = Settings::in_memory(cube.clone(), Voice::idle(cube.clone()), &Config::default());
        let keeper = settings.keeper();
        let speaks = |now: &Config| Ok(Config { speak: true, ..now.clone() });
        assert_eq!(keeper.change(&speaks), Ok(None));
        assert!(settings.now().0.speak && keeper.now().unwrap().speak);
        assert!(matches!(rx.try_recv(), Ok(Cmd::Config(c)) if c.speak));
        assert_eq!(keeper.change(&speaks), Ok(None));
        assert!(rx.try_recv().is_err(), "nothing changed");
        drop((settings, cube));
        assert!(keeper.now().is_err() && matches!(rx.try_recv(), Err(std::sync::mpsc::TryRecvError::Disconnected)));
    }
}
