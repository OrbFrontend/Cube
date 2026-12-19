//! Reading text someone pastes into Cube's own terminal. Never read unasked.

use std::thread::sleep;
use std::time::Duration;

use windows::Win32::Foundation::HGLOBAL;
use windows::Win32::System::DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard};
use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
use windows::Win32::UI::Input::KeyboardAndMouse::VkKeyScanW;

const CF_UNICODETEXT: u32 = 13;

/// The text on the clipboard, if it holds any.
pub fn text() -> Option<String> {
    // Another app can have it open for a moment.
    let open = || unsafe { OpenClipboard(None) }.is_ok();
    if !open() && !(0..10).any(|_| {
        sleep(Duration::from_millis(10));
        open()
    }) {
        return None;
    }
    let text = unsafe { locked_text() };
    let _ = unsafe { CloseClipboard() };
    text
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
