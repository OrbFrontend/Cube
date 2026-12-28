//! The ghost cursor: a click-through overlay that shows where the agent is
//! about to act, and says so when it borrows the real mouse.
//! Main thread only; the caller pumps the run loop through these methods.

use objc2::rc::Retained;
use objc2::MainThreadOnly;
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSBox, NSBoxType, NSColor, NSFont, NSScreen,
    NSTextField, NSTitlePosition, NSWindow, NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_foundation::{MainThreadMarker, NSDate, NSPoint, NSRect, NSRunLoop, NSSize, NSString};

const W: f64 = 340.0;
const H: f64 = 70.0;
const RING: f64 = 34.0;
// Ring centre inside the overlay window (window-local, bottom-left origin).
const CX: f64 = 4.0 + RING / 2.0;
const CY: f64 = H / 2.0;

pub struct Overlay {
    win: Retained<NSWindow>,
    ring: Retained<NSBox>,
    label: Retained<NSTextField>,
    primary_h: f64,
    pos: Option<(f64, f64)>,
}

fn color(r: f64, g: f64, b: f64, a: f64) -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, a)
}

/// Let AppKit draw for `secs`. Any other thread than the main one only waits:
/// its run loop has nothing to run and comes back at once, which would make
/// every wait there a busy loop (lab 79).
pub fn pump(secs: f64) {
    if MainThreadMarker::new().is_none() {
        std::thread::sleep(std::time::Duration::from_secs_f64(secs.max(0.0)));
        return;
    }
    crate::keys::refresh();
    let date = NSDate::dateWithTimeIntervalSinceNow(secs);
    NSRunLoop::currentRunLoop().runUntilDate(&date);
}

impl Overlay {
    /// `None` off the main thread.
    pub fn new() -> Option<Self> {
        let mtm = MainThreadMarker::new()?;
        let app = NSApplication::sharedApplication(mtm);
        // No Dock icon, never takes focus.
        app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
        let primary_h = NSScreen::screens(mtm).firstObject().map(|s| s.frame().size.height)?;

        let rect = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(W, H));
        let win = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                rect,
                NSWindowStyleMask::Borderless,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        unsafe { win.setReleasedWhenClosed(false) };
        win.setOpaque(false);
        win.setHasShadow(false);
        win.setBackgroundColor(Some(&NSColor::clearColor()));
        win.setIgnoresMouseEvents(true);
        win.setLevel(1000); // NSScreenSaverWindowLevel: above everything, still click-through
        win.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::Stationary
                | NSWindowCollectionBehavior::IgnoresCycle
                | NSWindowCollectionBehavior::FullScreenAuxiliary,
        );

        let content = win.contentView()?;
        let ring = NSBox::initWithFrame(NSBox::alloc(mtm), NSRect::new(NSPoint::new(CX - RING / 2.0, CY - RING / 2.0), NSSize::new(RING, RING)));
        ring.setBoxType(NSBoxType::Custom);
        ring.setTitlePosition(NSTitlePosition::NoTitle);
        ring.setCornerRadius(RING / 2.0);
        ring.setBorderWidth(3.0);
        ring.setBorderColor(&color(0.36, 0.55, 1.0, 0.95));
        ring.setFillColor(&color(0.36, 0.55, 1.0, 0.18));
        content.addSubview(&ring);

        let label = NSTextField::labelWithString(&NSString::from_str(""), mtm);
        label.setFrame(NSRect::new(NSPoint::new(CX + RING / 2.0 + 6.0, CY - 11.0), NSSize::new(W - RING - 16.0, 22.0)));
        label.setFont(Some(&NSFont::boldSystemFontOfSize(13.0)));
        label.setTextColor(Some(&NSColor::whiteColor()));
        label.setDrawsBackground(true);
        label.setBackgroundColor(Some(&color(0.1, 0.12, 0.18, 0.85)));
        content.addSubview(&label);

        Some(Self { win, ring, label, primary_h, pos: None })
    }

    fn place(&self, x: f64, y: f64) {
        // CG global (top-left origin) → Cocoa global (bottom-left of the primary screen).
        self.win.setFrameOrigin(NSPoint::new(x - CX, self.primary_h - y - CY));
    }

    /// Glide the ghost to global point (x, y) and show `text` beside it.
    /// `borrowing` turns it orange: the real cursor is about to move.
    pub fn show(&mut self, x: f64, y: f64, text: &str, borrowing: bool) {
        let (r, g, b) = if borrowing { (1.0, 0.55, 0.15) } else { (0.36, 0.55, 1.0) };
        self.ring.setBorderColor(&color(r, g, b, 0.95));
        self.ring.setFillColor(&color(r, g, b, 0.18));
        self.label.setStringValue(&NSString::from_str(&format!(" {text} ")));
        self.label.sizeToFit();
        let (fx, fy) = self.pos.unwrap_or((x, y));
        self.win.orderFrontRegardless();
        // Glide and beat come before every borrowed action: ~170 ms in all.
        let frames = if self.pos.is_some() { 8 } else { 1 };
        for i in 1..=frames {
            let t = i as f64 / frames as f64;
            let e = 1.0 - (1.0 - t).powi(3); // ease out
            self.place(fx + (x - fx) * e, fy + (y - fy) * e);
            self.win.display();
            pump(0.014);
        }
        self.pos = Some((x, y));
        pump(0.06); // a beat so the user can see where it is going
    }

    /// Ripple at the current spot after an action.
    pub fn pulse(&self) {
        for w in [6.0, 9.0, 3.0] {
            self.ring.setBorderWidth(w);
            self.win.display();
            pump(0.05);
        }
    }

    pub fn hide(&mut self) {
        self.win.orderOut(None);
        pump(0.01);
    }
}
