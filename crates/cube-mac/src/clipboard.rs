//! Copying text you select in Cube's own terminal, and images you paste into it.

use std::sync::{Mutex, MutexGuard, PoisonError};

use cube_frame::Frame;
use objc2_app_kit::{NSPasteboard, NSPasteboardTypePNG, NSPasteboardTypeString, NSPasteboardTypeTIFF};
use objc2_foundation::NSString;

pub use crate::screen::decode;

/// AppKit crashes when two threads use pasteboards at once, even two different
/// ones. A copy runs on a thread of its own, so each use holds this.
fn one_at_a_time() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Put `text` on the clipboard.
pub fn set(text: &str) -> Result<(), String> {
    let _one = one_at_a_time();
    put(&NSPasteboard::generalPasteboard(), text)
}

/// The image on the clipboard, if it holds one.
pub fn image() -> Result<Option<Frame>, String> {
    let _one = one_at_a_time();
    picture(&NSPasteboard::generalPasteboard())
}

fn picture(board: &NSPasteboard) -> Result<Option<Frame>, String> {
    let data = board.dataForType(unsafe { NSPasteboardTypePNG }).or_else(|| board.dataForType(unsafe { NSPasteboardTypeTIFF }));
    data.map(|d| decode(&d.to_vec())).transpose()
}

fn put(board: &NSPasteboard, text: &str) -> Result<(), String> {
    board.clearContents();
    let kind = unsafe { NSPasteboardTypeString };
    if board.setString_forType(&NSString::from_str(text), kind) { Ok(()) } else { Err("macOS refused the text".into()) }
}
