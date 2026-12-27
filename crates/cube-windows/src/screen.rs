//! Windows, displays and capture. Capture is GDI: a window nothing covers,
//! and every display, is copied from the screen (`BitBlt`), so open menus
//! and popups show as you see them; a covered window is drawn into a bitmap
//! by the app itself (`PrintWindow` with full-content rendering, which
//! includes DirectX and Chromium content). An app that fills a monitor may
//! bypass the desktop these copy from, so it goes through Desktop Duplication
//! (`dup`). Windows.Graphics.Capture doesn't see such apps either (lab note 36).

use std::ffi::c_void;

use cube_frame::Rect;
pub use cube_frame::{Change, Display, Frame, WindowInfo, Zoom, Moving, changed_around, changed_more_than, changed_share, diff, diff_along, diff_near, diff_near_except, differing, display_for, only_caret_differs, scroll_shift, to_global, to_grid};
use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleBitmap, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC,
    DeleteObject, EnumDisplayMonitors, GetDC, GetDIBits, GetMonitorInfoW, GetObjectW, HBITMAP, HDC, HGDIOBJ, HMONITOR, MONITOR_DEFAULTTONULL, MONITORINFO,
    MONITORINFOEXW, MonitorFromRect, ReleaseDC, SRCCOPY, SelectObject,
};
use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
use windows::Win32::UI::WindowsAndMessaging::{GetWindowRect, MONITORINFOF_PRIMARY};
use windows::core::BOOL;

use crate::dup::{self, Grab};
use crate::win;

/// App windows, front to back.
pub fn windows() -> Vec<WindowInfo> {
    win::top_windows().into_iter().filter_map(info).collect()
}

fn info(h: HWND) -> Option<WindowInfo> {
    Some(WindowInfo { id: win::id_of(h), pid: win::window_pid(h), bounds: win::frame_of(h)?, title: win::title_of(h) })
}

/// A display capture can't leave other processes' windows out on Windows
/// (`SetWindowDisplayAffinity` only works on a process's own windows; Cube's
/// ghost uses it, the terminal can't).
pub const HIDES_WINDOWS: bool = false;

/// Whether a window's capture is of the whole display it is on: never here.
pub fn windows_show_display() -> bool {
    false
}

/// Monitors, numbered left to right (`order_displays`). The id is the n of
/// `\\.\DISPLAYn`.
pub fn displays() -> Vec<Display> {
    unsafe extern "system" fn each(m: HMONITOR, _: HDC, _: *mut RECT, l: LPARAM) -> BOOL {
        let out = unsafe { &mut *(l.0 as *mut Vec<Display>) };
        let mut mi = MONITORINFOEXW::default();
        mi.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        if unsafe { GetMonitorInfoW(m, &mut mi as *mut MONITORINFOEXW as *mut MONITORINFO) }.as_bool() {
            let n = mi.szDevice.iter().position(|&c| c == 0).unwrap_or(mi.szDevice.len());
            let device = String::from_utf16_lossy(&mi.szDevice[..n]);
            let id = device.trim_start_matches(|c: char| !c.is_ascii_digit()).parse().unwrap_or(out.len() as u32 + 1);
            let main = mi.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0;
            out.push(Display { id, bounds: win::rect(mi.monitorInfo.rcMonitor), main, label: "monitor".into() });
        }
        BOOL(1)
    }
    let mut out: Vec<Display> = Vec::new();
    let _ = unsafe { EnumDisplayMonitors(None, None, Some(each), LPARAM(&mut out as *mut Vec<Display> as isize)) };
    cube_frame::order_displays(&mut out);
    out
}

/// Windows' own consent and credential prompts and the lock screen: never
/// listed as work, captured on purpose or clicked. (UAC normally runs on the
/// secure desktop, out of reach anyway; with that turned off, consent.exe
/// sits on the normal desktop.)
const PROTECTED: [&str; 6] = ["consent", "credentialuibroker", "logonui", "lockapp", "pinentry", "secureassessmentbrowser"];

pub fn is_protected(pid: i32) -> bool {
    win::exe_stem(pid).is_some_and(|s| {
        let s = s.to_lowercase();
        PROTECTED.iter().any(|p| s.starts_with(p))
    })
}

/// The front-most window of a process.
pub fn front_window(pid: i32) -> Option<WindowInfo> {
    windows().into_iter().find(|w| w.pid == pid)
}

pub fn window(id: u32) -> Option<WindowInfo> {
    let h = win::hwnd(id);
    if !win::is_window(h) {
        return None;
    }
    windows().into_iter().find(|w| w.id == id)
}

/// The front-most app window containing global point (x, y).
pub fn topmost_at(x: f64, y: f64) -> Option<WindowInfo> {
    windows().into_iter().find(|w| w.bounds.contains(x, y))
}

/// Pick a window of `pid`: by id or title substring when given, else the
/// one matching the accessibility main window's frame, else the front-most.
pub fn pick_window(pid: i32, want: Option<&str>, main_frame: Option<Rect>) -> Option<WindowInfo> {
    let mine = windows().into_iter().filter(|w| w.pid == pid).collect();
    cube_frame::pick_window(mine, want, main_frame)
}

// ---- capture ------------------------------------------------------------------

/// Capture one window, scaled so the long side is at most `max_side` pixels.
pub fn capture(win: &WindowInfo, max_side: usize) -> Result<Frame, String> {
    Ok(capture_source(win)?.scaled(max_side))
}

/// Capture a whole display as you see it. `hide` can't be honoured on
/// Windows (`HIDES_WINDOWS`); Cube's ghost leaves itself out.
pub fn capture_display(d: &Display, _hide: &[i32], max_side: usize) -> Result<Frame, String> {
    Ok(display_source(d, _hide)?.scaled(max_side))
}

pub fn display_source(d: &Display, _hide: &[i32]) -> Result<Frame, String> {
    grab_screen(d.bounds)
}

/// One grab at full size, scaled twice: GDI has no cheaper small capture.
pub fn capture_watch(win: &WindowInfo, side: usize, full: usize, look: impl FnOnce(&Frame) -> bool) -> Result<(Frame, Option<Frame>), String> {
    watch_with(capture_source(win)?, side, full, look)
}

pub fn capture_display_watch(d: &Display, _hide: &[i32], side: usize, full: usize, look: impl FnOnce(&Frame) -> bool) -> Result<(Frame, Option<Frame>), String> {
    watch_with(grab_screen(d.bounds)?, side, full, look)
}

fn watch_with(raw: Frame, side: usize, full: usize, look: impl FnOnce(&Frame) -> bool) -> Result<(Frame, Option<Frame>), String> {
    cube_frame::capture_watch(raw.bounds, |s| Ok(raw.scaled(s)), side, full, look)
}

/// The window as it is on screen when nothing covers it, or when it's in front
/// and fills its monitor; else drawn by the app into Cube's bitmap.
pub fn capture_source(w: &WindowInfo) -> Result<Frame, String> {
    let h = win::hwnd(w.id);
    if !win::is_window(h) {
        return Err("the window is gone".into());
    }
    let bounds = win::frame_of(h).unwrap_or(w.bounds);
    if !covered(h, bounds) || win::foreground() == Some(h) && monitor_filled_by(bounds).is_some() {
        return grab_screen(bounds);
    }
    print_window(h, bounds).or_else(|e| {
        static WARNED: std::sync::Once = std::sync::Once::new();
        WARNED.call_once(|| eprintln!("PrintWindow failed ({e}); capturing the screen area instead"));
        grab_screen(bounds)
    })
}

/// Another app window in front overlaps this one.
fn covered(h: HWND, bounds: Rect) -> bool {
    win::top_windows().into_iter().take_while(|&o| o != h).any(|o| win::frame_of(o).is_some_and(|r| r.overlap(&bounds) > 0.0))
}

/// RAII for a screen DC, a memory DC and its bitmap.
struct Canvas {
    screen: HDC,
    mem: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    w: i32,
    h: i32,
}

impl Canvas {
    fn new(w: i32, h: i32) -> Result<Self, String> {
        if w <= 0 || h <= 0 {
            return Err(format!("nothing to capture ({w}x{h})"));
        }
        unsafe {
            let screen = GetDC(None);
            if screen.is_invalid() {
                return Err("no screen device context".into());
            }
            let mem = CreateCompatibleDC(Some(screen));
            let bmp = CreateCompatibleBitmap(screen, w, h);
            if mem.is_invalid() || bmp.is_invalid() {
                let _ = DeleteDC(mem);
                ReleaseDC(None, screen);
                return Err("could not create a bitmap".into());
            }
            let old = SelectObject(mem, bmp.into());
            Ok(Self { screen, mem, bmp, old, w, h })
        }
    }

    /// Top-down BGRA from the bitmap, as RGBA with opaque alpha.
    fn rgba(&self) -> Result<Vec<u8>, String> {
        let mut bi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: self.w,
                biHeight: -self.h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut px = vec![0u8; self.w as usize * self.h as usize * 4];
        // The bitmap can't be selected into a DC while GetDIBits reads it.
        unsafe { SelectObject(self.mem, self.old) };
        let rows = unsafe { GetDIBits(self.mem, self.bmp, 0, self.h as u32, Some(px.as_mut_ptr() as *mut c_void), &mut bi, DIB_RGB_COLORS) };
        unsafe { SelectObject(self.mem, self.bmp.into()) };
        if rows != self.h {
            return Err("reading the bitmap failed".into());
        }
        bgra_to_rgba(&mut px);
        Ok(px)
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.mem, self.old);
            let _ = DeleteObject(self.bmp.into());
            let _ = DeleteDC(self.mem);
            ReleaseDC(None, self.screen);
        }
    }
}

/// A bitmap someone else owns, as a picture.
pub(crate) fn from_bitmap(bmp: HBITMAP) -> Result<Frame, String> {
    let mut b = BITMAP::default();
    let size = unsafe { GetObjectW(bmp.into(), size_of::<BITMAP>() as i32, Some(&mut b as *mut BITMAP as *mut c_void)) };
    if size == 0 || b.bmWidth <= 0 || b.bmHeight <= 0 {
        return Err("reading the image failed".into());
    }
    let (w, h) = (b.bmWidth, b.bmHeight);
    let mut bi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut px = vec![0u8; w as usize * h as usize * 4];
    let rows = unsafe {
        let screen = GetDC(None);
        let rows = GetDIBits(screen, bmp, 0, h as u32, Some(px.as_mut_ptr() as *mut c_void), &mut bi, DIB_RGB_COLORS);
        ReleaseDC(None, screen);
        rows
    };
    if rows != h {
        return Err("reading the image failed".into());
    }
    bgra_to_rgba(&mut px);
    Ok(Frame::picture(w as usize, h as usize, px))
}

pub(crate) fn bgra_to_rgba(px: &mut [u8]) {
    for p in px.as_chunks_mut::<4>().0 {
        p.swap(0, 2);
        p[3] = 255;
    }
}

fn fills(r: Rect, monitor: Rect) -> bool {
    r.overlap(&monitor) >= monitor.w * monitor.h
}

/// The monitor `r` covers completely, and its rectangle.
fn monitor_filled_by(r: Rect) -> Option<(HMONITOR, Rect)> {
    let rc = RECT { left: r.x as i32, top: r.y as i32, right: (r.x + r.w) as i32, bottom: (r.y + r.h) as i32 };
    let m = unsafe { MonitorFromRect(&rc, MONITOR_DEFAULTTONULL) };
    let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    if m.is_invalid() || !unsafe { GetMonitorInfoW(m, &mut mi) }.as_bool() {
        return None;
    }
    let b = win::rect(mi.rcMonitor);
    fills(r, b).then_some((m, b))
}

/// What the screen shows in `r` (physical pixels). Windows marked
/// excluded-from-capture (Cube's ghost) are left out by the system.
fn grab_screen(r: Rect) -> Result<Frame, String> {
    let app_fills = |b: Rect| win::top_windows().into_iter().any(|h| win::frame_of(h).is_some_and(|f| fills(f, b)));
    let Some((monitor, b)) = monitor_filled_by(r).filter(|&(_, b)| app_fills(b)) else { return copy_screen(r) };
    match dup::grab(monitor, b) {
        Ok(Grab::Frame(f)) => Ok(f),
        // Nothing drawn since Cube began to look: the desktop's copy may be
        // from before the app went full screen.
        Ok(Grab::Nothing) => copy_screen(b).map(Frame::maybe_old),
        Err(e) => {
            static WARNED: std::sync::Once = std::sync::Once::new();
            WARNED.call_once(|| eprintln!("Desktop Duplication failed ({e}); a full-screen app may look frozen"));
            copy_screen(b)
        }
    }
}

fn copy_screen(r: Rect) -> Result<Frame, String> {
    let c = Canvas::new(r.w as i32, r.h as i32)?;
    unsafe { BitBlt(c.mem, 0, 0, c.w, c.h, Some(c.screen), r.x as i32, r.y as i32, SRCCOPY | CAPTUREBLT) }
        .map_err(|e| format!("screen copy failed: {e}"))?;
    Ok(Frame::new(c.w as usize, c.h as usize, c.rgba()?, r))
}

/// PW_RENDERFULLCONTENT: DirectComposition content (browsers, UWP) too.
const PW_RENDERFULLCONTENT: u32 = 2;

/// The app draws its whole window into Cube's bitmap; cropped to `bounds`
/// (the visible frame inside the invisible resize borders).
fn print_window(h: HWND, bounds: Rect) -> Result<Frame, String> {
    let mut wr = RECT::default();
    unsafe { GetWindowRect(h, &mut wr) }.map_err(|e| e.to_string())?;
    let c = Canvas::new(wr.right - wr.left, wr.bottom - wr.top)?;
    if !unsafe { PrintWindow(h, c.mem, PRINT_WINDOW_FLAGS(PW_RENDERFULLCONTENT)) }.as_bool() {
        return Err("the app didn't draw".into());
    }
    let px = c.rgba()?;
    let (ox, oy) = ((bounds.x as i32 - wr.left).max(0) as usize, (bounds.y as i32 - wr.top).max(0) as usize);
    let (w, h) = ((bounds.w as usize).min(c.w as usize - ox), (bounds.h as usize).min(c.h as usize - oy));
    let mut out = Vec::with_capacity(w * h * 4);
    for row in px.chunks_exact(c.w as usize * 4).skip(oy).take(h) {
        out.extend_from_slice(&row[ox * 4..(ox + w) * 4]);
    }
    if out.as_chunks::<4>().0.iter().all(|p| p[0] == 0 && p[1] == 0 && p[2] == 0) {
        return Err("the app drew nothing (black)".into());
    }
    Ok(Frame::new(w, h, out, Rect { x: bounds.x, y: bounds.y, w: w as f64, h: h as f64 }))
}

/// Encode only when OCR or the model actually needs the image.
pub fn jpeg(frame: &Frame) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let enc = jpeg_encoder::Encoder::new(&mut out, 80);
    enc.encode(frame.rgba(), frame.width as u16, frame.height as u16, jpeg_encoder::ColorType::Rgba).map_err(|e| format!("jpeg: {e}"))?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filling_a_monitor() {
        let r = |x, y, w, h| Rect { x, y, w, h };
        let monitor = r(1920.0, 0.0, 2560.0, 1440.0);
        assert!(fills(monitor, monitor));
        // Borderless windows may reach past the edges.
        assert!(fills(r(1912.0, -8.0, 2576.0, 1456.0), monitor));
        // Maximized: the taskbar is still there.
        assert!(!fills(r(1920.0, 0.0, 2560.0, 1400.0), monitor));
        assert!(!fills(r(0.0, 0.0, 2560.0, 1440.0), monitor));
    }

    #[test]
    fn swizzle() {
        let mut px = vec![1, 2, 3, 0, 10, 20, 30, 7];
        bgra_to_rgba(&mut px);
        assert_eq!(px, [3, 2, 1, 255, 30, 20, 10, 255]);
    }
}
