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

/// Files Cube may have open at once. A command takes about four, and 128 agents
/// can run one each. Not all the system allows: `left::apart` may go through
/// every number there can be, and commands get the same limit.
const OPEN_FILES: libc::rlim_t = 10_240;

/// Once, first thing in main: room for enough open files. A terminal gives 256.
pub fn init() {
    let mut l = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: both calls only use `l`. If one fails, the limit stays as it was.
    unsafe {
        if libc::getrlimit(libc::RLIMIT_NOFILE, &mut l) == 0 && l.rlim_cur < OPEN_FILES.min(l.rlim_max) {
            l.rlim_cur = OPEN_FILES.min(l.rlim_max);
            libc::setrlimit(libc::RLIMIT_NOFILE, &l);
        }
    }
}
