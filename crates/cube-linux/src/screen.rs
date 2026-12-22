//! Window listing and capture, over the desktop route (`desk`).
//!
//! Bounds are the *client* area (no title bar, no shadow), in global logical
//! pixels, because captures exclude both. AT-SPI positions are placed from
//! the box each app counts from (`Win::origin`). In screen mode (generic
//! route) bounds are the monitor's.
//!
//! Capture per route:
//! - KDE: KWin's `org.kde.KWin.ScreenShot2.CaptureWindow`, which renders one
//!   window even when it's covered. KWin only answers apps whose desktop file
//!   lists that interface (lab note 13); without that grant, Cube falls back to
//!   `spectacle`, which can only grab the active window.
//! - X11: the screen area (`GetImage`).
//! - generic Wayland: the screen-sharing portal's stream (`cast`).

use std::collections::HashMap;
use std::io::Read;
use std::os::fd::{AsFd, FromRawFd, OwnedFd};
use std::sync::Mutex;

use crate::ax::Rect;
pub use cube_frame::{Change, WindowInfo, Display, Frame, Zoom, Moving, changed_around, changed_more_than, changed_share, diff, diff_along, diff_near, diff_near_except, differing, display_for, only_caret_differs, scroll_shift, to_global, to_grid};
use crate::bus;
use crate::desk::{Route, Win, route};

pub(crate) use crate::desk::{desk, invalidate};

/// Small stable numbers for the routes' window keys, for the life of the process.
static IDS: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn id_for(key: &str) -> u32 {
    let mut ids = IDS.lock().unwrap();
    match ids.iter().position(|u| u == key) {
        Some(i) => i as u32 + 1,
        None => {
            ids.push(key.to_string());
            ids.len() as u32
        }
    }
}

/// The route's key for one of our window numbers.
fn key_of(id: u32) -> Option<String> {
    IDS.lock().unwrap().get((id as usize).checked_sub(1)?).cloned()
}

/// Programs whose windows ask the user for consent or a secret: the portal's
/// "allow remote control / screen sharing / shortcut" dialogs, polkit and
/// sudo prompts, the wallet, the lock screen, pinentry. macOS keeps synthetic
/// input away from its own permission prompts; on Wayland, AT-SPI and the
/// portal's pointer would reach these like any window, so Cube itself never
/// lists, captures or opens them, and holds while one is in front.
const PROTECTED: &[&str] = &[
    "xdg-desktop-portal",
    "polkit-kde-authentication-agent",
    "polkit-gnome-authentication-agent",
    "ksecretd",
    "kwalletd",
    "kwalletmanager",
    "kscreenlocker_greet",
    "pinentry",
    "ksshaskpass",
    "kdesu",
    "gcr-prompter",
];

/// See `PROTECTED`. Matched on the executable's name (falls back to `comm`).
pub fn is_protected(pid: i32) -> bool {
    static CACHE: Mutex<Vec<(i32, bool)>> = Mutex::new(Vec::new());
    if let Some((_, p)) = CACHE.lock().unwrap().iter().find(|(q, _)| *q == pid) {
        return *p;
    }
    let exe = std::fs::read_link(format!("/proc/{pid}/exe"))
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .or_else(|| std::fs::read_to_string(format!("/proc/{pid}/comm")).ok().map(|c| c.trim().to_string()))
        .unwrap_or_default();
    let p = protected_name(&exe);
    let mut c = CACHE.lock().unwrap();
    if c.len() > 256 {
        c.clear();
    }
    c.push((pid, p));
    p
}

fn protected_name(exe: &str) -> bool {
    PROTECTED.iter().any(|p| exe.starts_with(p))
}

fn info(w: &Win) -> WindowInfo {
    WindowInfo { id: id_for(&w.key), pid: w.pid, bounds: w.rect(), title: Some(w.caption.clone()).filter(|c| !c.is_empty()) }
}

/// On-screen normal windows and dialogs of the current desktop, front to
/// back, without consent/secret prompts (`PROTECTED`).
pub fn windows() -> Vec<WindowInfo> {
    match desk() {
        Ok(d) => d.windows.iter().filter(|w| !is_protected(w.pid)).map(info).collect(),
        Err(e) => {
            static WARNED: std::sync::Once = std::sync::Once::new();
            WARNED.call_once(|| eprintln!("can't list windows: {e}"));
            vec![]
        }
    }
}

/// The front-most window of a process.
pub fn front_window(pid: i32) -> Option<WindowInfo> {
    windows().into_iter().find(|w| w.pid == pid)
}

pub fn window(id: u32) -> Option<WindowInfo> {
    windows().into_iter().find(|w| w.id == id)
}

/// Capture one window's client area, scaled so the long side is at most `max_side`.
pub fn capture(win: &WindowInfo, max_side: usize) -> Result<Frame, String> {
    Ok(capture_source(win)?.scaled(max_side))
}

/// Linux backends already return the full image. A changed window needs
/// only one grab, including when the backend is a spectacle process.
pub fn capture_watch(win: &WindowInfo, side: usize, full: usize, look: impl FnOnce(&Frame) -> bool) -> Result<(Frame, Option<Frame>), String> {
    Ok(thumb_and_full(capture_source(win)?, side, full, look))
}

/// One grab, scaled twice: the thumbnail, and the full frame when `look` wants it.
fn thumb_and_full(source: Frame, side: usize, full: usize, look: impl FnOnce(&Frame) -> bool) -> (Frame, Option<Frame>) {
    let thumb = source.scaled(side);
    let frame = look(&thumb).then(|| source.scaled(full));
    (thumb, frame)
}

/// A monitor stream can't leave windows out: screen mode on Linux shows
/// Cube's own terminal too, and holds while an excluded app is on screen.
pub const HIDES_WINDOWS: bool = false;

/// Screen mode's displays: the X11 screen (one, spanning every monitor), else
/// the outputs of screen sharing (the desktop asks once) or wlr-screencopy.
pub fn displays() -> Vec<Display> {
    let found = match route() {
        Route::X11 => crate::x11::root_size().map(|(w, h)| vec![Display { id: 1, bounds: Rect { x: 0.0, y: 0.0, w, h }, main: true, label: "screen".into() }]),
        Route::Kwin | Route::Hypr | Route::Generic => crate::cast::monitors().map(|ms| {
            ms.iter().enumerate().map(|(i, m)| Display { id: m.node, bounds: Rect { x: m.x, y: m.y, w: m.w, h: m.h }, main: i == 0, label: "monitor".into() }).collect()
        }),
    };
    match found {
        Ok(mut ds) => {
            cube_frame::order_displays(&mut ds);
            ds
        }
        Err(e) => {
            static WARNED: std::sync::Once = std::sync::Once::new();
            WARNED.call_once(|| eprintln!("can't list displays: {e}"));
            vec![]
        }
    }
}

/// Capture a whole display. `_hide` can't be honoured (`HIDES_WINDOWS`);
/// a consent or password prompt anywhere on it means no capture at all.
pub fn capture_display(d: &Display, _hide: &[i32], max_side: usize) -> Result<Frame, String> {
    Ok(display_source(d, _hide)?.scaled(max_side))
}

/// `capture_watch` for a whole display: one grab, scaled twice.
pub fn capture_display_watch(d: &Display, _hide: &[i32], side: usize, full: usize, look: impl FnOnce(&Frame) -> bool) -> Result<(Frame, Option<Frame>), String> {
    Ok(thumb_and_full(display_source(d, _hide)?, side, full, look))
}

pub fn display_source(d: &Display, _hide: &[i32]) -> Result<Frame, String> {
    if desk()?.windows.iter().any(|w| is_protected(w.pid) && w.rect().overlap(&d.bounds) > 0.0) {
        return Err("a system consent or password prompt is on this screen; Cube doesn't look at those".into());
    }
    let b = d.bounds;
    let image = match route() {
        Route::X11 => crate::x11::capture(b)?,
        Route::Kwin | Route::Hypr | Route::Generic => crate::cast::capture(b.x, b.y, b.w, b.h)?,
    };
    to_frame(image, b)
}

pub fn capture_source(win: &WindowInfo) -> Result<Frame, String> {
    if is_protected(win.pid) {
        return Err("that window is a system consent or password prompt; Cube doesn't look at those".into());
    }
    let image = match route() {
        Route::Kwin => capture_kde(win)?,
        Route::X11 => crate::x11::capture(win.bounds)?,
        Route::Hypr | Route::Generic => crate::cast::capture(win.bounds.x, win.bounds.y, win.bounds.w, win.bounds.h)?,
    };
    to_frame(image, win.bounds)
}

/// A route's (width, height, RGBA) as a frame of `bounds`, if the sizes agree.
fn to_frame((w, h, rgba): (usize, usize, Vec<u8>), bounds: Rect) -> Result<Frame, String> {
    if w == 0 || h == 0 || w.checked_mul(h).and_then(|n| n.checked_mul(4)) != Some(rgba.len()) {
        return Err("invalid capture dimensions".into());
    }
    Ok(Frame::new(w, h, rgba, bounds))
}

/// KDE: KWin's ScreenShot2, else spectacle.
fn capture_kde(win: &WindowInfo) -> Result<(usize, usize, Vec<u8>), String> {
    let uuid = key_of(win.id).ok_or("unknown window")?;
    // Once refused, go straight to spectacle, but ask KWin again now and
    // then: `cube grant-capture` can run while Cube does.
    use std::sync::atomic::Ordering::Relaxed;
    static REFUSED_AT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let refused = REFUSED_AT.load(Relaxed);
    if refused != 0 && crate::watch::now().saturating_sub(refused) < KWIN_RETRY_MS {
        return capture_spectacle(&uuid);
    }
    match capture_kwin(&uuid) {
        Ok(img) => {
            if refused != 0 {
                REFUSED_AT.store(0, Relaxed);
                eprintln!("KWin ScreenShot2 allowed now: spectacle no longer needed.");
            }
            return Ok(img);
        }
        Err(e) if e.contains("NoAuthorized") => {
            if REFUSED_AT.swap(crate::watch::now(), Relaxed) == 0 {
                eprintln!(
                    "KWin ScreenShot2 refused ({e}); falling back to spectacle, which is slow (~1.5 s CPU a shot) and sees the active window only. \
                     Grant it once with: {}",
                    crate::session::grant_command()
                );
            }
        }
        Err(e) => eprintln!("KWin ScreenShot2 failed ({e}); trying spectacle."),
    }
    capture_spectacle(&uuid)
}

/// How long to trust a ScreenShot2 refusal before asking again.
const KWIN_RETRY_MS: u64 = 60_000;

/// Does KWin hand Cube window screenshots? (Captures the front window once.)
/// (False off KDE.)
pub fn kwin_capture_allowed() -> bool {
    route() == Route::Kwin && desk().ok().and_then(|d| d.windows.iter().find(|w| !is_protected(w.pid)).map(|w| w.key.clone())).is_some_and(|u| capture_kwin(&u).is_ok())
}

/// KWin renders the window into a pipe we pass it: raw pixels plus a header in the reply.
fn capture_kwin(uuid: &str) -> Result<(usize, usize, Vec<u8>), String> {
    use zbus::{Fd, OwnedVariant, Variant};
    let conn = bus::session()?;
    let mut fds = [0i32; 2];
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        return Err("pipe failed".into());
    }
    let (read_end, write_end) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
    // Read while KWin writes: a window is far bigger than a pipe buffer.
    let reader = std::thread::spawn(move || {
        let mut f = std::fs::File::from(read_end);
        let mut buf = Vec::new();
        f.read_to_end(&mut buf).map(|_| buf)
    });
    let opts: HashMap<&str, Variant> = ["include-decoration", "include-shadow", "include-cursor", "native-resolution"].map(|k| (k, Variant::from(false))).into();
    let reply: Result<HashMap<String, OwnedVariant>, String> = bus::call(
        conn,
        "org.kde.KWin",
        "/org/kde/KWin/ScreenShot2",
        "org.kde.KWin.ScreenShot2",
        "CaptureWindow",
        &(uuid, opts, Fd::from(write_end.as_fd())),
    );
    drop(write_end);
    let meta = match reply {
        Ok(m) => m,
        Err(e) => {
            drop(reader); // the read end closes when KWin's copy of the write end is gone
            return Err(e);
        }
    };
    let data = reader.join().map_err(|_| "reader panicked")?.map_err(|e| e.to_string())?;
    let num = |k: &str| meta.get(k).and_then(|v| u32::try_from(v.clone()).ok()).map(|n| n as usize);
    let (w, h, stride, format) = (num("width").ok_or("no width")?, num("height").ok_or("no height")?, num("stride").ok_or("no stride")?, num("format").ok_or("no format")?);
    // QImage formats: 4/5/6 = (A)RGB32 stored as B,G,R,A bytes; 16/17/18 = RGBX/RGBA8888.
    let bgra = match format {
        4..=6 => true,
        16..=18 => false,
        f => return Err(format!("unexpected image format {f}")),
    };
    Ok((w, h, into_rgba(data, w, h, stride, bgra)?))
}

/// KWin and X11 both give us an owned 32-bit image. Compact padded rows
/// towards the front and normalize channels without a second image buffer.
pub(crate) fn into_rgba(mut data: Vec<u8>, w: usize, h: usize, stride: usize, bgra: bool) -> Result<Vec<u8>, String> {
    let row_bytes = w.checked_mul(4).ok_or("invalid image width")?;
    if row_bytes == 0 || h == 0 || stride < row_bytes || stride.checked_mul(h).is_none_or(|size| size > data.len()) {
        return Err("invalid image size or stride".into());
    }
    if stride != row_bytes {
        for row in 1..h {
            let start = row * stride;
            data.copy_within(start..start + row_bytes, row * row_bytes);
        }
    }
    data.truncate(row_bytes * h);
    for px in data.as_chunks_mut::<4>().0 {
        if bgra {
            px.swap(0, 2);
        }
        px[3] = 255;
    }
    Ok(data)
}

/// Fallback: spectacle can grab the active window only (no decoration, no shadow).
fn capture_spectacle(uuid: &str) -> Result<(usize, usize, Vec<u8>), String> {
    let d = desk()?;
    if !d.windows.iter().any(|w| w.key == uuid && w.active) {
        return Err("without KWin ScreenShot2 access only the active window can be captured".into());
    }
    // Uncompressed: kept in memory where the desktop allows, not on disk.
    let dir = crate::portal::runtime_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let file = dir.join(format!("shot-{}.ppm", std::process::id()));
    let ok = std::process::Command::new("spectacle")
        .args(["-b", "-n", "-a", "-e", "-S", "-o"])
        .arg(&file)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    let bytes = std::fs::read(&file).map_err(|e| format!("spectacle: {e}"));
    let _ = std::fs::remove_file(&file);
    if !ok {
        return Err("spectacle failed".into());
    }
    parse_ppm(&bytes?)
}

/// Binary PPM (P6, maxval 255) → RGBA.
fn parse_ppm(b: &[u8]) -> Result<(usize, usize, Vec<u8>), String> {
    let mut fields = vec![];
    let mut i = 0;
    while fields.len() < 4 && i < b.len() {
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        if b.get(i) == Some(&b'#') {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        let s = i;
        while i < b.len() && !b[i].is_ascii_whitespace() {
            i += 1;
        }
        fields.push(String::from_utf8_lossy(&b[s..i]).to_string());
    }
    i += 1;
    if fields.first().map(String::as_str) != Some("P6") || fields.get(3).map(String::as_str) != Some("255") {
        return Err("spectacle wrote an unexpected image format".into());
    }
    let w: usize = fields[1].parse().map_err(|_| "bad ppm width")?;
    let h: usize = fields[2].parse().map_err(|_| "bad ppm height")?;
    let px = b.get(i..i + w * h * 3).ok_or("short ppm")?;
    let mut rgba = Vec::with_capacity(w * h * 4);
    for p in px.as_chunks::<3>().0 {
        rgba.extend_from_slice(&[p[0], p[1], p[2], 255]);
    }
    Ok((w, h, rgba))
}

/// Encode only when OCR or the model actually needs the image.
pub fn jpeg(frame: &Frame) -> Result<Vec<u8>, String> {
    encode_jpeg(frame.rgba(), frame.width, frame.height, 80)
}

pub(crate) fn encode_jpeg(rgba: &[u8], w: usize, h: usize, quality: u8) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let enc = jpeg_encoder::Encoder::new(&mut out, quality);
    enc.encode(rgba, w as u16, h as u16, jpeg_encoder::ColorType::Rgba).map_err(|e| format!("jpeg: {e}"))?;
    Ok(out)
}

/// The window on top at a global point. Includes protected prompts, so a
/// prompt over the target counts as covering it.
pub fn topmost_at(x: f64, y: f64) -> Option<WindowInfo> {
    desk().ok()?.windows.iter().find(|w| w.contains(x, y)).map(info)
}

/// Pick a window of `pid`: by id or title substring when given, else the
/// active one, else (`main_frame`) the one matching that frame, else its front-most.
pub fn pick_window(pid: i32, want: Option<&str>, main_frame: Option<Rect>) -> Option<WindowInfo> {
    let d = desk().ok()?;
    if is_protected(pid) {
        return None;
    }
    let mine: Vec<&Win> = d.windows.iter().filter(|w| w.pid == pid).collect();
    if let Some(want) = want {
        if let Ok(id) = want.parse::<u32>() {
            return mine.into_iter().map(info).find(|w| w.id == id);
        }
        let want = want.to_lowercase();
        return mine.into_iter().find(|w| w.caption.to_lowercase().contains(&want)).map(info);
    }
    if let Some(w) = mine.iter().find(|w| w.active) {
        return Some(info(w));
    }
    if let Some(f) = main_frame
        && let Some(w) = mine.iter().find(|w| w.rect().approx_eq(&f, 2.0))
    {
        return Some(info(w));
    }
    mine.first().map(|w| info(w))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn consent_prompts_are_protected() {
        for exe in ["xdg-desktop-portal-kde", "xdg-desktop-portal-gnome", "polkit-kde-authentication-agent-1", "kscreenlocker_greet", "pinentry-qt", "ksecretd"] {
            assert!(protected_name(exe), "{exe}");
        }
        for exe in ["kcalc", "konsole", "firefox", "dolphin", "plasmashell", "kwin_wayland"] {
            assert!(!protected_name(exe), "{exe}");
        }
    }

    #[test]
    fn native_pixels_keep_the_source_buffer() {
        let data = vec![1, 2, 3, 0, 99, 99, 4, 5, 6, 32, 99, 99];
        let ptr = data.as_ptr();
        let pixels = into_rgba(data, 1, 2, 6, true).unwrap();
        assert_eq!(ptr, pixels.as_ptr());
        assert_eq!(pixels, [3, 2, 1, 255, 6, 5, 4, 255]);
        assert_eq!(into_rgba(vec![1, 2, 3, 0], 1, 1, 4, false).unwrap(), [1, 2, 3, 255]);
        assert!(into_rgba(vec![0; 8], 2, 1, 4, false).is_err());
        assert!(into_rgba(vec![0; 7], 2, 1, 8, false).is_err());
    }

    #[test]
    fn ppm_parses() {
        let mut b = b"P6\n# c\n2 1\n255\n".to_vec();
        b.extend_from_slice(&[1, 2, 3, 4, 5, 6]);
        let (w, h, px) = parse_ppm(&b).unwrap();
        assert_eq!((w, h), (2, 1));
        assert_eq!(px, vec![1, 2, 3, 255, 4, 5, 6, 255]);
    }

    #[test]
    fn jpeg_encodes() {
        let rgba = vec![128u8; 16 * 8 * 4];
        let j = encode_jpeg(&rgba, 16, 8, 80).unwrap();
        assert_eq!(&j[..2], &[0xFF, 0xD8]);
    }
}
