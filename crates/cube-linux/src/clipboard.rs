//! Copying text you select in Cube's own terminal. On Wayland and X11 the app
//! that copied has to stay and hand the text out, so this is left to the
//! desktop's own tools, which do that and outlive Cube.

use std::io::Write;
use std::process::{Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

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
