//! The platform layer for the OS Cube is built for: cube-mac, cube-linux or
//! cube-windows, under one name. `contract.rs` says what each must provide.

#[cfg(target_os = "macos")]
pub use cube_mac::*;
#[cfg(target_os = "linux")]
pub use cube_linux::*;
#[cfg(windows)]
pub use cube_windows::*;

mod contract;
