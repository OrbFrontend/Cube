//! Windows platform layer for Cube: the same modules and functions as
//! cube-mac and cube-linux, so cube-cli works on top of any of them (the
//! contract: cube-platform's `contract.rs`). Win32 for windows, capture and input,
//! UI Automation for the accessibility tree, WinRT for OCR. Lab note 20.
//!
//! Coordinates are physical pixels of the virtual screen: Cube is per-monitor
//! DPI aware (`init`), so window rects, the cursor, UI Automation and captures
//! all agree, on every monitor and scale.
#![cfg(windows)]

pub mod ax;
pub mod clipboard;
mod dup;
mod grants;
pub mod input;
pub mod ocr;
pub use cube_frame::{files, output};
pub mod overlay;
pub mod sandbox;
pub mod screen;
pub mod session;
pub mod shell;
pub mod watch;
mod win;

/// Once, first thing in main: per-monitor DPI awareness (v2), so Windows
/// doesn't scale coordinates behind Cube's back. Fails harmlessly when a
/// manifest already set it.
pub fn init() {
    use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
}
