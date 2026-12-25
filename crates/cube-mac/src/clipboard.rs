//! Copying text you select in Cube's own terminal, and images you paste into it.

use cube_frame::Frame;
use objc2_app_kit::{NSPasteboard, NSPasteboardTypePNG, NSPasteboardTypeString, NSPasteboardTypeTIFF};
use objc2_foundation::NSString;

pub use crate::screen::decode;

/// Put `text` on the clipboard.
pub fn set(text: &str) -> Result<(), String> {
    put(&NSPasteboard::generalPasteboard(), text)
}

/// The image on the clipboard, if it holds one.
pub fn image() -> Result<Option<Frame>, String> {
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

    #[test]
    fn images_come_from_a_pasteboard() {
        use objc2_foundation::NSData;
        let board = NSPasteboard::pasteboardWithUniqueName();
        put(&board, "only text").unwrap();
        assert!(picture(&board).unwrap().is_none());
        board.clearContents();
        // ImageIO goes by what the bytes are, not by the type they came as.
        let jpeg = crate::screen::jpeg(&Frame::picture(20, 10, vec![255; 800])).unwrap();
        assert!(board.setData_forType(Some(&NSData::with_bytes(&jpeg)), unsafe { NSPasteboardTypePNG }));
        let f = picture(&board).unwrap().unwrap();
        assert_eq!((f.width, f.height), (20, 10));
        board.clearContents();
    }
}
