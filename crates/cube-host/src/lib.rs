//! What runs around Cube's engine in any frontend: the voice, and the socket
//! other apps connect to. A frontend (the TUI, `cube ambient`, a desktop
//! app) calls `start`, runs the engine on its main thread with
//! `ambient::run_until_quit` (or `ambient::run`), and talks to it through
//! `Host::cube` from any other.

pub mod serve;
mod sock;
pub mod voice;

use cube_core::ambient::{self, Handle, Link};
use cube_core::config::Config;

pub use voice::Voice;

/// A running Cube's frontend side. Keep it while Cube runs: dropping it
/// closes the app socket, ends every connection, and stops the voice.
pub struct Host {
    /// What every frontend holds: what Cube shows, and how to tell it things.
    pub cube: Handle,
    pub voice: Voice,
    _serving: Option<serve::Serving>,
}

/// Start the voice and the app socket; the `Link` is the engine's end.
pub fn start(cfg: &Config) -> (Host, Link) {
    let (cube, rx) = ambient::channel();
    if let Err(e) = cube_core::config::make_private() {
        cube.shared.lock().push_log(ambient::Entry { clock: ambient::clock(), kind: ambient::Kind::Error, text: format!("Could not close the settings folder to other users: {e}") });
    }
    let link = Link::new(&cube, rx);
    let voice = voice::start(cube.clone(), cfg);
    let serving = serve::open(cube.clone(), voice.clone());
    (Host { cube, voice, _serving: serving }, link)
}

impl Drop for Host {
    fn drop(&mut self) {
        self.voice.stop();
        // `_serving` goes next, closing the socket.
    }
}
