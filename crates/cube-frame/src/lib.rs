//! What the platform layers (cube-mac, cube-linux, cube-windows) share: the
//! types of the platform contract (see cube-platform's `contract.rs`), window and
//! display geometry, RGBA scaling and change detection.

use std::sync::Arc;
use std::time::{Duration, Instant};

pub mod ax;
pub mod files;
pub mod glide;
pub mod input;
pub mod ocr;
pub mod output;
pub mod picture;
pub mod sandbox;
pub mod watch;

use serde::Serialize;

/// Poll `done` every `step` until it holds (true) or `timeout` passes (false).
pub fn wait_until(timeout: Duration, step: Duration, mut done: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    loop {
        if done() {
            return true;
        }
        if start.elapsed() > timeout {
            return false;
        }
        std::thread::sleep(step);
    }
}

/// Pick one of an app's windows (`mine`, front to back): by id or title
/// substring when given, else the one with the accessibility main window's
/// frame, else the front-most.
pub fn pick_window(mine: Vec<WindowInfo>, want: Option<&str>, main_frame: Option<Rect>) -> Option<WindowInfo> {
    if let Some(want) = want {
        if let Ok(id) = want.parse::<u32>() {
            return mine.into_iter().find(|w| w.id == id);
        }
        let want = want.to_lowercase();
        return mine.into_iter().find(|w| w.title.as_deref().is_some_and(|t| t.to_lowercase().contains(&want)));
    }
    let main = main_frame.and_then(|f| mine.iter().position(|w| w.bounds.approx_eq(&f, 2.0)));
    mine.into_iter().nth(main.unwrap_or(0))
}

/// A small capture of `bounds` (`side`), then the full one when `look` wants
/// it. A small window is already at model resolution: it isn't grabbed twice.
pub fn capture_watch(
    bounds: Rect,
    grab: impl Fn(usize) -> Result<Frame, String>,
    side: usize,
    full: usize,
    look: impl FnOnce(&Frame) -> bool,
) -> Result<(Frame, Option<Frame>), String> {
    let thumb = grab(side)?;
    let frame = if !look(&thumb) {
        None
    } else if target_size(bounds, full) == (thumb.width, thumb.height) {
        Some(thumb.clone())
    } else {
        Some(grab(full)?)
    };
    Ok((thumb, frame))
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    /// The box around all of `rects`.
    pub fn around(rects: impl IntoIterator<Item = Rect>) -> Option<Rect> {
        rects.into_iter().reduce(|a, b| {
            let (x, y) = (a.x.min(b.x), a.y.min(b.y));
            Rect { x, y, w: (a.x + a.w).max(b.x + b.w) - x, h: (a.y + a.h).max(b.y + b.h) - y }
        })
    }

    /// Same position and size, each within `tol`.
    pub fn approx_eq(&self, o: &Rect, tol: f64) -> bool {
        (self.x - o.x).abs() < tol && (self.y - o.y).abs() < tol && (self.w - o.w).abs() < tol && (self.h - o.h).abs() < tol
    }

    /// The point is inside (right and bottom edges excluded).
    pub fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }

    /// Area shared with `o`.
    pub fn overlap(&self, o: &Rect) -> f64 {
        let w = (self.x + self.w).min(o.x + o.w) - self.x.max(o.x);
        let h = (self.y + self.h).min(o.y + o.h) - self.y.max(o.y);
        w.max(0.0) * h.max(0.0)
    }
}

/// One top-level window, front to back in `screen::windows()`.
#[derive(Debug, Clone)]
pub struct WindowInfo {
    /// The platform's window number (CGWindowID, HWND, or a route's own).
    pub id: u32,
    pub pid: i32,
    /// Global points, top-left origin (the space input events use).
    pub bounds: Rect,
    pub title: Option<String>,
}

/// One display (monitor) for screen mode, in the same global space as windows.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Display {
    /// The platform's id (CGDirectDisplayID on macOS, the DISPLAYn number on Windows).
    pub id: u32,
    pub bounds: Rect,
    /// Holds the menu bar (macOS) or is the primary output.
    pub main: bool,
    /// Short description for the model and the log, e.g. "built-in".
    pub label: String,
}

impl Display {
    /// "external, main, 1920x1080".
    pub fn describe(&self) -> String {
        format!("{}{}, {:.0}x{:.0}", self.label, if self.main { ", main" } else { "" }, self.bounds.w, self.bounds.h)
    }
}

/// Number displays as people point at them: left to right, then top to bottom.
pub fn order_displays(ds: &mut [Display]) {
    ds.sort_by(|a, b| a.bounds.x.total_cmp(&b.bounds.x).then(a.bounds.y.total_cmp(&b.bounds.y)));
}

/// The display showing most of `r`; when it is on none (no window, or
/// off screen), the one holding `fallback`, else the main one.
pub fn display_for(ds: &[Display], r: Option<Rect>, fallback: (f64, f64)) -> Option<&Display> {
    let best = r.and_then(|r| ds.iter().map(|d| (d.bounds.overlap(&r), d)).filter(|(a, _)| *a > 0.0).max_by(|a, b| a.0.total_cmp(&b.0)));
    best.map(|(_, d)| d)
        .or_else(|| ds.iter().find(|d| d.bounds.contains(fallback.0, fallback.1)))
        .or_else(|| ds.iter().find(|d| d.main))
        .or(ds.first())
}

/// Map a model coordinate on a 0–1000 grid over the captured window to a global point.
pub fn to_global(bounds: Rect, nx: f64, ny: f64) -> (f64, f64) {
    let x = bounds.x + (nx.clamp(0.0, 1000.0) / 1000.0 * bounds.w).min(bounds.w - 1.0);
    let y = bounds.y + (ny.clamp(0.0, 1000.0) / 1000.0 * bounds.h).min(bounds.h - 1.0);
    (x, y)
}

/// The inverse of `to_global` for a box: a global-points rect as (x, y, w, h)
/// on the 0–1000 grid over the window at `bounds`.
pub fn to_grid(bounds: Rect, r: Rect) -> (f64, f64, f64, f64) {
    let sx = 1000.0 / bounds.w.max(1.0);
    let sy = 1000.0 / bounds.h.max(1.0);
    ((r.x - bounds.x) * sx, (r.y - bounds.y) * sy, r.w * sx, r.h * sy)
}

#[derive(Debug, Clone, Copy)]
pub struct Change {
    /// Fraction of pixels that changed noticeably, whole frame.
    pub global: f64,
    /// Same, inside a box around the point of interest (if given).
    pub near: Option<f64>,
}

/// The part in view, as fractions of the whole window or display.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Zoom(Rect);

impl Zoom {
    /// A region specified before the first capture, as in `cube shot`.
    pub fn from_whole(view: Rect, max_side: usize, corners: [f64; 4]) -> Result<Self, String> {
        Self::new(None, target_size(view, max_side), corners)
    }

    /// Corners in the current picture, including when it is already zoomed.
    pub fn new(current: Option<Self>, size: (usize, usize), [x, y, x2, y2]: [f64; 4]) -> Result<Self, String> {
        let (w, h) = (size.0 as f64, size.1 as f64);
        if !(0.0 <= x && x < x2 && x2 <= w && 0.0 <= y && y < y2 && y2 <= h) {
            return Err("zoom needs top-left and bottom-right corners inside the screenshot".into());
        }
        if x2 - x < 24.0 || y2 - y < 24.0 {
            return Err("zoom region too small, each side must be at least 24 screenshot pixels".into());
        }
        let r = current.map_or(Rect { x: 0.0, y: 0.0, w: 1.0, h: 1.0 }, |z| z.0);
        Ok(Self(Rect { x: r.x + x / w * r.w, y: r.y + y / h * r.h, w: (x2 - x) / w * r.w, h: (y2 - y) / h * r.h }))
    }

    fn within(self, r: Rect) -> Rect {
        let z = self.0;
        Rect { x: r.x + z.x * r.w, y: r.y + z.y * r.h, w: z.w * r.w, h: z.h * r.h }
    }

    /// A resize can leave less than one addressable point in the region.
    pub fn bounds(self, view: Rect) -> Option<Rect> {
        let b = self.within(view);
        (b.w >= 1.0 && b.h >= 1.0 && b.x + b.w <= view.x + view.w + 1e-6 && b.y + b.h <= view.y + view.h + 1e-6).then_some(b)
    }

    /// Crop from the original pixels. Limit the total enlargement relative
    /// to the ordinary screenshot, even after several zooms.
    pub fn crop(self, source: &Frame, max_side: usize) -> Result<Frame, String> {
        let bounds = self.bounds(source.bounds).ok_or("zoom no longer fits the view")?;
        let (w, h) = target_size(source.bounds, max_side);
        let region = self.within(Rect { x: 0.0, y: 0.0, w: w as f64, h: h as f64 });
        let scale = (max_side as f64 / region.w.max(region.h)).min(8.0);
        let width = ((region.w * scale).round() as usize).max(1);
        let height = ((region.h * scale).round() as usize).max(1);
        let span = |start: f64, len: f64, n: usize| {
            let a = ((start * n as f64).round() as usize).min(n - 1);
            let b = (((start + len) * n as f64).round() as usize).clamp(a + 1, n);
            (a, b - a)
        };
        let (x, sw) = span(self.0.x, self.0.w, source.width);
        let (y, sh) = span(self.0.y, self.0.h, source.height);
        let mut pixels = Vec::with_capacity(sw * sh * 4);
        for row in source.rgba().chunks_exact(source.width * 4).skip(y).take(sh) {
            pixels.extend_from_slice(&row[x * 4..(x + sw) * 4]);
        }
        if (sw, sh) != (width, height) {
            pixels = scale_rgba(&pixels, sw, sh, width, height);
        }
        Ok(Frame { zoom: Some(region), maybe_old: source.maybe_old, ..Frame::new(width, height, pixels, bounds) })
    }
}

/// A capture in tightly packed RGBA. Clones (e.g. the last check and last
/// model look) share pixels. JPEG encoding belongs to the consumers.
#[derive(Clone)]
pub struct Frame {
    pub width: usize,
    pub height: usize,
    pub bounds: Rect,
    /// The system gave a picture but can't say it is current: the app may look
    /// different by now (Windows: a full-screen app that bypasses the desktop).
    pub maybe_old: bool,
    /// If enlarged, the region in pixels of the ordinary screenshot.
    pub zoom: Option<Rect>,
    pixels: Arc<Vec<u8>>,
}

pub fn target_size(bounds: Rect, max_side: usize) -> (usize, usize) {
    let scale = (max_side as f64 / bounds.w.max(bounds.h)).min(1.0);
    (((bounds.w * scale).round() as usize).max(1), ((bounds.h * scale).round() as usize).max(1))
}

impl Frame {
    pub fn new(width: usize, height: usize, rgba: Vec<u8>, bounds: Rect) -> Self {
        assert!(width > 0 && height > 0 && width.checked_mul(height).and_then(|n| n.checked_mul(4)) == Some(rgba.len()));
        Self { width, height, bounds, maybe_old: false, zoom: None, pixels: Arc::new(rgba) }
    }

    /// The same for the very same picture, to tell that nothing at all changed.
    pub fn digest(&self) -> u64 {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut h = DefaultHasher::new();
        (self.width, self.height, &self.pixels).hash(&mut h);
        h.finish()
    }

    /// An image that isn't from the screen (straight alpha), over white: JPEG
    /// has no transparency.
    pub fn picture(width: usize, height: usize, mut rgba: Vec<u8>) -> Self {
        for p in rgba.as_chunks_mut::<4>().0.iter_mut().filter(|p| p[3] < 255) {
            let a = u32::from(p[3]);
            for c in &mut p[..3] {
                *c = ((u32::from(*c) * a + 255 * (255 - a)) / 255) as u8;
            }
            p[3] = 255;
        }
        Self::new(width, height, rgba, Rect { x: 0.0, y: 0.0, w: width as f64, h: height as f64 })
    }

    pub fn enlargement(&self) -> f64 {
        self.zoom.map_or(1.0, |r| self.width.max(self.height) as f64 / r.w.max(r.h))
    }

    pub fn maybe_old(self) -> Self {
        Self { maybe_old: true, ..self }
    }

    pub fn rgba(&self) -> &[u8] {
        &self.pixels
    }

    pub fn shares_pixels(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.pixels, &other.pixels)
    }

    /// Both show exactly the same of the same place, and are current.
    pub fn same_picture(&self, other: &Self) -> bool {
        (self.width, self.height, self.bounds, self.zoom) == (other.width, other.height, other.bounds, other.zoom)
            && !self.maybe_old
            && !other.maybe_old
            && (self.shares_pixels(other) || self.pixels == other.pixels)
    }

    /// Resize directly from the source, even when the desktop uses fractional scaling.
    pub fn scaled(&self, max_side: usize) -> Self {
        let (w, h) = target_size(self.bounds, max_side);
        if (w, h) == (self.width, self.height) {
            return self.clone();
        }
        Self { zoom: self.zoom, maybe_old: self.maybe_old, ..Self::new(w, h, scale_rgba(self.rgba(), self.width, self.height, w, h), self.bounds) }
    }
}

/// Area average using the original integer bin boundaries, nearest for upscaling.
fn scale_rgba(src: &[u8], sw: usize, sh: usize, tw: usize, th: usize) -> Vec<u8> {
    let mut out = vec![0; tw * th * 4];
    if sw == tw * 2 && sh == th * 2 {
        // The common 1440 -> 720 case. Sum both rows before rounding.
        for (rows, dest) in src.chunks_exact(sw * 8).zip(out.chunks_exact_mut(tw * 4)) {
            let (a, b) = rows.split_at(sw * 4);
            for ((p, q), d) in a.as_chunks::<8>().0.iter().zip(b.as_chunks::<8>().0).zip(dest.as_chunks_mut::<4>().0) {
                for c in 0..4 {
                    d[c] = ((p[c] as u16 + p[c + 4] as u16 + q[c] as u16 + q[c + 4] as u16) / 4) as u8;
                }
            }
        }
        return out;
    }
    // Each column has the same source range on every row.
    let bins: Vec<_> = (0..tw)
        .map(|x| {
            let left = x * sw / tw;
            (left, ((x + 1) * sw / tw).max(left + 1))
        })
        .collect();
    let pixels = src.as_chunks::<4>().0;
    for (ty, row) in out.chunks_exact_mut(tw * 4).enumerate() {
        let y0 = ty * sh / th;
        let y1 = ((ty + 1) * sh / th).max(y0 + 1);
        for (&(x0, x1), dest) in bins.iter().zip(row.as_chunks_mut::<4>().0) {
            let mut acc = [0u32; 4];
            for y in y0..y1 {
                for px in &pixels[y * sw + x0..y * sw + x1] {
                    for c in 0..4 {
                        acc[c] += px[c] as u32;
                    }
                }
            }
            let n = ((y1 - y0) * (x1 - x0)) as u32;
            for c in 0..4 {
                dest[c] = (acc[c] / n) as u8;
            }
        }
    }
    out
}

/// Identical blocks are common even when e.g. a caret or a dialog changed.
/// Within a dirty block keep the exact RGB Manhattan distance, ignoring alpha.
fn changed(a: &[u8], b: &[u8]) -> usize {
    if a == b {
        return 0;
    }
    a.as_chunks::<4>().0.iter().zip(b.as_chunks::<4>().0).filter(|(p, q)| distance(p, q) > 48).count()
}

fn distance(p: &[u8; 4], q: &[u8; 4]) -> u16 {
    p[0].abs_diff(q[0]) as u16 + p[1].abs_diff(q[1]) as u16 + p[2].abs_diff(q[2]) as u16
}

/// Equivalent to `diff(a, b, None).global > threshold`, but stop as soon as
/// the decision is known. Use the same floating-point division at the boundary.
pub fn changed_more_than(a: &Frame, b: &Frame, threshold: f64) -> bool {
    if a.width != b.width || a.height != b.height {
        return 1.0 > threshold;
    }
    let total = (a.width * a.height) as f64;
    let mut count = 0;
    for (p, q) in a.rgba().chunks(4096).zip(b.rgba().chunks(4096)) {
        count += changed(p, q);
        if count as f64 / total > threshold {
            return true;
        }
    }
    false
}

/// Two pictures of the same place that differ in nothing wider than a text
/// caret. Any difference counts, however faint.
pub fn only_caret_differs(a: &Frame, b: &Frame) -> bool {
    caret_differs(a, b, None)
}

/// `only_caret_differs`, but for what is around grid point `at` (the box of
/// `diff_near`): there a button lights up under the pointer.
pub fn only_caret_differs_beside(a: &Frame, b: &Frame, (nx, ny): (f64, f64)) -> bool {
    let px = |n: f64, size: usize| n / 1000.0 * size as f64;
    caret_differs(a, b, Some((px(nx, a.width), px(ny, a.height), near_reach(a) as f64)))
}

/// `beside`: the middle of a square to leave out, and half its side.
fn caret_differs(a: &Frame, b: &Frame, beside: Option<(f64, f64, f64)>) -> bool {
    let left_out = |x: usize, y: usize| beside.is_some_and(|(cx, cy, r)| (x as f64 - cx).abs() <= r && (y as f64 - cy).abs() <= r);
    const WIDE: usize = 3;
    const HIGH: usize = 64;
    if (a.width, a.height, a.bounds, a.zoom) != (b.width, b.height, b.bounds, b.zoom) || a.maybe_old || b.maybe_old {
        return false;
    }
    let (mut left, mut right, mut top) = (usize::MAX, 0, None);
    let row = a.width * 4;
    for (y, (p, q)) in a.rgba().chunks_exact(row).zip(b.rgba().chunks_exact(row)).enumerate() {
        if p == q {
            continue;
        }
        for (x, (p, q)) in p.as_chunks::<4>().0.iter().zip(q.as_chunks::<4>().0).enumerate() {
            if p != q && !left_out(x, y) {
                (left, right) = (left.min(x), right.max(x));
                if right - left >= WIDE || y - *top.get_or_insert(y) >= HIGH {
                    return false;
                }
            }
        }
    }
    true
}

/// Whether all that differs between two pictures is a text caret that blinked
/// in the field at grid point `at`: no line (a field's border, the edge of a
/// panel) runs between the caret and the point.
pub fn caret_blinked_at(a: &Frame, b: &Frame, (nx, ny): (f64, f64)) -> bool {
    /// How far a line must run to be a border, not part of a letter.
    const LINE: usize = 40;
    if !only_caret_differs(a, b) {
        return false;
    }
    let Some((n, [left, top, w, h])) = differing(a, b) else { return false };
    // Upright and filled: not the colon of a clock.
    if n == 0 || h < 8 || h < 3 * w || n * 5 < w * h * 4 {
        return false;
    }
    let pixel = |f: &Frame, x: usize, y: usize| f.rgba().as_chunks::<4>().0[y * f.width + x];
    let px = |x, y| pixel(b, x, y);
    // One picture shows the caret there, the other the field behind it: the
    // field's colour is the one there is more of around it.
    let around = |colour: &[u8; 4]| {
        let near = (left.saturating_sub(8)..(left + w + 8).min(b.width)).filter(|x| !(left..left + w).contains(x));
        near.flat_map(|x| (top..top + h).map(move |y| (x, y))).filter(|&(x, y)| distance(&px(x, y), colour) <= 24).count()
    };
    let [p, q] = [a, b].map(|f| pixel(f, left + w / 2, top + h / 2));
    let field = if around(&p) > around(&q) { p } else { q };
    // Letters leave more of a row in the field's colour than a tenth.
    let line = |along: &mut dyn Iterator<Item = [u8; 4]>| {
        let (n, other) = along.fold((0, 0), |(n, other), p| (n + 1, other + usize::from(distance(&p, &field) > 12)));
        other * 10 >= n * 9
    };
    let at = |n: f64, size: usize| ((n / 1000.0 * size as f64) as usize).min(size - 1);
    let (x, y) = (at(nx, b.width), at(ny, b.height));
    let (lo, hi) = (left.min(x), left.max(x));
    // Next to a field's side, 40 px one way cross it and 40 the other don't.
    let (right, back) = ((lo + LINE).max(hi).min(b.width - 1), hi.saturating_sub(LINE).min(lo));
    let mut rows = if y < top { y..top } else { (top + h).min(y + 1)..y + 1 };
    if rows.any(|y| line(&mut (lo..=right).map(|x| px(x, y))) || line(&mut (back..=hi).map(|x| px(x, y)))) {
        return false;
    }
    let mut columns = if x < left { x..left } else { (left + w).min(x + 1)..x + 1 };
    !columns.any(|x| line(&mut (top..top + h).map(|y| px(x, y))))
}

/// How two pictures of the same place differ: pixels that are not the same,
/// however faintly, and the box around them (x, y, w, h). None: another place or size.
pub fn differing(a: &Frame, b: &Frame) -> Option<(usize, [usize; 4])> {
    if (a.width, a.height, a.bounds, a.zoom) != (b.width, b.height, b.bounds, b.zoom) {
        return None;
    }
    let (mut n, mut x0, mut y0, mut x1, mut y1) = (0, usize::MAX, usize::MAX, 0, 0);
    for (i, (p, q)) in a.rgba().as_chunks::<4>().0.iter().zip(b.rgba().as_chunks::<4>().0).enumerate() {
        if p != q {
            let (x, y) = (i % a.width, i / a.width);
            n += 1;
            (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x + 1), y1.max(y + 1));
        }
    }
    Some((n, if n == 0 { [0; 4] } else { [x0, y0, x1 - x0, y1 - y0] }))
}

/// Change inside the box around a 0–1000 grid point, without a full-frame scan.
pub fn diff_near(a: &Frame, b: &Frame, at: (f64, f64)) -> f64 {
    diff_near_except(a, b, at, None)
}

/// `diff_near`, with what moves by itself left out (counted as unchanged).
pub fn diff_near_except(a: &Frame, b: &Frame, at: (f64, f64), moving: Option<&Moving>) -> f64 {
    changed_around(a, b, at, near_reach(a), moving).0
}

/// How far from a point still counts as near it.
fn near_reach(a: &Frame) -> i64 {
    (a.width.max(a.height) as i64 / 12).max(24)
}

/// How much of the square of half-side `r` pixels around grid point (nx, ny)
/// changed between two frames of one size: (share of the part inside the
/// frame, share of the whole square, off-frame counting as unchanged). With
/// `moving`, its blocks count as unchanged too.
pub fn changed_around(a: &Frame, b: &Frame, (nx, ny): (f64, f64), r: i64, moving: Option<&Moving>) -> (f64, f64) {
    if a.width != b.width || a.height != b.height {
        return (1.0, 1.0);
    }
    let cx = (nx / 1000.0 * a.width as f64) as i64;
    let cy = (ny / 1000.0 * a.height as f64) as i64;
    let x0 = cx.saturating_sub(r).max(0);
    let x1 = cx.saturating_add(r).min(a.width as i64);
    let y0 = cy.saturating_sub(r).max(0);
    let y1 = cy.saturating_add(r).min(a.height as i64);
    if x1 <= x0 || y1 <= y0 {
        return (0.0, 0.0);
    }
    let count = changed_in(a, b, (x0 as usize, x1 as usize), (y0 as usize, y1 as usize), moving);
    (count as f64 / ((x1 - x0) * (y1 - y0)) as f64, count as f64 / (4 * r * r) as f64)
}

/// Share of the frame that changed, `moving`'s blocks counting as unchanged.
/// Without them, `diff(a, b, None).global`.
pub fn changed_share(a: &Frame, b: &Frame, moving: Option<&Moving>) -> f64 {
    if a.width != b.width || a.height != b.height {
        return 1.0;
    }
    changed_in(a, b, (0, a.width), (0, a.height), moving) as f64 / (a.width * a.height) as f64
}

/// Changed pixels in a box of two frames of one size, skipping `moving`'s blocks.
fn changed_in(a: &Frame, b: &Frame, (x0, x1): (usize, usize), (y0, y1): (usize, usize), moving: Option<&Moving>) -> usize {
    let mut count = 0;
    for y in y0..y1 {
        let row = y * a.width;
        let mut x = x0;
        while x < x1 {
            let end = if moving.is_some() { ((x / Moving::BLOCK + 1) * Moving::BLOCK).min(x1) } else { x1 };
            if !moving.is_some_and(|m| m.holds(x, y)) {
                let range = (row + x) * 4..(row + end) * 4;
                count += changed(&a.rgba()[range.clone()], &b.rgba()[range]);
            }
            x = end;
        }
    }
    count
}

/// Where a view moves by itself, such as a game or a video: 16 px blocks
/// that changed in both of two samples taken with no input, each sample's
/// blocks grown by one first (lab 55). A change that happened once, such as
/// a dialog coming up or a page starting to load, is in one sample only.
pub struct Moving {
    cols: usize,
    blocks: Vec<bool>,
}

impl Moving {
    const BLOCK: usize = 16;
    /// Any visible change counts: a slow video gradient stays under
    /// `changed`'s 48 for 100 ms. Static pixels match exactly between captures.
    const DISTANCE: u16 = 8;

    /// From two pairs of captures, each with no input between them. None
    /// when the four aren't of one view (size, place or zoom differ).
    pub fn between(earlier: (&Frame, &Frame), later: (&Frame, &Frame)) -> Option<Self> {
        let first = earlier.0;
        let same = |f: &Frame| (f.width, f.height, f.bounds, f.zoom) == (first.width, first.height, first.bounds, first.zoom);
        if ![earlier.1, later.0, later.1].into_iter().all(same) {
            return None;
        }
        let (a, b) = (Self::sample(earlier.0, earlier.1), Self::sample(later.0, later.1));
        let blocks = a.blocks.iter().zip(&b.blocks).map(|(p, q)| *p && *q).collect();
        Some(Self { cols: a.cols, blocks })
    }

    /// Blocks that changed between two captures, grown by one.
    fn sample(a: &Frame, b: &Frame) -> Self {
        let (cols, rows) = (a.width.div_ceil(Self::BLOCK), a.height.div_ceil(Self::BLOCK));
        let mut hit = vec![false; cols * rows];
        for y in 0..a.height {
            let row = y * a.width;
            for bx in 0..cols {
                let i = y / Self::BLOCK * cols + bx;
                if hit[i] {
                    continue;
                }
                let range = (row + bx * Self::BLOCK) * 4..(row + ((bx + 1) * Self::BLOCK).min(a.width)) * 4;
                let (p, q) = (&a.rgba()[range.clone()], &b.rgba()[range]);
                hit[i] = p != q && p.as_chunks::<4>().0.iter().zip(q.as_chunks::<4>().0).any(|(p, q)| distance(p, q) > Self::DISTANCE);
            }
        }
        let mut blocks = vec![false; cols * rows];
        for (i, _) in hit.iter().enumerate().filter(|(_, h)| **h) {
            let (bx, by) = (i % cols, i / cols);
            for y in by.saturating_sub(1)..(by + 2).min(rows) {
                for x in bx.saturating_sub(1)..(bx + 2).min(cols) {
                    blocks[y * cols + x] = true;
                }
            }
        }
        Self { cols, blocks }
    }

    /// Whether pixel (x, y) is in a moving block.
    fn holds(&self, x: usize, y: usize) -> bool {
        self.blocks[y / Self::BLOCK * self.cols + x / Self::BLOCK]
    }
}

/// Vertical scroll in screenshot pixels around a 0–1000 grid point.
/// Positive shows what was below: row y in the old picture is now at y-dy.
/// Some(0) means stationary detail, None means we couldn't measure it.
pub fn scroll_shift(before: &Frame, after: &Frame, (nx, ny): (f64, f64), asked_dy: i64) -> Option<i32> {
    let (w, h) = (before.width, before.height);
    if (w, h) != (after.width, after.height) || before.bounds != after.bounds || before.maybe_old || after.maybe_old || asked_dy == 0 {
        return None;
    }
    let cx = (nx.clamp(0., 1000.) * (w - 1) as f64 / 1000.) as usize;
    let cy = (ny.clamp(0., 1000.) * (h - 1) as f64 / 1000.) as usize;
    let radius = (w / 10).clamp(12, 144);
    let (left, right) = (cx.saturating_sub(radius), (cx + radius).min(w - 1));
    let len = h.min(1024);
    let top = cy.saturating_sub(len / 2).min(h - len);
    if len < 24 || right - left < 8 {
        return None;
    }

    // Sample edges, so a page of text doesn't match every shift on the
    // strength of its white background. Compare both sides of each edge.
    let column = |f: &Frame, x| -> Vec<i32> {
        (top..top + len).map(|y| {
            let i = (y * w + x) * 4;
            let p = &f.rgba()[i..];
            (p[0] as i32 + 2 * p[1] as i32 + p[2] as i32) / 4
        }).collect()
    };
    let mut columns = vec![];
    for i in 0..9 {
        let x = left + (right - left) * i / 8;
        let a = column(before, x);
        let b = column(after, x);
        let edges: Vec<_> = (1..len).filter(|&y| a[y].abs_diff(a[y - 1]) >= 12).collect();
        if edges.len() >= 4 {
            let step = edges.len().div_ceil(96);
            let samples: Vec<_> = edges.into_iter().step_by(step).collect();
            columns.push((a, b, samples));
        }
    }
    if columns.len() < 3 {
        return None;
    }

    // Score the overlap only. Cap each error so a few animated pixels
    // can't outweigh many good matches. Search the reverse direction too
    // as a veto: a stronger reverse match cannot confirm this scroll.
    let limit = (len * 4 / 5) as i32;
    let (mut best, mut second, mut shift) = (f64::INFINITY, f64::INFINITY, 0);
    let mut supported = false;
    for dy in -limit..=limit {
        let (mut error, mut count, mut matches, mut matching_columns) = (0, 0, 0, 0);
        let mut near_columns = 0;
        for (a, b, edges) in &columns {
            let (mut hits, mut near) = (0, 0);
            for &y in edges {
                let z = (y as i32 - dy) as usize;
                if z == 0 || z >= len {
                    continue;
                }
                let d = a[y].abs_diff(b[z]) + a[y - 1].abs_diff(b[z - 1]);
                error += d.min(96);
                count += 1;
                if d <= 36 && b[z].abs_diff(b[z - 1]) >= 8 {
                    hits += 1;
                    near += usize::from((top + y).abs_diff(cy) <= len / 4);
                }
            }
            matches += hits;
            matching_columns += usize::from(hits >= 4);
            near_columns += usize::from(near >= 2);
        }
        if matching_columns < 3 || matches < 20 {
            continue;
        }
        let score = error as f64 / count as f64;
        if score < best {
            (second, best, shift) = (best, score, dy);
            // A repeated header and footer can agree perfectly far from the point.
            supported = dy == 0 || near_columns >= 3 && len - dy.unsigned_abs() as usize >= len.div_ceil(3);
        } else {
            second = second.min(score);
        }
    }
    // Repeating rows give several equally good offsets.
    if !supported || best > 36.0 || second <= best * 1.25 + 2.0 || shift != 0 && i64::from(shift.signum()) != asked_dy.signum() {
        return None;
    }
    Some(shift)
}

/// Change in a band along the segment between two 0–1000 grid points: what
/// a drag drew. A stroke a few pixels wide is under 2% of the box around
/// either end and a fraction of a percent of the frame (lab 50), but a large
/// share of a narrow band that follows it. Boxes stepped along the segment;
/// where they overlap, pixels count once per box, on both sides of the ratio.
pub fn diff_along(a: &Frame, b: &Frame, from: (f64, f64), to: (f64, f64)) -> f64 {
    if a.width != b.width || a.height != b.height {
        return 1.0;
    }
    let px = |(nx, ny): (f64, f64)| (nx / 1000.0 * a.width as f64, ny / 1000.0 * a.height as f64);
    let ((x0, y0), (x1, y1)) = (px(from), px(to));
    let half = (a.width.max(a.height) / 150).max(4) as f64;
    let n = ((x1 - x0).hypot(y1 - y0) / half).ceil().max(1.0) as usize;
    let (mut count, mut total) = (0, 0);
    for i in 0..=n {
        let t = i as f64 / n as f64;
        let (cx, cy) = (x0 + (x1 - x0) * t, y0 + (y1 - y0) * t);
        let xs = ((cx - half).max(0.0) as usize, ((cx + half) as usize).min(a.width));
        let ys = ((cy - half).max(0.0) as usize, ((cy + half) as usize).min(a.height));
        count += changed_in(a, b, xs, ys, None);
        total += xs.1.saturating_sub(xs.0) * ys.1.saturating_sub(ys.0);
    }
    if total == 0 { 0.0 } else { count as f64 / total as f64 }
}

pub fn diff(a: &Frame, b: &Frame, at: Option<(f64, f64)>) -> Change {
    let global = changed_share(a, b, None);
    Change { global, near: at.map(|point| if global == 0.0 { 0.0 } else { diff_near(a, b, point) }) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(w: usize, h: usize, px: impl Fn(usize, usize) -> u8) -> Frame {
        let mut rgba = vec![0u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let v = px(x, y);
                rgba[(y * w + x) * 4..][..3].copy_from_slice(&[v, v, v]);
            }
        }
        Frame::new(w, h, rgba, Rect { x: 0.0, y: 0.0, w: w as f64, h: h as f64 })
    }

    #[test]
    fn a_caret_blinks_in_the_field_that_was_clicked() {
        // Two bordered fields with letters in the first, and a caret in it.
        let shot = |caret: bool, inked: fn(usize, usize) -> bool| {
            frame(400, 300, move |x, y| {
                let edge = |t: usize, b: usize| {
                    (20..=300).contains(&x) && (y == t || y == b) || (t..=b).contains(&y) && (x == 20 || x == 300)
                };
                match () {
                    _ if caret && x == 23 && (45..60).contains(&y) => 230,
                    _ if edge(40, 120) || edge(140, 180) => 110,
                    _ if inked(x, y) => 180,
                    _ if (20..=300).contains(&x) => 40,
                    _ => 20,
                }
            })
        };
        let grid = |x: f64, y: f64| (x / 0.4, y / 0.3);
        let letters = |x: usize, y: usize| (26..90).contains(&x) && (48..58).contains(&y) && x % 7 < 2;
        for inked in [(|_, _| false) as fn(usize, usize) -> bool, letters] {
            let (on, off) = (shot(true, inked), shot(false, inked));
            for (p, q) in [(&on, &off), (&off, &on)] {
                for (x, y) in [(23., 50.), (22., 42.), (150., 52.), (150., 100.), (290., 118.), (24., 110.)] {
                    assert!(caret_blinked_at(p, q, grid(x, y)), "in the field, at {x},{y}");
                }
                for (x, y) in [(150., 160.), (24., 160.), (150., 20.), (24., 20.), (350., 52.), (5., 52.), (350., 280.)] {
                    assert!(!caret_blinked_at(p, q, grid(x, y)), "outside it, at {x},{y}");
                }
            }
            assert!(!caret_blinked_at(&on, &on.clone(), grid(150., 52.)), "no blink");
        }
        let colon = frame(400, 300, |x, y| if x == 100 && [50, 51, 58, 59].contains(&y) { 230 } else { 40 });
        assert!(!caret_blinked_at(&colon, &frame(400, 300, |_, _| 40), grid(100., 55.)), "a clock's colon");
    }

    #[test]
    fn zoom_crops_backing_pixels_before_scaling() {
        let mut source = frame(200, 120, |x, y| (x + y) as u8).maybe_old();
        source.bounds = Rect { x: -100.0, y: 10.0, w: 100.0, h: 60.0 };
        let zoom = Zoom::new(None, (100, 60), [25.0, 12.0, 75.0, 42.0]).unwrap();
        let f = zoom.crop(&source, 200).unwrap();
        assert_eq!((f.width, f.height), (200, 120));
        assert_eq!(f.bounds, Rect { x: -75.0, y: 22.0, w: 50.0, h: 30.0 });
        assert_eq!(&f.rgba()[..12], &[74, 74, 74, 0, 74, 74, 74, 0, 75, 75, 75, 0]);
        assert_eq!(&f.rgba()[f.rgba().len() - 4..], &[232, 232, 232, 0]);
        assert!(f.maybe_old);
        assert_eq!(f.enlargement(), 4.0);
    }

    #[test]
    fn zoom_limits_apply_across_nested_crops() {
        let source = frame(400, 300, |_, _| 0);
        let zoom = |corners| Zoom::new(None, (400, 300), corners);
        assert!(zoom([0., 0., 23., 24.]).unwrap_err().contains("24"));
        assert!(zoom([0., 0., 24., 23.]).is_err());
        assert!(zoom([380., 0., 404., 24.]).is_err());
        let z = zoom([376., 276., 400., 300.]).unwrap();
        let f = z.crop(&source, 1440).unwrap();
        assert_eq!((f.width, f.height), (192, 192));
        let nested = Zoom::new(Some(z), (192, 192), [0., 0., 24., 48.]).unwrap().crop(&source, 1440).unwrap();
        assert_eq!((nested.width, nested.height), (24, 48));
        assert_eq!(nested.enlargement(), 8.0);
    }

    #[test]
    fn grid_round_trip() {
        let b = Rect { x: 100.0, y: 1080.0, w: 1512.0, h: 945.0 };
        let (gx, gy) = to_global(b, 250.0, 500.0);
        assert_eq!((gx, gy), (100.0 + 378.0, 1080.0 + 472.5));
        let (x, y, w, h) = to_grid(b, Rect { x: gx, y: gy, w: 151.2, h: 94.5 });
        assert!((x - 250.0).abs() < 1e-9 && (y - 500.0).abs() < 1e-9 && (w - 100.0).abs() < 1e-9 && (h - 100.0).abs() < 1e-9);
        // Clamped to the window.
        assert_eq!(to_global(b, 2000.0, -5.0), (100.0 + 1511.0, 1080.0));
    }

    #[test]
    fn displays_by_position_and_overlap() {
        let d = |id, x, y, w, h, main| Display { id, bounds: Rect { x, y, w, h }, main, label: String::new() };
        // Main external display, the laptop to its left and a bit lower.
        let mut ds = vec![d(1, 0.0, 0.0, 1920.0, 1080.0, true), d(2, -1512.0, 300.0, 1512.0, 982.0, false)];
        order_displays(&mut ds);
        assert_eq!(ds.iter().map(|d| d.id).collect::<Vec<_>>(), [2, 1]);
        // A window straddling both counts for the one showing more of it.
        let straddle = Rect { x: -400.0, y: 400.0, w: 1000.0, h: 500.0 };
        assert_eq!(display_for(&ds, Some(straddle), (0.0, 0.0)).unwrap().id, 1);
        let left = Rect { x: -900.0, y: 400.0, w: 1000.0, h: 500.0 };
        assert_eq!(display_for(&ds, Some(left), (0.0, 0.0)).unwrap().id, 2);
        // No window: where the pointer is, else the main display.
        assert_eq!(display_for(&ds, None, (-10.0, 500.0)).unwrap().id, 2);
        assert_eq!(display_for(&ds, None, (99999.0, 0.0)).unwrap().id, 1);
        assert_eq!(display_for(&ds, Some(Rect { x: 5000.0, y: 0.0, w: 10.0, h: 10.0 }), (99999.0, 0.0)).unwrap().id, 1);
        assert_eq!(straddle.overlap(&Rect { x: 0.0, y: 0.0, w: 10.0, h: 10.0 }), 0.0);
        assert_eq!(ds[1].describe(), ", main, 1920x1080");
    }

    #[test]
    fn scroll_measures_detail_in_both_directions() {
        let page = |offset| frame(160, 240, |x, y| {
            let y = y + offset;
            if x < 45 || y % 17 > 9 { 255 } else { (y * y + x * y * 13) as u8 }
        });
        let (a, b) = (page(0usize), page(83));
        let at = (500., 500.);
        assert_eq!(scroll_shift(&a, &b, at, 200), Some(83));
        assert_eq!(scroll_shift(&b, &a, at, -20), Some(-83));
        assert_eq!(scroll_shift(&a, &b, at, -83), None);
        assert_eq!(scroll_shift(&a, &a, at, 83), Some(0));
        let hover = frame(160, 240, |x, y| if (115..125).contains(&y) { 40 } else { a.rgba()[(y * 160 + x) * 4] });
        assert!(diff_near(&a, &hover, at) > 0.02);
        assert_eq!(scroll_shift(&a, &hover, at, 83), Some(0));
    }

    #[test]
    fn scroll_rejects_matching_header_and_footer() {
        let band = |start: usize| frame(160, 240, |x, y| {
            if (start..start + 10).contains(&y) { ((y - start) * 71 + x * 13) as u8 } else { 255 }
        });
        let header = band(40);
        // Enough overlap, but the matching rows are far from the point.
        assert_eq!(scroll_shift(&band(184), &header, (500., 500.), 144), None);
        // Even near the footer, a quarter of the frame is too little overlap.
        assert_eq!(scroll_shift(&band(220), &header, (500., 950.), 180), None);
    }

    #[test]
    fn scroll_needs_distinctive_content() {
        let at = (1000., 0.);
        let flat = frame(80, 100, |_, _| 80);
        assert_eq!(scroll_shift(&flat, &flat, at, 30), None);
        let stripes = |offset: usize| frame(80, 100, |_, y| if (y + offset) % 10 < 5 { 0 } else { 255 });
        assert_eq!(scroll_shift(&stripes(0), &stripes(3), at, 30), None);
        assert_eq!(scroll_shift(&stripes(0), &stripes(0), at, 30), None);
        assert_eq!(scroll_shift(&stripes(0), &flat, at, 30), None);
    }

    #[test]
    fn diff_near_and_global() {
        let a = frame(200, 100, |_, _| 0);
        let b = frame(200, 100, |x, y| if x < 20 && y < 20 { 255 } else { 0 });
        let c = diff(&a, &b, Some((50.0, 100.0)));
        assert!((c.global - 0.02).abs() < 1e-9);
        assert!(c.near.unwrap() > 0.2, "the change is around grid (50,100)");
        let far = diff(&a, &b, Some((900.0, 900.0)));
        assert_eq!(far.near, Some(0.0));
        assert_eq!(diff(&a, &a, None).global, 0.0);
    }

    /// Lab 55: blocks that changed in both no-input samples are left out; a
    /// change in one sample only (a dialog, a page starting to load) is not.
    #[test]
    fn moving_blocks_are_left_out_one_off_changes_are_not() {
        let (w, h) = (320, 160);
        // A "video" in x 0..96 whose shade steps by 4 per capture: under
        // `changed`'s 48, over Moving's 8 (two steps).
        let shot = |t: usize, panel: bool| frame(w, h, move |x, y| match (x, y) {
            (0..96, _) => (t * 8 % 200) as u8 + 20,
            (200..280, 40..120) if panel => 255,
            _ => 0,
        });
        let (l0, s, p, p2) = (shot(0, false), shot(1, false), shot(7, false), shot(8, false));
        let m = Moving::between((&l0, &s), (&p, &p2)).unwrap();
        assert!(m.holds(10, 10) && m.holds(95 + 16, 10), "grown by one block");
        assert!(!m.holds(140, 10) && !m.holds(240, 80));
        let at = (150.0, 500.0); // x 48: the square reaches into the video
        assert!(changed_around(&s, &p2, at, 80, None).1 > 0.3);
        assert_eq!(changed_around(&s, &p2, at, 80, Some(&m)).1, 0.0);
        assert!(changed_share(&s, &p2, None) > 0.25 && changed_share(&s, &p2, Some(&m)) == 0.0);
        assert!(diff_near_except(&s, &p2, at, Some(&m)) < diff_near(&s, &p2, at));
        // A panel that came up after the samples' first pair still counts.
        let n2 = shot(9, true);
        let m = Moving::between((&l0, &s), (&p2, &n2)).unwrap();
        assert!(!m.holds(240, 80), "changed in the later sample only");
        assert!(changed_around(&s, &n2, (750.0, 500.0), 80, Some(&m)).1 > 0.2);
        // A still screen has nothing moving; a different view gives no answer.
        assert!(!Moving::between((&s, &s), (&p, &p)).unwrap().blocks.contains(&true));
        assert!(Moving::between((&s, &frame(w, h + 1, |_, _| 0)), (&p, &p2)).is_none());
        let mut moved = p2.clone();
        moved.bounds.x += 10.0;
        assert!(Moving::between((&l0, &s), (&p, &moved)).is_none());
    }

    /// Lab 50: a 3 px brush stroke in JS Paint was 1% of the box around
    /// either end and 0.06% of the window, so the drag read as no change.
    #[test]
    fn a_thin_stroke_shows_along_the_drag() {
        let (w, h) = (1440, 804);
        let blank = frame(w, h, |_, _| 255);
        // A 3 px line from (500,220) to (320,360) in pixels.
        let line = |x: usize, y: usize| {
            let (x, y) = (x as f64, y as f64);
            let d = ((360.0 - 220.0) * x - (320.0 - 500.0) * y + 320.0 * 220.0 - 360.0 * 500.0).abs() / 140f64.hypot(180.0);
            if d <= 1.5 && (320.0..=500.0).contains(&x) { 0 } else { 255 }
        };
        let drawn = frame(w, h, line);
        let grid = |x: f64, y: f64| (x / w as f64 * 1000.0, y / h as f64 * 1000.0);
        let (from, to) = (grid(500.0, 220.0), grid(320.0, 360.0));
        let c = diff(&blank, &drawn, Some(to));
        assert!(c.near.unwrap() < 0.02 && c.global < 0.003, "{c:?}: too small for the point checks");
        assert!(diff_along(&blank, &drawn, from, to) > 0.1);
        assert_eq!(diff_along(&blank, &blank, from, to), 0.0);
        assert!(diff_along(&blank, &drawn, grid(700.0, 500.0), grid(900.0, 600.0)) < 0.001, "elsewhere");
        assert_eq!(diff_along(&blank, &drawn, (1000.0, 1000.0), (1000.0, 1000.0)), 0.0, "a corner, clipped");
    }

    #[test]
    fn threshold_and_diff_match_scalar_rgb() {
        // Non-multiple of a block, alpha-only changes, exact boundary,
        // large channel deltas and clipped corners.
        let (w, h) = (109, 73);
        let a = frame(w, h, |_, _| 0);
        let pixels = [[0, 0, 0, 255], [15, 16, 17, 27], [17, 16, 16, 0], [255, 255, 255, 0]];
        let rgba: Vec<u8> = pixels.into_iter().cycle().take(w * h).flatten().collect();
        let b = Frame::new(w, h, rgba, a.bounds);
        let reference = |xs: std::ops::Range<usize>, ys: std::ops::Range<usize>| {
            let total = xs.len() * ys.len();
            let mut count = 0;
            for y in ys {
                for x in xs.clone() {
                    let i = (y * w + x) * 4;
                    let delta: i32 = (0..3).map(|c| (a.rgba()[i + c] as i32 - b.rgba()[i + c] as i32).abs()).sum();
                    count += usize::from(delta > 48);
                }
            }
            count as f64 / total as f64
        };
        let expected = reference(0..w, 0..h);
        let result = diff(&a, &b, Some((0.0, 1000.0)));
        assert_eq!(result.global, expected);
        assert_eq!(result.near, Some(reference(0..24, h - 24..h)));
        assert_eq!(diff_near(&a, &b, (1000.0, 0.0)), reference(w - 24..w, 0..24));
        for limit in [0.0, 0.002, 0.25, expected.next_down(), expected, 1.0] {
            assert_eq!(changed_more_than(&a, &b, limit), expected > limit);
        }
        let resized = a.scaled(50);
        assert_eq!(diff(&a, &resized, Some((0.0, 0.0))).near, Some(1.0));
        assert!(changed_more_than(&a, &resized, 0.25));
    }

    #[test]
    fn watch_boundary_and_shared_pixels() {
        let a = frame(100, 50, |_, _| 0);
        let exact = frame(100, 50, |x, y| if y == 49 && x >= 90 { 255 } else { 0 });
        let over = frame(100, 50, |x, y| if y == 49 && x >= 89 { 255 } else { 0 });
        assert!(a.shares_pixels(&a.clone()));
        assert!(a.shares_pixels(&a.scaled(1440)));
        assert!(!a.shares_pixels(&exact));
        assert!(!changed_more_than(&a, &exact, 0.002));
        assert!(changed_more_than(&a, &over, 0.002));
        assert!(!changed_more_than(&exact, &over, 0.002));
    }

    #[test]
    fn a_caret_is_thin_and_a_check_mark_is_not() {
        let blank = frame(200, 100, |_, _| 0);
        let caret = frame(200, 100, |x, y| if (50..52).contains(&x) && (20..40).contains(&y) { 255 } else { 0 });
        let check = frame(200, 100, |x, y| if (50..60).contains(&x) && (20..30).contains(&y) { 255 } else { 0 });
        assert!(only_caret_differs(&blank, &caret) && only_caret_differs(&blank, &blank.clone()));
        assert_eq!(differing(&blank, &caret), Some((40, [50, 20, 2, 20])));
        assert_eq!(differing(&blank, &blank.clone()), Some((0, [0; 4])));
        assert!(!only_caret_differs(&blank, &check) && !only_caret_differs(&caret, &check));
        assert!(!blank.same_picture(&caret) && blank.same_picture(&frame(200, 100, |_, _| 0)));
        let elsewhere = Frame { bounds: Rect { x: 9.0, ..blank.bounds }, ..blank.clone() };
        assert!(!blank.same_picture(&elsewhere) && !only_caret_differs(&blank, &elsewhere));
        assert!(!blank.same_picture(&blank.clone().maybe_old()));
    }

    #[test]
    fn an_old_picture_stays_marked_when_scaled() {
        let a = frame(100, 50, |_, _| 0);
        assert!(!a.maybe_old && !a.scaled(50).maybe_old);
        let old = a.maybe_old();
        assert!(old.scaled(50).maybe_old && old.scaled(1440).maybe_old);
    }

    #[test]
    fn scaling_averages_all_channels_without_intermediate_rounding() {
        let pixels = [[0, 13, 100, 255], [100, 6, 0, 255], [200, 2, 3, 255], [255, 3, 6, 255]];
        let src: Vec<u8> = pixels.into_iter().cycle().take(8).flatten().collect();
        assert_eq!(scale_rgba(&src, 4, 2, 2, 1), [50, 9, 50, 255, 227, 2, 4, 255]);
        let a = frame(7, 5, |x, y| (x + 10 * y) as u8);
        let small = a.scaled(3);
        assert_eq!((small.width, small.height), (3, 2));
        let samples = small.rgba().as_chunks::<4>().0.iter().map(|px| px[0]).collect::<Vec<_>>();
        assert_eq!(samples, [5, 7, 10, 30, 32, 35]);
        assert_eq!(scale_rgba(&src[..4], 1, 1, 2, 2), src[..4].repeat(4));
    }
}
