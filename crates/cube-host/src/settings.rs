//! The settings of this Cube, for all its frontends: the TUI and connected
//! apps change them here, so that each keeps the others' changes. The file
//! and the voice follow each change; the engine, once it is sent.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use cube_core::ambient::Handle;
use cube_core::config::Config;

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
