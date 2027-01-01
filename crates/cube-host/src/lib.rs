//! What runs around Cube's engine in any frontend: the voice, the settings, and
//! the socket other apps connect to. A frontend (the TUI, `cube ambient`, a desktop
//! app) calls `start`, runs the engine on its main thread with
//! `ambient::run_until_quit`, and talks to it through `Host::cube` from any other.

pub mod serve;
mod settings;
mod sock;
pub mod voice;

use cube_core::ambient::{self, Handle, Link};
use cube_core::config::Config;

pub use settings::Settings;
pub use voice::Voice;

/// A running Cube's frontend side. Keep it while Cube runs: dropping it
/// closes the app socket, ends every connection, and stops the voice.
pub struct Host {
    /// What every frontend holds: what Cube shows, and how to tell it things.
    pub cube: Handle,
    pub voice: Voice,
    pub settings: Settings,
    serving: serve::Door,
}

impl Host {
    /// Why apps couldn't connect to this Cube when it started: another one has
    /// the socket, say.
    pub fn refused(&self) -> Option<&str> {
        self.serving.refused()
    }
}

/// Start the voice and the app socket; the `Link` is the engine's end.
pub fn start(cfg: &Config) -> (Host, Link) {
    let (cube, rx) = ambient::channel();
    if let Err(e) = cube_core::config::make_private() {
        cube.shared.lock().push_log(ambient::Entry::status(ambient::clock(), ambient::Kind::Error, format!("Couldn’t close the settings folder to other users: {e}")));
    }
    let voice = voice::start(cube.clone(), cfg);
    let settings = Settings::new(cube.clone(), voice.clone(), cfg);
    let link = Link::new(&cube, rx).with_settings(settings.keeper());
    let serving = serve::keep_open(cube.clone(), voice.clone(), settings.clone());
    (Host { cube, voice, settings, serving }, link)
}

impl Drop for Host {
    fn drop(&mut self) {
        self.voice.end();
        // `serving` goes next, closing the socket.
    }
}
