//! Copying text you select in Cube's own terminal, and images you paste into
//! it. On Wayland and X11 the app
//! that copied has to stay and hand the text out, so this is left to the
//! desktop's own tools, which do that and outlive Cube.

use std::io::{ErrorKind, Read, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread::sleep;
use std::time::{Duration, Instant};

use cube_frame::Frame;
pub use cube_frame::picture::decode;

/// How long the app that copied may take to hand something out.
const HAND_OUT: Duration = Duration::from_secs(3);

/// Put `text` on the clipboard. Err names what to install.
pub fn set(text: &str) -> Result<(), String> {
    let has = |var| std::env::var_os(var).is_some_and(|v| !v.is_empty());
    let (wayland, x11) = (has("WAYLAND_DISPLAY"), has("DISPLAY"));
    let done = wayland && pipe("wl-copy", &["--type", "text/plain;charset=utf-8"], text)
        || x11 && (pipe("xclip", &["-selection", "clipboard"], text) || pipe("xsel", &["--clipboard", "--input"], text));
    match (done, wayland, x11) {
        (true, ..) => Ok(()),
        (_, true, _) => Err("copying needs wl-clipboard".into()),
        (_, _, true) => Err("copying needs xclip or xsel".into()),
        _ => Err("no desktop here".into()),
    }
}

/// The image on the clipboard, if it holds one. Err names what to install.
pub fn image() -> Result<Option<Frame>, String> {
    let has = |var| std::env::var_os(var).is_some_and(|v| !v.is_empty());
    if has("WAYLAND_DISPLAY") {
        let types = read("wl-paste", &["--list-types"]).map_err(|()| "pasting images needs wl-clipboard")?;
        return pick(types, |kind| read("wl-paste", &["--no-newline", "--type", kind]));
    }
    if has("DISPLAY") {
        let xclip = |kind: &str| read("xclip", &["-selection", "clipboard", "-o", "-t", kind]);
        return pick(xclip("TARGETS").map_err(|()| "pasting images needs xclip")?, xclip);
    }
    Err("no desktop here".into())
}

/// Take the image in the first format offered that Cube reads.
fn pick(types: Option<Vec<u8>>, get: impl Fn(&str) -> Result<Option<Vec<u8>>, ()>) -> Result<Option<Frame>, String> {
    let types = String::from_utf8_lossy(&types.unwrap_or_default()).into_owned();
    let offered = |kind: &str| types.lines().any(|t| t.trim() == kind);
    let kind = if offered("image/png") {
        "image/png"
    } else if offered("image/jpeg") {
        "image/jpeg"
    } else if let Some(other) = types.lines().find(|t| t.starts_with("image/")) {
        return Err(format!("Cube can't read {} images", other.trim_start_matches("image/")));
    } else {
        return Ok(None);
    };
    let bytes = get(kind).ok().flatten().filter(|b| !b.is_empty()).ok_or("the app that copied it didn't hand it out")?;
    decode(&bytes).map(Some)
}

/// What a tool prints; None when it fails (nothing copied) or hangs. Err: it
/// isn't installed.
fn read(tool: &str, args: &[&str]) -> Result<Option<Vec<u8>>, ()> {
    let mut child = match Command::new(tool).args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn() {
        Ok(child) => child,
        Err(e) if e.kind() == ErrorKind::NotFound => return Err(()),
        Err(_) => return Ok(None),
    };
    let (tx, rx) = mpsc::channel();
    if let Some(mut stdout) = child.stdout.take() {
        std::thread::spawn(move || {
            let mut out = vec![];
            let read = stdout.read_to_end(&mut out);
            let _ = tx.send(read.map(|_| out));
        });
    }
    let out = rx.recv_timeout(HAND_OUT).ok().and_then(Result::ok);
    if out.is_none() {
        let _ = child.kill();
    }
    let done = child.wait().is_ok_and(|s| s.success());
    Ok(out.filter(|_| done))
}

/// Run a tool with `text` as its input. It leaves a copy of itself behind to
/// serve the text and exits; one that hangs is stopped.
fn pipe(tool: &str, args: &[&str], text: &str) -> bool {
    let Ok(mut child) = Command::new(tool).args(args).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() else { return false };
    if let Some(mut stdin) = child.stdin.take() {
        let text = text.to_string();
        // On its own thread: a tool that never reads would block it.
        std::thread::spawn(move || stdin.write_all(text.as_bytes()));
    }
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(1) {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) => sleep(Duration::from_millis(5)),
            Err(_) => break,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 1 × 1.
    const PNG: &[u8] = include_bytes!("../../cube-frame/src/pixel.png");

    #[test]
    fn the_first_format_cube_reads_is_taken() {
        let get = |kind: &str| Ok((kind == "image/png").then(|| PNG.to_vec()));
        assert!(pick(Some(b"text/html\nimage/jpeg\nimage/png\n".to_vec()), get).unwrap().is_some());
        assert!(pick(Some(b"text/plain\n".to_vec()), get).unwrap().is_none());
        assert!(pick(None, get).unwrap().is_none(), "nothing copied");
        assert!(pick(Some(b"image/webp\n".to_vec()), get).err().unwrap().contains("webp"));
        assert!(pick(Some(b"image/jpeg\n".to_vec()), get).is_err(), "offered but not handed out");
    }
}
