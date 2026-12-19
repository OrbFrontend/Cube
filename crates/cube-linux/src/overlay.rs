//! The ghost cursor. On macOS a click-through window shows where Cube is
//! about to act. The Wayland version (a layer-shell overlay) isn't built yet:
//! `Overlay::new` returns None, which callers already handle, and `pump`
//! just waits (there is no UI run loop to turn).

pub struct Overlay;

/// Wait `secs` (macOS turns the AppKit run loop here).
pub fn pump(secs: f64) {
    std::thread::sleep(std::time::Duration::from_secs_f64(secs.max(0.0)));
}

impl Overlay {
    pub fn new() -> Option<Self> {
        None
    }
    pub fn show(&mut self, _x: f64, _y: f64, _text: &str, _borrowing: bool) {}
    pub fn pulse(&self) {}
    pub fn hide(&mut self) {}
}
