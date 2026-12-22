//! Lab 58: where a ScreenCaptureKit capture spends its time: listing the
//! shareable content, or taking the picture. Run it from a terminal with
//! Screen Recording permission, another app's window in view. Prints times
//! and sizes only; pictures are dropped, nothing is saved or sent.
use std::sync::mpsc;
use std::time::{Duration, Instant};

use block2::RcBlock;
use objc2::{AnyThread, rc::Retained};
use objc2_core_graphics::CGImage;
use objc2_foundation::{NSArray, NSDate, NSError, NSRunLoop};
use objc2_screen_capture_kit::{SCContentFilter, SCScreenshotManager, SCShareableContent, SCStreamConfiguration};

#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {
    fn NSApplicationLoad() -> bool;
}
#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGMainDisplayID() -> u32;
}

const ROUNDS: usize = 15;

/// Moved between ScreenCaptureKit's queue and this thread; one uses it at a time.
struct Moved<T>(T);
unsafe impl<T> Send for Moved<T> {}

/// Wait as Cube does, with the run loop turning.
fn wait<T>(rx: mpsc::Receiver<Result<T, String>>) -> Result<T, String> {
    let t = Instant::now();
    loop {
        match rx.try_recv() {
            Ok(r) => return r,
            Err(mpsc::TryRecvError::Empty) if t.elapsed() < Duration::from_secs(4) => {
                NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.001));
            }
            Err(_) => return Err("timed out (Screen Recording permission?)".into()),
        }
    }
}

fn content() -> Result<Retained<SCShareableContent>, String> {
    let (tx, rx) = mpsc::channel();
    let done = RcBlock::new(move |c: *mut SCShareableContent, _: *mut NSError| {
        let _ = tx.send(unsafe { Retained::retain(c) }.map(Moved).ok_or("no content (Screen Recording permission?)".to_string()));
    });
    unsafe { SCShareableContent::getShareableContentWithCompletionHandler(&done) };
    wait(rx).map(|m| m.0)
}

fn shoot(filter: &SCContentFilter, (w, h): (f64, f64)) -> Result<(usize, usize), String> {
    let config = unsafe { SCStreamConfiguration::new() };
    let k = (1440.0 / w.max(h)).min(1.0);
    unsafe {
        config.setWidth((w * k) as usize);
        config.setHeight((h * k) as usize);
        config.setShowsCursor(false);
    }
    let (tx, rx) = mpsc::channel();
    let done = RcBlock::new(move |img: *mut CGImage, _: *mut NSError| {
        let _ = tx.send(unsafe { img.as_ref() }.map(|i| (CGImage::width(Some(i)), CGImage::height(Some(i)))).ok_or("no image".to_string()));
    });
    unsafe { SCScreenshotManager::captureImageWithFilter_configuration_completionHandler(filter, &config, Some(&done)) };
    wait(rx)
}

fn window_filter(c: &SCShareableContent, id: u32) -> Option<Retained<SCContentFilter>> {
    let w = unsafe { c.windows() }.iter().find(|w| unsafe { w.windowID() } == id)?;
    Some(unsafe { SCContentFilter::initWithDesktopIndependentWindow(SCContentFilter::alloc(), &w) })
}

fn display_filter(c: &SCShareableContent) -> Option<Retained<SCContentFilter>> {
    let d = unsafe { c.displays() }.iter().next()?;
    Some(unsafe { SCContentFilter::initWithDisplay_excludingWindows(SCContentFilter::alloc(), &d, &NSArray::new()) })
}

fn row(what: &str, mut ms: Vec<f64>) {
    ms.sort_by(f64::total_cmp);
    println!("{what:44} p50 {:6.1}  p90 {:6.1}  max {:6.1} ms", ms[ms.len() / 2], ms[ms.len() * 9 / 10], ms[ms.len() - 1]);
}

fn timed<T>(f: impl Fn() -> Result<T, String>) -> Result<Vec<f64>, String> {
    (0..ROUNDS)
        .map(|_| {
            // Spaced like a settling pass: back to back would flatter it.
            std::thread::sleep(Duration::from_millis(100));
            let t = Instant::now();
            f().map(|_| t.elapsed().as_secs_f64() * 1000.0)
        })
        .collect()
}

fn main() -> Result<(), String> {
    // Filters need a window server connection; Cube has one through AppKit.
    unsafe {
        NSApplicationLoad();
        CGMainDisplayID();
    }
    let first = content()?;
    let windows = unsafe { first.windows() };
    let size = |r: objc2_core_foundation::CGRect| (r.size.width, r.size.height);
    let win = windows
        .iter()
        .filter(|w| unsafe { w.isOnScreen() && w.windowLayer() == 0 })
        .max_by(|a, b| {
            let area = |r: (f64, f64)| r.0 * r.1;
            unsafe { area(size(a.frame())).total_cmp(&area(size(b.frame()))) }
        })
        .ok_or("no window on screen")?;
    let (id, ws) = unsafe { (win.windowID(), size(win.frame())) };
    let ds = unsafe { first.displays() }.iter().next().map(|d| unsafe { size(d.frame()) }).ok_or("no display")?;
    println!("{} windows listed; largest {:.0}x{:.0}; display {:.0}x{:.0}; {ROUNDS} rounds", windows.len(), ws.0, ws.1, ds.0, ds.1);

    row("list the shareable content", timed(content)?);
    let (wf, df) = (window_filter(&first, id).ok_or("window gone")?, display_filter(&first).ok_or("no display")?);
    row("window: picture, one filter kept", timed(|| shoot(&wf, ws))?);
    row("window: picture, new filter from kept list", timed(|| shoot(&*window_filter(&first, id).ok_or("window gone")?, ws))?);
    row("window: list and picture (Cube today)", timed(|| shoot(&*window_filter(&*content()?, id).ok_or("window gone")?, ws))?);
    row("display: picture, one filter kept", timed(|| shoot(&df, ds))?);
    row("display: list and picture (Cube today)", timed(|| shoot(&*display_filter(&*content()?).ok_or("no display")?, ds))?);
    Ok(())
}
