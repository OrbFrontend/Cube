//! Linux platform layer for Cube: the same modules and functions as
//! cube-mac, so cube-cli works on top of either. Window access goes through a
//! desktop route (`desk`: KDE, X11, or any Wayland desktop with portals).
//! Routes and their measured behaviour: lab notes 12, 13 and 15.
#![cfg(target_os = "linux")]

pub mod ax;
mod bus;
mod cast;
pub mod clipboard;
pub mod cpu;
mod desk;
pub mod files;
mod generic;
mod hypr;
mod ime;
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

/// Run a command without its output; whether it succeeded.
fn quietly(c: &mut std::process::Command) -> bool {
    c.stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status().is_ok_and(|s| s.success())
}

/// A file in memory only, to hand to another program.
fn memory_file(name: &std::ffi::CStr) -> std::io::Result<std::fs::File> {
    // SAFETY: the name is a C string, and the descriptor is ours alone.
    unsafe {
        let fd = libc::memfd_create(name.as_ptr(), libc::MFD_CLOEXEC);
        if fd < 0 { Err(std::io::Error::last_os_error()) } else { Ok(std::os::fd::FromRawFd::from_raw_fd(fd)) }
    }
}

/// Run `read` on the first `len` bytes of the memory behind `fd`; None if it
/// can't be mapped. `sharing`: MAP_SHARED or MAP_PRIVATE.
fn mapped<T>(fd: i32, len: usize, sharing: libc::c_int, read: impl FnOnce(&[u8]) -> T) -> Option<T> {
    // SAFETY: only `read` sees the mapping, which ends after it.
    unsafe {
        let map = libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ, sharing, fd, 0);
        if map == libc::MAP_FAILED {
            return None;
        }
        let out = read(std::slice::from_raw_parts(map.cast(), len));
        libc::munmap(map, len);
        Some(out)
    }
}
