//! Text and images someone pastes into Cube's own terminal, or text they copy
//! from it. Never read unasked.

use std::thread::sleep;
use std::time::Duration;

use cube_frame::Frame;
pub use cube_frame::picture::decode;
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
use windows::Win32::Graphics::Gdi::HBITMAP;
use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard, SetClipboardData};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock};
use windows::Win32::UI::Input::KeyboardAndMouse::VkKeyScanW;

const CF_UNICODETEXT: u32 = 13;
/// Windows makes one from any other bitmap format.
const CF_BITMAP: u32 = 2;

/// The text on the clipboard, if it holds any.
pub fn text() -> Option<String> {
    if !open() {
        return None;
    }
    let text = unsafe { locked_text() };
    let _ = unsafe { CloseClipboard() };
    text
}

/// The image on the clipboard, if it holds one.
pub fn image() -> Result<Option<Frame>, String> {
    if unsafe { IsClipboardFormatAvailable(CF_BITMAP) }.is_err() {
        return Ok(None);
    }
    if !open() {
        return Err("another app is using the clipboard".into());
    }
    // The bitmap stays the clipboard's: read it before closing.
    let frame = unsafe { GetClipboardData(CF_BITMAP) }.map_err(|e| e.message()).and_then(|h| crate::screen::from_bitmap(HBITMAP(h.0)));
    let _ = unsafe { CloseClipboard() };
    frame.map(Some)
}

/// Put `text` on the clipboard, with the line breaks Windows apps expect.
pub fn set(text: &str) -> Result<(), String> {
    let text: Vec<u16> = text.replace("\r\n", "\n").replace('\n', "\r\n").encode_utf16().chain([0]).collect();
    if !open() {
        return Err("another app is using the clipboard".into());
    }
    let done = unsafe { put(&text) };
    let _ = unsafe { CloseClipboard() };
    done.map_err(|e| e.message())
}

/// Open it, waiting a little: another app can have it open for a moment.
fn open() -> bool {
    let open = || unsafe { OpenClipboard(None) }.is_ok();
    open() || (0..10).any(|_| {
        sleep(Duration::from_millis(10));
        open()
    })
}

/// The clipboard must be open. `text` ends in a 0.
unsafe fn put(text: &[u16]) -> windows::core::Result<()> {
    unsafe {
        let mem = GlobalAlloc(GMEM_MOVEABLE, size_of_val(text))?;
        let p = GlobalLock(mem) as *mut u16;
        if p.is_null() {
            let e = windows::core::Error::from_thread();
            let _ = GlobalFree(Some(mem));
            return Err(e);
        }
        std::ptr::copy_nonoverlapping(text.as_ptr(), p, text.len());
        let _ = GlobalUnlock(mem);
        // Once set, the memory is the clipboard's.
        let done = EmptyClipboard().and_then(|()| SetClipboardData(CF_UNICODETEXT, Some(HANDLE(mem.0))));
        if done.is_err() {
            let _ = GlobalFree(Some(mem));
        }
        done.map(|_| ())
    }
}

/// The clipboard must be open.
unsafe fn locked_text() -> Option<String> {
    unsafe {
        let mem = HGLOBAL(GetClipboardData(CF_UNICODETEXT).ok()?.0);
        let p = GlobalLock(mem) as *const u16;
        if p.is_null() {
            return None;
        }
        let all = std::slice::from_raw_parts(p, GlobalSize(mem) / 2);
        let end = all.iter().position(|&c| c == 0).unwrap_or(all.len());
        let text = String::from_utf16_lossy(&all[..end]);
        let _ = GlobalUnlock(mem);
        Some(text)
    }
}

/// The keyboard layout has a key for `c`. The console enters any other
/// character of a paste as an Alt code.
pub fn on_keyboard(c: char) -> bool {
    let mut buf = [0u16; 2];
    matches!(c.encode_utf16(&mut buf), [unit] if unsafe { VkKeyScanW(*unit) } != -1)
}
