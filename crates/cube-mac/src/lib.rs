//! macOS platform layer for Cube: accessibility tree, (later) capture and ghost input.
#![cfg(target_os = "macos")]

pub mod ax;
pub mod clipboard;
pub mod input;
mod keys;
pub mod left;
pub use cube_ocr as ocr;
pub use cube_frame::{files, output};
pub mod overlay;
pub mod sandbox;
pub mod screen;
pub mod session;
pub mod watch;

/// Once, first thing in main. Nothing to set up on macOS.
pub fn init() {}
