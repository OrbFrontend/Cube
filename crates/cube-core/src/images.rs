//! Images you paste into a message, and image files the model opens
//! (`tools::VIEW`), which share their numbers. The text says where each one goes with a
//! marker, `[Image 2]`, so it stays plain text wherever it is kept; the look
//! that reads it brings the images (`sessions::Store` keeps them).

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// An image's number in its session, and its JPEG.
pub type Pasted = (u32, Arc<[u8]>);

/// The longest side the model gets: what the big providers scale to anyway.
const SIDE: usize = 1568;
const START: &str = "[Image ";

/// What stands for image `n` in a message.
pub fn marker(n: u32) -> String {
    format!("{START}{n}]")
}

/// The images `text` mentions, each once, in order.
pub fn mentioned(text: &str) -> Vec<u32> {
    let mut found = vec![];
    for (at, _) in text.match_indices(START) {
        let rest = &text[at + START.len()..];
        // Only as `marker` writes it.
        if let Some(n) = rest.split(']').next().and_then(|n| n.parse().ok())
            && rest.starts_with(&format!("{n}]"))
            && !found.contains(&n)
        {
            found.push(n);
        }
    }
    found
}

/// Make what was on the clipboard fit for the model.
pub fn encode(frame: &platform::screen::Frame) -> Result<Arc<[u8]>, String> {
    platform::screen::jpeg(&frame.scaled(SIDE)).map(Arc::from)
}

/// The largest image file read, in bytes.
const FILE: u64 = 64 << 20;
const ENDINGS: [&str; 10] = ["png", "jpg", "jpeg", "gif", "webp", "bmp", "tif", "tiff", "heic", "heif"];

/// The image files that `pasted` is the paths of, as terminals and file
/// managers paste or drop them: plain, quoted, escaped, or `file://`. Empty
/// when anything else is in it: text that only mentions a file stays text.
pub fn files(pasted: &str) -> Vec<PathBuf> {
    let pasted = pasted.trim();
    let image = |p: &Path| {
        // A network path would sign in to whatever server a text names.
        let local = p.is_absolute() && !p.to_string_lossy().starts_with(r"\\") && !p.to_string_lossy().starts_with("//");
        let named = p.extension().is_some_and(|e| ENDINGS.iter().any(|n| e.eq_ignore_ascii_case(n)));
        local && named && p.is_file()
    };
    let whole = PathBuf::from(pasted);
    if image(&whole) {
        return vec![whole];
    }
    let paths: Vec<PathBuf> = words(pasted).into_iter().map(|w| from_url(&w).unwrap_or(w).into()).collect();
    if paths.iter().all(|p| image(p)) { paths } else { vec![] }
}

/// Split as a shell does. A backslash escapes only where it doesn't separate folders.
fn words(text: &str) -> Vec<String> {
    let (mut words, mut word, mut quote) = (vec![], None::<String>, None);
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            _ if quote == Some(c) => quote = None,
            '\'' | '"' if quote.is_none() => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            '\\' if !cfg!(windows) && quote != Some('\'') => word.get_or_insert_default().extend(chars.next()),
            c if c.is_whitespace() && quote.is_none() => words.extend(word.take()),
            c => word.get_or_insert_default().push(c),
        }
    }
    words.extend(word);
    words
}

/// The path of a `file://` URL on this computer.
fn from_url(url: &str) -> Option<String> {
    let rest = url.strip_prefix("file://")?;
    let path = rest.strip_prefix("localhost").unwrap_or(rest);
    let path = if cfg!(windows) { path.strip_prefix('/')? } else { path };
    let mut out = vec![];
    let mut bytes = path.bytes();
    while let Some(b) = bytes.next() {
        let hex = |b: Option<u8>| (b? as char).to_digit(16);
        out.push(if b == b'%' { (hex(bytes.next())? * 16 + hex(bytes.next())?) as u8 } else { b });
    }
    String::from_utf8(out).ok()
}

/// Read an image file, fit for the model.
pub fn read(path: &Path) -> Result<Arc<[u8]>, String> {
    read_open(crate::access::open_file(path).map_err(|e| e.to_string())?)
}

/// The same, once it is open.
pub fn read_open(file: std::fs::File) -> Result<Arc<[u8]>, String> {
    let known = file.metadata().map_err(|e| e.to_string())?;
    // Reading a pipe or a device may never end.
    if !known.is_file() {
        return Err("it isn't a file".into());
    }
    if known.len() > FILE {
        return Err(format!("the file is over {} MB", FILE >> 20));
    }
    let mut bytes = vec![];
    file.take(FILE).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    encode(&platform::clipboard::decode(&bytes)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markers_are_found_in_text() {
        assert_eq!(mentioned(&format!("make {} like {} and {}", marker(2), marker(11), marker(2))), [2, 11]);
        assert!(mentioned("[Image ] [Image x] [Image 3 [Image 03] [image 4] [Image +5]").is_empty());
    }

    #[test]
    fn a_large_image_is_scaled_down() {
        let f = platform::screen::Frame::picture(3136, 20, vec![9; 3136 * 20 * 4]);
        let jpeg = encode(&f).unwrap();
        assert!(jpeg.starts_with(&[0xFF, 0xD8]));
        assert_eq!((f.scaled(SIDE).width, f.scaled(SIDE).height), (1568, 10));
    }

    #[test]
    fn a_paste_of_image_paths_alone_is_images() {
        let dir = std::env::temp_dir().join(format!("cube images {}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b) = (dir.join("it's a.PNG"), dir.join("b.png"));
        let pixel = include_bytes!("../../cube-frame/src/pixel.png");
        std::fs::write(&a, pixel).unwrap();
        std::fs::write(&b, pixel).unwrap();
        std::fs::write(dir.join("notes.txt"), "x").unwrap();
        let (sa, sb) = (a.to_str().unwrap(), b.to_str().unwrap());
        assert_eq!(files(&format!("{sa}\n")), std::slice::from_ref(&a), "as it is, spaces and quote too");
        assert_eq!(files(&format!("\"{sa}\" '{sb}'")), [a.clone(), b.clone()]);
        let url = format!("file://{}{}", if cfg!(windows) { "/" } else { "" }, sb.replace(' ', "%20").replace('\\', "/"));
        assert_eq!(files(&url), std::slice::from_ref(&b));
        if !cfg!(windows) {
            assert_eq!(files(&sa.replace(' ', "\\ ").replace('\'', "\\'")), std::slice::from_ref(&a));
        }
        for text in [&format!("open '{sb}'"), &format!("'{sb}' please"), "b.png", "", "/no/such.png", &sb.replace("b.png", "notes.txt"), "//server/share/b.png"] {
            assert!(files(text).is_empty(), "{text}");
        }
        assert!(read(&b).unwrap().starts_with(&[0xFF, 0xD8]));
        std::fs::write(&b, "not an image").unwrap();
        assert!(read(&b).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
