//! Window and display listing and capture with ScreenCaptureKit and a
//! legacy fallback.

use std::ffi::c_void;
use std::ptr::NonNull;

use cube_frame::target_size;
use objc2_core_foundation::{CFData, CFDictionary, CFMutableData, CFNumber, CFRetained, CFString, CFType, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapInfo, CGColorRenderingIntent, CGColorSpace, CGContext, CGDataProvider, CGDisplayBounds, CGDisplayMirrorsDisplay, CGError,
    CGGetActiveDisplayList, CGImage, CGInterpolationQuality, CGMainDisplayID, CGRectMakeWithDictionaryRepresentation, CGWindowImageOption,
    CGWindowListCopyWindowInfo, CGWindowListOption, kCGWindowAlpha, kCGWindowBounds, kCGWindowLayer, kCGWindowName, kCGWindowNumber, kCGWindowOwnerPID,
};

use crate::ax::Rect;
pub use cube_frame::{Change, WindowInfo, Display, Frame, Zoom, Moving, caret_blinked_at, changed_around, changed_more_than, changed_share, diff, diff_along, diff_near, diff_near_except, differing, display_for, only_caret_differs, only_caret_differs_beside, scroll_shift, to_global, to_grid};

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGDisplayIsBuiltin(display: u32) -> u32;
}

#[link(name = "ImageIO", kind = "framework")]
unsafe extern "C" {
    fn CGImageDestinationCreateWithData(d: &CFMutableData, ty: &CFString, n: usize, opts: *const c_void) -> Option<NonNull<CFType>>;
    fn CGImageDestinationAddImage(dest: &CFType, img: &CGImage, props: &CFDictionary);
    fn CGImageSourceCreateWithData(data: &CFData, options: *const c_void) -> Option<NonNull<CFType>>;
    fn CGImageSourceCreateImageAtIndex(source: &CFType, index: usize, options: *const c_void) -> Option<NonNull<CGImage>>;
    fn CGImageDestinationFinalize(dest: &CFType) -> bool;
    static kCGImageDestinationLossyCompressionQuality: &'static CFString;
}

/// RGBA, premultiplied last, 32-bit big endian.
const RGBA: u32 = 1 | (4 << 12);

/// What macOS tells of a window.
type About = CFDictionary<CFString, CFType>;

fn num(d: &About, key: &CFString) -> Option<f64> {
    d.get(key)?.downcast_ref::<CFNumber>()?.as_f64()
}

fn rect(r: CGRect) -> Rect {
    Rect { x: r.origin.x, y: r.origin.y, w: r.size.width, h: r.size.height }
}

fn cg_rect(r: Rect) -> CGRect {
    CGRect::new(CGPoint::new(r.x, r.y), CGSize::new(r.w, r.h))
}

/// `pick` applied to each window description of CGWindowListCopyWindowInfo(`option`), front to back.
fn window_list<T>(option: CGWindowListOption, pick: impl FnMut(CFRetained<About>) -> Option<T>) -> Vec<T> {
    let Some(list) = CGWindowListCopyWindowInfo(option, 0) else { return vec![] };
    // SAFETY: that is what the list is documented to have.
    unsafe { list.cast_unchecked::<About>() }.iter().filter_map(pick).collect()
}

/// On-screen, normal-layer windows, front to back.
pub fn windows() -> Vec<WindowInfo> {
    window_list(CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements, |d| unsafe {
        if num(&d, kCGWindowLayer) != Some(0.0) || num(&d, kCGWindowAlpha) == Some(0.0) {
            return None;
        }
        let mut r = CGRect::ZERO;
        let b = d.get(kCGWindowBounds)?;
        if !CGRectMakeWithDictionaryRepresentation(b.downcast_ref(), &mut r) || r.size.width < 40.0 || r.size.height < 40.0 {
            return None;
        }
        Some(WindowInfo {
            id: num(&d, kCGWindowNumber).unwrap_or(0.0) as u32,
            pid: num(&d, kCGWindowOwnerPID).unwrap_or(0.0) as i32,
            bounds: rect(r),
            // Not one of a kilobyte or more.
            title: d.get(kCGWindowName).and_then(|t| t.downcast_ref::<CFString>().map(|t| t.to_string())).filter(|t| t.len() < 1024),
        })
    })
}

/// Ids of every on-screen window (any layer: panels, menus, overlays) of these processes.
fn window_ids_of(pids: &[i32]) -> Vec<u32> {
    if pids.is_empty() {
        return vec![];
    }
    window_list(CGWindowListOption::OptionOnScreenOnly, |d| unsafe {
        let pid = num(&d, kCGWindowOwnerPID)?;
        pids.contains(&(pid as i32)).then(|| num(&d, kCGWindowNumber).unwrap_or(0.0) as u32)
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
    if unsafe { CGGetActiveDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut n) } != CGError::Success {
        return vec![];
    }
    let main = CGMainDisplayID();
    let mut out: Vec<Display> = ids[..(n as usize).min(ids.len())]
        .iter()
        .filter(|&&id| CGDisplayMirrorsDisplay(id) == 0)
        .map(|&id| {
            let label = if unsafe { CGDisplayIsBuiltin(id) } != 0 { "built-in" } else { "external" };
            Display { id, bounds: rect(CGDisplayBounds(id)), main: id == main, label: label.into() }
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

type CreateImage = unsafe extern "C" fn(CGRect, CGWindowListOption, u32, CGWindowImageOption) -> Option<NonNull<CGImage>>;

fn create_image_fn() -> Option<CreateImage> {
    let p = unsafe { libc::dlsym(libc::RTLD_DEFAULT, c"CGWindowListCreateImage".as_ptr()) };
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
            // Convert while the callback owns the image. A late reply
            // after a timeout now drops its pixels with the channel.
            let img = unsafe { img.as_ref() }.ok_or("ScreenCaptureKit returned no image".into());
            let _ = tx.send(img.and_then(|img| from_cgimage(img, bounds, w, h)));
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
    let resolution = if max_side.is_some() { CGWindowImageOption::NominalResolution } else { CGWindowImageOption::empty() };
    let img = match shot {
        Shot::Window(id) => {
            let null_rect = CGRect::new(CGPoint::new(f64::INFINITY, f64::INFINITY), CGSize::ZERO);
            unsafe { f(null_rect, CGWindowListOption::OptionIncludingWindow, *id, CGWindowImageOption::BoundsIgnoreFraming | resolution) }
        }
        // Everything on screen in the display's bounds: hidden windows included.
        Shot::Display(..) => unsafe { f(cg_rect(bounds), CGWindowListOption::OptionOnScreenOnly, 0, resolution) },
    };
    let img = img.ok_or("capture returned nothing (window gone or no Screen Recording permission?)")?;
    // SAFETY: a Create function's result is ours to release.
    let img = unsafe { CFRetained::from_raw(img) };
    let (w, h) = match max_side {
        Some(side) => target_size(bounds, side),
        None => (CGImage::width(Some(&img)), CGImage::height(Some(&img))),
    };
    from_cgimage(&img, bounds, w, h)
}

/// Draw an image into a tightly packed frame of w×h.
fn from_cgimage(img: &CGImage, bounds: Rect, w: usize, h: usize) -> Result<Frame, String> {
    // Draw directly into the final buffer. The context is released before
    // the Vec is moved and never owns its storage.
    let mut rgba = vec![0u8; w * h * 4];
    let rgb = CGColorSpace::new_device_rgb();
    let ctx = unsafe { CGBitmapContextCreate(rgba.as_mut_ptr().cast(), w, h, 8, w * 4, rgb.as_deref(), RGBA) }.ok_or("bitmap context failed")?;
    CGContext::set_interpolation_quality(Some(&ctx), CGInterpolationQuality::High);
    CGContext::draw_image(Some(&ctx), cg_rect(Rect { x: 0.0, y: 0.0, w: w as f64, h: h as f64 }), Some(img));
    drop(ctx);
    Ok(Frame::new(w, h, rgba, bounds))
}

/// An image file's bytes, in any format ImageIO reads.
pub fn decode(bytes: &[u8]) -> Result<Frame, String> {
    const UNREADABLE: &str = "the image can't be read";
    // SAFETY: what a Create function returns is ours to release.
    let img = unsafe {
        let source = CFRetained::from_raw(CGImageSourceCreateWithData(&CFData::from_bytes(bytes), std::ptr::null()).ok_or(UNREADABLE)?);
        CFRetained::from_raw(CGImageSourceCreateImageAtIndex(&source, 0, std::ptr::null()).ok_or(UNREADABLE)?)
    };
    let (w, h) = (CGImage::width(Some(&img)), CGImage::height(Some(&img)));
    let frame = from_cgimage(&img, Rect { x: 0.0, y: 0.0, w: w as f64, h: h as f64 }, w, h)?;
    // Premultiplied: what is transparent lets white through.
    let mut px = frame.rgba().to_vec();
    for p in px.as_chunks_mut::<4>().0.iter_mut().filter(|p| p[3] < 255) {
        let white = 255 - p[3];
        for c in p.iter_mut() {
            *c = c.saturating_add(white);
        }
    }
    Ok(Frame::picture(w, h, px))
}

/// Only model observations and explicit shots need ImageIO. Keep the same
/// device RGB, premultiplied-last layout and quality as the bitmap context.
pub fn jpeg(frame: &Frame) -> Result<Vec<u8>, String> {
    let img = image_from_frame(frame)?;
    const UNAVAILABLE: &str = "jpeg encoder unavailable";
    let data = CFMutableData::new(None, 0).ok_or(UNAVAILABLE)?;
    // SAFETY: a Create function's result is ours to release, and the options
    // are what ImageIO documents for this key.
    let finished = unsafe {
        let dest = CGImageDestinationCreateWithData(&data, &CFString::from_str("public.jpeg"), 1, std::ptr::null()).ok_or(UNAVAILABLE)?;
        let dest = CFRetained::from_raw(dest);
        let quality = CFDictionary::from_slices(&[kCGImageDestinationLossyCompressionQuality], &[&*CFNumber::new_f64(0.8)]);
        CGImageDestinationAddImage(&dest, &img, quality.as_opaque());
        CGImageDestinationFinalize(&dest)
    };
    if !finished || data.is_empty() { Err("jpeg encode failed".into()) } else { Ok(data.to_vec()) }
}

fn image_from_frame(frame: &Frame) -> Result<CFRetained<CGImage>, String> {
    let data = CFData::from_bytes(frame.rgba());
    let provider = CGDataProvider::with_cf_data(Some(&data)).ok_or("image provider failed")?;
    let rgb = CGColorSpace::new_device_rgb().ok_or("RGB color space unavailable")?;
    unsafe {
        CGImage::new(frame.width, frame.height, 8, 32, frame.width * 4, Some(&rgb),
            CGBitmapInfo(RGBA), Some(&provider), std::ptr::null(), false,
            CGColorRenderingIntent::RenderingIntentDefault)
    }.ok_or_else(|| "creating image for JPEG failed".into())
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
        let result = from_cgimage(&img, bounds, 3, 2).unwrap();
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
