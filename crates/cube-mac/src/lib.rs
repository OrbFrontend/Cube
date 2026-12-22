//! macOS platform layer for Cube: accessibility tree, (later) capture and ghost input.
#![cfg(target_os = "macos")]

use std::time::{Duration, Instant};

pub mod ax;
pub mod clipboard;
pub mod input;
pub use cube_ocr as ocr;
pub mod overlay;
pub mod screen;
pub mod session;
pub mod watch;

/// Once, first thing in main. Nothing to set up on macOS.
pub fn init() {}

/// Poll `done` every `step` until it holds (true) or `timeout` passes (false).
fn wait_until(timeout: Duration, step: Duration, mut done: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    loop {
        if done() {
            return true;
        }
        if start.elapsed() > timeout {
            return false;
        }
        std::thread::sleep(step);
    }
}
