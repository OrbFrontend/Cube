//! Linux platform layer for Cube: the same modules and functions as
//! cube-mac, so cube-cli works on top of either. Window access goes through a
//! desktop route (`desk`: KDE, X11, or any Wayland desktop with portals).
//! Routes and their measured behaviour: lab notes 12, 13 and 15.
#![cfg(target_os = "linux")]

pub mod ax;
mod bus;
mod cast;
pub mod clipboard;
mod desk;
pub mod files;
mod generic;
mod hypr;
pub mod input;
mod keymap;
mod kwin;
pub use cube_ocr as ocr;
pub use cube_frame::output;
pub mod overlay;
mod portal;
mod pw;
pub mod sandbox;
pub mod screen;
pub mod session;
pub mod shortcuts;
mod toplevel;
mod vinput;
pub mod watch;
mod wlcopy;
mod x11;

/// Once, first thing in main. Nothing to set up on Linux.
pub fn init() {}
