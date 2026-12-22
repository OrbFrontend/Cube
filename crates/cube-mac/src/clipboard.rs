//! Copying text you select in Cube's own terminal.

use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString};
use objc2_foundation::NSString;

/// Put `text` on the clipboard.
pub fn set(text: &str) -> Result<(), String> {
    put(&NSPasteboard::generalPasteboard(), text)
}

fn put(board: &NSPasteboard, text: &str) -> Result<(), String> {
    board.clearContents();
    let kind = unsafe { NSPasteboardTypeString };
    if board.setString_forType(&NSString::from_str(text), kind) { Ok(()) } else { Err("macOS refused the text".into()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// On a pasteboard of its own: never over yours.
    #[test]
    fn text_goes_on_a_pasteboard() {
        let board = NSPasteboard::pasteboardWithUniqueName();
        put(&board, "“pick” 日本\nthe\tkindest").unwrap();
        let text = board.stringForType(unsafe { NSPasteboardTypeString }).map(|s| s.to_string());
        assert_eq!(text.as_deref(), Some("“pick” 日本\nthe\tkindest"));
        board.clearContents();
    }
}
