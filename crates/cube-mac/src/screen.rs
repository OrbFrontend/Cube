//! Window and display listing and capture with ScreenCaptureKit and a
//! legacy fallback.

use cube_frame::target_size;
use objc2_core_foundation::CFRetained;
use objc2_core_graphics::CGImage;
use std::ffi::{CStr, c_char, c_void};

use crate::ax::Rect;
pub use cube_frame::{Change, WindowInfo, Display, Frame, Zoom, Moving, changed_around, changed_more_than, changed_share, diff, diff_along, diff_near, diff_near_except, differing, display_for, only_caret_differs, scroll_shift, to_global, to_grid};

type CFTypeRef = *const c_void;

#[repr(C)]
#[derive(Clone, Copy)]
struct CGRect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

#[allow(clashing_extern_declarations)]
#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFArrayGetCount(a: CFTypeRef) -> isize;
    fn CFArrayGetValueAtIndex(a: CFTypeRef, i: isize) -> CFTypeRef;
    fn CFDictionaryGetValue(d: CFTypeRef, k: CFTypeRef) -> CFTypeRef;
    fn CFDictionaryCreate(
        alloc: CFTypeRef,
        keys: *const CFTypeRef,
        values: *const CFTypeRef,
        n: isize,
        kcb: *const c_void,
        vcb: *const c_void,
    ) -> CFTypeRef;
    fn CFNumberGetValue(n: CFTypeRef, ty: isize, out: *mut c_void) -> bool;
    fn CFNumberCreate(alloc: CFTypeRef, ty: isize, v: *const c_void) -> CFTypeRef;
    fn CFStringGetCString(s: CFTypeRef, buf: *mut c_char, len: isize, enc: u32) -> bool;
    fn CFStringCreateWithCString(alloc: CFTypeRef, s: *const c_char, enc: u32) -> CFTypeRef;
    fn CFDataCreateMutable(alloc: CFTypeRef, cap: isize) -> CFTypeRef;
    fn CFDataGetLength(d: CFTypeRef) -> isize;
    fn CFDataGetBytePtr(d: CFTypeRef) -> *const u8;
    fn CFRelease(cf: CFTypeRef);
    static kCFTypeDictionaryKeyCallBacks: [usize; 6];
    static kCFTypeDictionaryValueCallBacks: [usize; 5];
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGWindowListCopyWindowInfo(option: u32, rel: u32) -> CFTypeRef;
    fn CGRectMakeWithDictionaryRepresentation(d: CFTypeRef, r: *mut CGRect) -> bool;
    fn CGImageGetWidth(i: CFTypeRef) -> usize;
    fn CGImageGetHeight(i: CFTypeRef) -> usize;
    fn CGImageRelease(i: CFTypeRef);
    fn CGGetActiveDisplayList(max: u32, displays: *mut u32, count: *mut u32) -> i32;
    fn CGDisplayBounds(display: u32) -> CGRect;
    fn CGMainDisplayID() -> u32;
    fn CGDisplayIsBuiltin(display: u32) -> u32;
    fn CGDisplayMirrorsDisplay(display: u32) -> u32;
    fn CGColorSpaceCreateDeviceRGB() -> CFTypeRef;
    fn CGColorSpaceRelease(c: CFTypeRef);
    fn CGBitmapContextCreate(
        data: *mut c_void,
        w: usize,
        h: usize,
        bpc: usize,
        bpr: usize,
        cs: CFTypeRef,
        info: u32,
    ) -> CFTypeRef;
    fn CGContextSetInterpolationQuality(c: CFTypeRef, q: i32);
    fn CGContextDrawImage(c: CFTypeRef, r: CGRect, img: CFTypeRef);
    fn CGContextRelease(c: CFTypeRef);
    static kCGWindowNumber: CFTypeRef;
    static kCGWindowOwnerPID: CFTypeRef;
    static kCGWindowLayer: CFTypeRef;
    static kCGWindowBounds: CFTypeRef;
    static kCGWindowName: CFTypeRef;
    static kCGWindowAlpha: CFTypeRef;
}

#[link(name = "ImageIO", kind = "framework")]
unsafe extern "C" {
    fn CGImageDestinationCreateWithData(d: CFTypeRef, ty: CFTypeRef, n: usize, opts: CFTypeRef) -> CFTypeRef;
    fn CGImageDestinationAddImage(dest: CFTypeRef, img: CFTypeRef, props: CFTypeRef);
    fn CGImageSourceCreateWithData(data: CFTypeRef, options: CFTypeRef) -> CFTypeRef;
    fn CGImageSourceCreateImageAtIndex(source: CFTypeRef, index: usize, options: CFTypeRef) -> CFTypeRef;
    fn CGImageDestinationFinalize(dest: CFTypeRef) -> bool;
    static kCGImageDestinationLossyCompressionQuality: CFTypeRef;
}

unsafe extern "C" {
    fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
}

const UTF8: u32 = 0x0800_0100;
const ON_SCREEN_ONLY: u32 = 1 << 0;
const INCLUDING_WINDOW: u32 = 1 << 3;
const EXCLUDE_DESKTOP: u32 = 1 << 4;
const IMAGE_IGNORE_FRAMING: u32 = 1 << 0;
const IMAGE_NOMINAL_RESOLUTION: u32 = 1 << 4;

fn num(d: CFTypeRef, key: CFTypeRef) -> Option<f64> {
    let v = unsafe { CFDictionaryGetValue(d, key) };
    if v.is_null() {
        return None;
    }
    let mut out = 0f64;
    unsafe { CFNumberGetValue(v, 13 /* kCFNumberDoubleType */, &mut out as *mut f64 as *mut c_void) }.then_some(out)
}

fn string(v: CFTypeRef) -> Option<String> {
    if v.is_null() {
        return None;
    }
    let mut buf = vec![0 as c_char; 1024];
    unsafe { CFStringGetCString(v, buf.as_mut_ptr(), buf.len() as isize, UTF8) }
        .then(|| unsafe { CStr::from_ptr(buf.as_ptr()) }.to_string_lossy().into_owned())
}

/// `pick` applied to each window description of CGWindowListCopyWindowInfo(`option`), front to back.
fn window_list<T>(option: u32, mut pick: impl FnMut(CFTypeRef) -> Option<T>) -> Vec<T> {
    let list = unsafe { CGWindowListCopyWindowInfo(option, 0) };
    if list.is_null() {
        return vec![];
    }
    let out = (0..unsafe { CFArrayGetCount(list) }).filter_map(|i| pick(unsafe { CFArrayGetValueAtIndex(list, i) })).collect();
    unsafe { CFRelease(list) };
    out
}

/// On-screen, normal-layer windows, front to back.
pub fn windows() -> Vec<WindowInfo> {
    window_list(ON_SCREEN_ONLY | EXCLUDE_DESKTOP, |d| unsafe {
        if num(d, kCGWindowLayer) != Some(0.0) || num(d, kCGWindowAlpha) == Some(0.0) {
            return None;
        }
        let mut r = CGRect { x: 0.0, y: 0.0, w: 0.0, h: 0.0 };
        let b = CFDictionaryGetValue(d, kCGWindowBounds);
        if b.is_null() || !CGRectMakeWithDictionaryRepresentation(b, &mut r) || r.w < 40.0 || r.h < 40.0 {
            return None;
        }
        Some(WindowInfo {
            id: num(d, kCGWindowNumber).unwrap_or(0.0) as u32,
            pid: num(d, kCGWindowOwnerPID).unwrap_or(0.0) as i32,
            bounds: Rect { x: r.x, y: r.y, w: r.w, h: r.h },
            title: string(CFDictionaryGetValue(d, kCGWindowName)),
        })
    })
}

/// Ids of every on-screen window (any layer: panels, menus, overlays) of these processes.
fn window_ids_of(pids: &[i32]) -> Vec<u32> {
    if pids.is_empty() {
        return vec![];
    }
    window_list(ON_SCREEN_ONLY, |d| unsafe {
        let pid = num(d, kCGWindowOwnerPID)?;
        pids.contains(&(pid as i32)).then(|| num(d, kCGWindowNumber).unwrap_or(0.0) as u32)
    })
}

/// macOS can leave chosen windows out of a display capture (`capture_display`).
pub const HIDES_WINDOWS: bool = true;

/// Whether a window's capture is of the whole display it is on: never here.
pub fn windows_show_display() -> bool {
    false
}

/// Active displays, mirrors left out, numbered left to right (`order_displays`).
pub fn displays() -> Vec<Display> {
    let mut ids = [0u32; 32];
    let mut n = 0u32;
    if unsafe { CGGetActiveDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut n) } != 0 {
        return vec![];
    }
    let main = unsafe { CGMainDisplayID() };
    let mut out: Vec<Display> = ids[..(n as usize).min(ids.len())]
        .iter()
        .filter(|&&id| unsafe { CGDisplayMirrorsDisplay(id) } == 0)
        .map(|&id| {
            let r = unsafe { CGDisplayBounds(id) };
            let label = if unsafe { CGDisplayIsBuiltin(id) } != 0 { "built-in" } else { "external" };
            Display { id, bounds: Rect { x: r.x, y: r.y, w: r.w, h: r.h }, main: id == main, label: label.into() }
        })
        .collect();
    cube_frame::order_displays(&mut out);
    out
}

/// No system prompt is kept from Cube's view on macOS: the OS keeps
/// synthetic input away from its own consent dialogs. (Linux has a list.)
pub fn is_protected(_pid: i32) -> bool {
    false
}

/// The front-most window of a process.
pub fn front_window(pid: i32) -> Option<WindowInfo> {
    windows().into_iter().find(|w| w.pid == pid)
}

pub fn window(id: u32) -> Option<WindowInfo> {
    windows().into_iter().find(|w| w.id == id)
}

type CreateImage = unsafe extern "C" fn(CGRect, u32, u32, u32) -> CFTypeRef;

fn create_image_fn() -> Option<CreateImage> {
    let p = unsafe { dlsym(-2isize as *mut c_void /* RTLD_DEFAULT */, c"CGWindowListCreateImage".as_ptr()) };
    (!p.is_null()).then(|| unsafe { std::mem::transmute::<*mut c_void, CreateImage>(p) })
}

/// What to capture.
#[derive(Clone)]
enum Shot {
    Window(u32),
    /// A display, minus these windows.
    Display(u32, Vec<u32>),
}

/// Capture one window, scaled so the long side is at most `max_side` points.
pub fn capture(win: &WindowInfo, max_side: usize) -> Result<Frame, String> {
    capture_shot(Shot::Window(win.id), win.bounds, Some(max_side))
}

/// Capture a whole display as you see it, minus every window of the `hide`
/// processes (Cube itself and its ghost, the terminal it runs in, apps it
/// must never look at): what is behind them shows instead.
pub fn capture_display(d: &Display, hide: &[i32], max_side: usize) -> Result<Frame, String> {
    capture_shot(Shot::Display(d.id, window_ids_of(hide)), d.bounds, Some(max_side))
}

/// For zoom, keep the backing pixels until after the crop.
pub fn capture_source(win: &WindowInfo) -> Result<Frame, String> {
    capture_shot(Shot::Window(win.id), win.bounds, None)
}

pub fn display_source(d: &Display, hide: &[i32]) -> Result<Frame, String> {
    capture_shot(Shot::Display(d.id, window_ids_of(hide)), d.bounds, None)
}

/// ScreenCaptureKit first; the obsoleted CGWindowListCreateImage as fallback
/// (warned once for windows and once for displays).
fn capture_shot(shot: Shot, bounds: Rect, max_side: Option<usize>) -> Result<Frame, String> {
    let e = match capture_sck(shot.clone(), bounds, max_side) {
        Ok(f) => return Ok(f),
        Err(e) => e,
    };
    static WARNED: [std::sync::Once; 2] = [std::sync::Once::new(), std::sync::Once::new()];
    let (warned, note) = match shot {
        Shot::Window(_) => (&WARNED[0], ""),
        Shot::Display(..) => (&WARNED[1], ", which can't hide Cube's own windows"),
    };
    warned.call_once(|| eprintln!("ScreenCaptureKit failed ({e}); falling back to CGWindowListCreateImage{note}"));
    capture_legacy(&shot, bounds, max_side)
}

/// Let ScreenCaptureKit produce the small watch frame directly. A small
/// window is already at model resolution, so don't grab it twice.
pub fn capture_watch(win: &WindowInfo, side: usize, full: usize, look: impl FnOnce(&Frame) -> bool) -> Result<(Frame, Option<Frame>), String> {
    cube_frame::capture_watch(win.bounds, |s| capture(win, s), side, full, look)
}

/// `capture_watch` for a whole display.
pub fn capture_display_watch(d: &Display, hide: &[i32], side: usize, full: usize, look: impl FnOnce(&Frame) -> bool) -> Result<(Frame, Option<Frame>), String> {
    cube_frame::capture_watch(d.bounds, |s| capture_display(d, hide, s), side, full, look)
}

fn capture_sck(shot: Shot, bounds: Rect, max_side: Option<usize>) -> Result<Frame, String> {
    use block2::RcBlock;
    use objc2::AnyThread;
    use objc2_foundation::{NSArray, NSError};
    use objc2_screen_capture_kit::{SCContentFilter, SCScreenshotManager, SCShareableContent, SCStreamConfiguration};

    let (tx, rx) = std::sync::mpsc::channel::<Result<Frame, String>>();
    let content_handler = RcBlock::new(move |content: *mut SCShareableContent, _err: *mut NSError| {
        let tx = tx.clone();
        let Some(content) = (unsafe { content.as_ref() }) else {
            let _ = tx.send(Err("no shareable content (Screen Recording permission?)".into()));
            return;
        };
        let windows = unsafe { content.windows() };
        let config = unsafe { SCStreamConfiguration::new() };
        let filter = match &shot {
            Shot::Window(id) => {
                let Some(scw) = windows.iter().find(|w| unsafe { w.windowID() } == *id) else {
                    let _ = tx.send(Err(format!("window {id} not shareable")));
                    return;
                };
                unsafe { config.setIgnoreShadowsSingleWindow(true) };
                unsafe { SCContentFilter::initWithDesktopIndependentWindow(SCContentFilter::alloc(), &scw) }
            }
            Shot::Display(id, hidden) => {
                let Some(display) = unsafe { content.displays() }.iter().find(|d| unsafe { d.displayID() } == *id) else {
                    let _ = tx.send(Err(format!("display {id} not shareable")));
                    return;
                };
                let excluded: Vec<_> = windows.iter().filter(|w| hidden.contains(&unsafe { w.windowID() })).collect();
                let excluded = NSArray::from_retained_slice(&excluded);
                unsafe { SCContentFilter::initWithDisplay_excludingWindows(SCContentFilter::alloc(), &display, &excluded) }
            }
        };
        let (w, h) = match max_side {
            Some(side) => target_size(bounds, side),
            None => {
                let scale = unsafe { filter.pointPixelScale() }.max(1.0) as f64;
                target_size(Rect { w: bounds.w * scale, h: bounds.h * scale, ..bounds }, usize::MAX)
            }
        };
        unsafe {
            config.setWidth(w);
            config.setHeight(h);
            config.setShowsCursor(false);
        }
        let img_handler = RcBlock::new(move |img: *mut CGImage, _e: *mut NSError| {
            if img.is_null() {
                let _ = tx.send(Err("ScreenCaptureKit returned no image".into()));
            } else {
                // Convert while the callback owns the image. A late reply
                // after a timeout now drops its pixels with the channel.
                let frame = unsafe { from_cgimage(img as CFTypeRef, bounds, w, h) };
                let _ = tx.send(frame);
            }
        });
        unsafe { SCScreenshotManager::captureImageWithFilter_configuration_completionHandler(&filter, &config, Some(&img_handler)) };
    });
    unsafe { SCShareableContent::getShareableContentWithCompletionHandler(&content_handler) };
    // Keep the main run loop turning in case a handler is delivered on the main queue.
    let start = std::time::Instant::now();
    loop {
        match rx.try_recv() {
            Ok(r) => return r,
            Err(std::sync::mpsc::TryRecvError::Empty) if start.elapsed().as_secs() < 4 => crate::overlay::pump(0.005),
            Err(_) => return Err("ScreenCaptureKit timed out".into()),
        }
    }
}

fn capture_legacy(shot: &Shot, bounds: Rect, max_side: Option<usize>) -> Result<Frame, String> {
    let f = create_image_fn().ok_or("CGWindowListCreateImage is gone and ScreenCaptureKit failed")?;
    let resolution = if max_side.is_some() { IMAGE_NOMINAL_RESOLUTION } else { 0 };
    let img = match shot {
        Shot::Window(id) => {
            let null_rect = CGRect { x: f64::INFINITY, y: f64::INFINITY, w: 0.0, h: 0.0 };
            unsafe { f(null_rect, INCLUDING_WINDOW, *id, IMAGE_IGNORE_FRAMING | resolution) }
        }
        // Everything on screen in the display's bounds: hidden windows included.
        Shot::Display(..) => {
            let r = CGRect { x: bounds.x, y: bounds.y, w: bounds.w, h: bounds.h };
            unsafe { f(r, ON_SCREEN_ONLY, 0, resolution) }
        }
    };
    if img.is_null() {
        return Err("capture returned nothing (window gone or no Screen Recording permission?)".into());
    }
    let (w, h) = match max_side {
        Some(side) => target_size(bounds, side),
        None => unsafe { (CGImageGetWidth(img), CGImageGetHeight(img)) },
    };
    let frame = unsafe { from_cgimage(img, bounds, w, h) };
    unsafe { CGImageRelease(img) };
    frame
}

/// Draw a borrowed CGImage into a tightly packed frame of w×h.
unsafe fn from_cgimage(img: CFTypeRef, bounds: Rect, w: usize, h: usize) -> Result<Frame, String> {
    unsafe {
        let cs = CGColorSpaceCreateDeviceRGB();
        // RGBA, premultiplied last, 32-bit big endian.
        // Draw directly into the final buffer. The context is released before
        // the Vec is moved and never owns its storage.
        let mut rgba = vec![0u8; w * h * 4];
        let ctx = CGBitmapContextCreate(rgba.as_mut_ptr().cast(), w, h, 8, w * 4, cs, 1 | (4 << 12));
        CGColorSpaceRelease(cs);
        if ctx.is_null() {
            return Err("bitmap context failed".into());
        }
        CGContextSetInterpolationQuality(ctx, 3);
        CGContextDrawImage(ctx, CGRect { x: 0.0, y: 0.0, w: w as f64, h: h as f64 }, img);
        CGContextRelease(ctx);
        Ok(Frame::new(w, h, rgba, bounds))
    }
}

/// An image file's bytes, in any format ImageIO reads.
pub fn decode(bytes: &[u8]) -> Result<Frame, String> {
    let data = objc2_core_foundation::CFData::from_bytes(bytes);
    let unreadable = || "the image can't be read".to_string();
    let frame = unsafe {
        let source = CGImageSourceCreateWithData((&*data as *const objc2_core_foundation::CFData).cast(), std::ptr::null());
        if source.is_null() {
            return Err(unreadable());
        }
        let img = CGImageSourceCreateImageAtIndex(source, 0, std::ptr::null());
        CFRelease(source);
        if img.is_null() {
            return Err(unreadable());
        }
        let (w, h) = (CGImageGetWidth(img), CGImageGetHeight(img));
        let frame = from_cgimage(img, Rect { x: 0.0, y: 0.0, w: w as f64, h: h as f64 }, w, h);
        CGImageRelease(img);
        frame?
    };
    // Premultiplied: what is transparent lets white through.
    let mut px = frame.rgba().to_vec();
    for p in px.as_chunks_mut::<4>().0.iter_mut().filter(|p| p[3] < 255) {
        let white = 255 - p[3];
        for c in p.iter_mut() {
            *c = c.saturating_add(white);
        }
    }
    Ok(Frame::picture(frame.width, frame.height, px))
}

/// Only model observations and explicit shots need ImageIO. Keep the same
/// device RGB, premultiplied-last layout and quality as the bitmap context.
pub fn jpeg(frame: &Frame) -> Result<Vec<u8>, String> {
    let img = image_from_frame(frame)?;
    unsafe { encode_jpeg(&*img as *const CGImage as CFTypeRef, 0.8) }
}

fn image_from_frame(frame: &Frame) -> Result<CFRetained<CGImage>, String> {
    use objc2_core_foundation::CFData;
    use objc2_core_graphics::{CGBitmapInfo, CGColorRenderingIntent, CGColorSpace, CGDataProvider};

    let data = CFData::from_bytes(frame.rgba());
    let provider = CGDataProvider::with_cf_data(Some(&data)).ok_or("image provider failed")?;
    let rgb = CGColorSpace::new_device_rgb().ok_or("RGB color space unavailable")?;
    unsafe {
        CGImage::new(frame.width, frame.height, 8, 32, frame.width * 4, Some(&rgb),
            CGBitmapInfo(1 | (4 << 12)), Some(&provider), std::ptr::null(), false,
            CGColorRenderingIntent::RenderingIntentDefault)
    }.ok_or_else(|| "creating image for JPEG failed".into())
}

unsafe fn encode_jpeg(img: CFTypeRef, quality: f64) -> Result<Vec<u8>, String> {
    unsafe {
        let data = CFDataCreateMutable(std::ptr::null(), 0);
        let ty = CFStringCreateWithCString(std::ptr::null(), c"public.jpeg".as_ptr(), UTF8);
        let dest = CGImageDestinationCreateWithData(data, ty, 1, std::ptr::null());
        CFRelease(ty);
        if dest.is_null() {
            CFRelease(data);
            return Err("jpeg encoder unavailable".into());
        }
        let q = CFNumberCreate(std::ptr::null(), 13, &quality as *const f64 as *const c_void);
        let keys = [kCGImageDestinationLossyCompressionQuality];
        let vals = [q];
        let props = CFDictionaryCreate(
            std::ptr::null(),
            keys.as_ptr(),
            vals.as_ptr(),
            1,
            &kCFTypeDictionaryKeyCallBacks as *const _ as *const c_void,
            &kCFTypeDictionaryValueCallBacks as *const _ as *const c_void,
        );
        CGImageDestinationAddImage(dest, img, props);
        let ok = CGImageDestinationFinalize(dest);
        CFRelease(props);
        CFRelease(q);
        CFRelease(dest);
        if !ok || CFDataGetLength(data) == 0 {
            CFRelease(data);
            return Err("jpeg encode failed".into());
        }
        let out = std::slice::from_raw_parts(CFDataGetBytePtr(data), CFDataGetLength(data) as usize).to_vec();
        CFRelease(data);
        Ok(out)
    }
}

/// The front-most normal window containing global point (x, y).
pub fn topmost_at(x: f64, y: f64) -> Option<WindowInfo> {
    windows().into_iter().find(|w| w.bounds.contains(x, y))
}

/// Pick a window of `pid`: by id or title substring when given, else the
/// app's AX main window (matched by frame), else its front-most window.
pub fn pick_window(pid: i32, want: Option<&str>, main_frame: Option<Rect>) -> Option<WindowInfo> {
    let mine = windows().into_iter().filter(|w| w.pid == pid).collect();
    cube_frame::pick_window(mine, want, main_frame)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_keeps_channel_order_and_top_left_origin() {
        let bounds = Rect { x: 4.0, y: 12.0, w: 3.0, h: 2.0 };
        let pixels = vec![
            255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255,
            0, 0, 0, 255, 255, 255, 255, 255, 0, 0, 0, 0,
        ];
        let original = Frame::new(3, 2, pixels, bounds);
        let img = image_from_frame(&original).unwrap();
        let result = unsafe { from_cgimage(&*img as *const CGImage as CFTypeRef, bounds, 3, 2) }.unwrap();
        assert_eq!(result.rgba(), original.rgba());
    }

    #[test]
    fn jpeg_from_pixels() {
        let frame = Frame::new(31, 17, vec![255; 31 * 17 * 4], Rect { x: 0.0, y: 0.0, w: 31.0, h: 17.0 });
        let bytes = jpeg(&frame).unwrap();
        assert_eq!(&bytes[..2], &[0xff, 0xd8]);
        assert!(bytes.ends_with(&[0xff, 0xd9]));
    }
}
