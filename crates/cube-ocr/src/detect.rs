//! Text lines on a page: Myna's line detector (det.onnx) and its decoding, ported from
//! myna_ocr/detect.py and native/detdec.c (Myna 1.0.0, Apache-2.0). Each line is a centre
//! polyline in page pixels (left to right) with one body height.
//!
//! The net sees the page scaled to 1024 px on the long side as ink (1 − gray/255). When the lines
//! found are tiny (median height under 9 px there) the page is read again larger, up to 2048, so
//! small UI type gets the resolution the net was trained at. Two extra passes catch very large
//! type and light type on dark ground. Lines joined across a column gutter are cut apart.

use super::Gray;
use super::crop::{resize_rows, round_half_even};

const STRIDE: f64 = 2.0;
const MULTIPLE: usize = 32;
const END_SHRINK: f64 = 0.15;
const H_PCT: f32 = 60.0;
const DET_LONG: usize = 1024;
const DET_LONG_MAX: usize = 2048;
const SMALL_H: f32 = 9.0;
const TARGET_H: f32 = 16.0;
const HYST: f32 = 0.3;
const BIG_MAX_LINES: usize = 60;
const BIG_H: f32 = 2.0 * TARGET_H;
const DARK_SHARE: f64 = 0.15;

/// A detected line: centre polyline and body height in page pixels, and its band's box.
#[derive(Debug, Clone)]
pub(crate) struct Line {
    pub centre: Vec<[f32; 2]>,
    pub h: f32,
    pub score: f32,
    pub bx: [f32; 4],
}

/// A decoded line at the detector's scale: (centre, H, score).
type Raw = (Vec<[f32; 2]>, f32, f32);
/// Lines and their scale.
type Pass = (Vec<Raw>, f64);

/// Runs the detector net on a 1×1×H×W ink map; returns the 3×h×w output.
pub(crate) trait Net {
    fn detect(&mut self, ink: Vec<f32>, h: usize, w: usize) -> Result<(Vec<f32>, usize, usize), String>;
}

/// All lines of a page, after the extra passes and the gutter cuts.
pub(crate) fn lines(net: &mut impl Net, gray: &Gray) -> Result<Vec<Line>, String> {
    let (found, s, base) = find(net, gray)?;
    let mut out = to_lines(&found, s, gray);
    let (lb, sb) = base;
    if s > sb * 1.01 {
        // Small type made the page read larger; large type breaks up there, so take it from the page-scale pass.
        let big: Vec<Line> = to_lines(&lb, sb, gray).into_iter().filter(|l| (l.h as f64) * sb >= BIG_H as f64).collect();
        if !big.is_empty() {
            out.retain(|l| !big.iter().any(|b| overlap(&l.bx, &b.bx)));
            out.extend(big);
        }
    }
    let out = extra(net, gray, out, sb)?;
    let ink = Ink::new(gray);
    let out = split_gutters(&ink, out);
    let out = split_aligned(&ink, out);
    Ok(split_channels(&ink, out))
}

/// The page as the net's input: scaled so its long side is `long_side`, padded to a multiple of 32.
fn page_to_input(gray: &Gray, long_side: usize) -> (Vec<f32>, usize, usize, f64) {
    let scale = long_side as f64 / gray.w.max(gray.h) as f64;
    let nh = (round_half_even(gray.h as f64 * scale) as usize).max(1);
    let nw = (round_half_even(gray.w as f64 * scale) as usize).max(1);
    let ph = nh.div_ceil(MULTIPLE) * MULTIPLE;
    let pw = nw.div_ceil(MULTIPLE) * MULTIPLE;
    let mut out = vec![0f32; ph * pw];
    // The resized page is rounded to bytes first, as cv2 gives it.
    let ink = |v: f32| 1.0 - v.round_ties_even().clamp(0.0, 255.0) / 255.0;
    if (nh, nw) != (gray.h, gray.w) {
        resize_rows(&gray.px, gray.w, gray.h, nw, nh, scale < 1.0, |y, row| {
            for (o, v) in out[y * pw..y * pw + nw].iter_mut().zip(row) {
                *o = ink(*v);
            }
        });
    } else {
        for (o, s) in out.chunks_exact_mut(pw).zip(gray.px.chunks_exact(nw)) {
            for (o, v) in o.iter_mut().zip(s) {
                *o = ink(*v as f32);
            }
        }
    }
    (out, ph, pw, scale)
}

fn at(net: &mut impl Net, gray: &Gray, long_side: usize) -> Result<Pass, String> {
    let (x, h, w, s) = page_to_input(gray, long_side);
    let (out, oh, ow) = net.detect(x, h, w)?;
    Ok((decode(&out, oh, ow), s))
}

/// Lines of the page and their scale, read larger when they come out tiny; also the page-scale pass.
fn find(net: &mut impl Net, gray: &Gray) -> Result<(Vec<Raw>, f64, Pass), String> {
    let (lines, s) = at(net, gray, DET_LONG)?;
    if lines.len() >= 8 {
        let med = median_f32(lines.iter().map(|l| l.1).collect());
        if med < SMALL_H {
            let ls = ((DET_LONG_MAX as f32).min(DET_LONG as f32 * TARGET_H / med.max(1.0)) as usize) / MULTIPLE * MULTIPLE;
            if ls > DET_LONG {
                let (l2, s2) = at(net, gray, ls.max(MULTIPLE))?;
                return Ok((l2, s2, (lines, s)));
            }
        }
    }
    Ok((lines.clone(), s, (lines, s)))
}

fn sigmoid(v: f32) -> f32 {
    1.0 / (1.0 + (-v).exp())
}

/// The net's output (3 × h × w: line score, centre offset, log height) → lines at the input's scale.
fn decode(out: &[f32], h: usize, w: usize) -> Vec<Raw> {
    let n = h * w;
    if out.len() < 3 * n || n == 0 {
        return vec![];
    }
    // sigmoid(−1) ≈ 0.27 is below both thresholds: lower scores need no exp.
    let prob: Vec<f32> = out[..n].iter().map(|v| if *v > -1.0 { sigmoid(*v) } else { 0.0 }).collect();
    let mut mask: Vec<bool> = prob.iter().map(|p| *p > 0.5).collect();
    // Hysteresis along each row: a run above 0.3 that holds a seed above 0.5 joins the mask.
    for y in 0..h {
        let row = y * w;
        let mut x = 0;
        while x < w {
            if prob[row + x] > HYST {
                let a = x;
                while x < w && prob[row + x] > HYST {
                    x += 1;
                }
                if mask[row + a..row + x].iter().any(|m| *m) {
                    mask[row + a..row + x].iter_mut().for_each(|m| *m = true);
                }
            } else {
                x += 1;
            }
        }
    }
    // Connected components (4-connected), labelled in raster order of their first pixel.
    let mut label = vec![0u32; n];
    let mut comps: Vec<Vec<usize>> = vec![];
    let mut stack = vec![];
    for i in 0..n {
        if !mask[i] || label[i] != 0 {
            continue;
        }
        let id = comps.len() as u32 + 1;
        label[i] = id;
        stack.push(i);
        let mut pts = vec![];
        while let Some(p) = stack.pop() {
            pts.push(p);
            let (py, px) = (p / w, p % w);
            let mut visit = |q: usize| {
                if mask[q] && label[q] == 0 {
                    label[q] = id;
                    stack.push(q);
                }
            };
            if px > 0 {
                visit(p - 1);
            }
            if px + 1 < w {
                visit(p + 1);
            }
            if py > 0 {
                visit(p - w);
            }
            if py + 1 < h {
                visit(p + w);
            }
        }
        pts.sort_unstable();
        comps.push(pts);
    }
    let mut lines = vec![];
    for pts in comps {
        if pts.len() < 3 {
            continue;
        }
        let m = pts.len();
        let mut hh = Vec::with_capacity(m);
        let mut px = Vec::with_capacity(m);
        let mut cy = Vec::with_capacity(m);
        let mut sc = 0f64;
        for &p in &pts {
            let (yy, xx) = (p / w, p % w);
            let height = out[2 * n + p].exp();
            hh.push(height);
            px.push((xx as f64 + 0.5) * STRIDE);
            cy.push((yy as f64 + 0.5) * STRIDE + (out[n + p] * height) as f64);
            sc += prob[p] as f64;
        }
        let score = (sc / m as f64) as f32;
        // Body height: the 60th percentile of the heights (NumPy's linear method in float32).
        let mut v = hh.clone();
        v.sort_by(f32::total_cmp);
        let q = H_PCT / 100.0;
        let vi = (m - 1) as f32 * q;
        let prev = vi.floor();
        let gamma = vi - prev;
        let pi = prev as usize;
        let ni = (pi + 1).min(m - 1);
        let (a, b) = (v[pi], v[ni]);
        let d = b - a;
        let height = if gamma >= 0.5 { b - d * (1.0 - gamma) } else { a + d * gamma };
        let hf = height as f64;
        let x0 = px.iter().copied().fold(f64::INFINITY, f64::min);
        let x1 = px.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let step = (STRIDE * 2.0).max(0.5 * hf);
        let nb = (round_half_even((x1 - x0) / step) as i64).max(1) as usize;
        let den = (x1 - x0).max(1e-3) as f32 as f64;
        let mut bins: Vec<(Vec<f64>, Vec<f64>)> = vec![(vec![], vec![]); nb];
        for i in 0..m {
            let bi = (((px[i] - x0) / den * nb as f64) as usize).min(nb - 1);
            bins[bi].0.push(px[i]);
            bins[bi].1.push(cy[i]);
        }
        let mut c: Vec<[f32; 2]> = vec![[0.0, 0.0]];
        for (mut bx, mut by) in bins {
            if bx.is_empty() {
                continue;
            }
            bx.sort_by(f64::total_cmp);
            by.sort_by(f64::total_cmp);
            let r = bx.len();
            let (lo, hi) = ((r - 1) / 2, r / 2);
            c.push([(0.5 * (bx[lo] + bx[hi])) as f32, (0.5 * (by[lo] + by[hi])) as f32]);
        }
        let np = c.len() - 1;
        if np >= 3 {
            // Median of three over the interior y, from the unsmoothed values.
            let ys: Vec<f32> = c[1..].iter().map(|p| p[1]).collect();
            for j in 1..np - 1 {
                let (a, b, cc) = (ys[j - 1], ys[j], ys[j + 1]);
                c[j + 1][1] = a.min(b).max(a.max(b).min(cc));
            }
        }
        let ext = END_SHRINK * hf + STRIDE / 2.0;
        c[0] = [(x0 - ext) as f32, c[1][1]];
        let last_y = c[np][1];
        c.push([(x1 + ext) as f32, last_y]);
        lines.push((c, height, score));
    }
    join(lines)
}

/// Joins pieces of one line that the detector split: next to each other, level, the same height.
fn join(mut lines: Vec<Raw>) -> Vec<Raw> {
    const GAP: f64 = 1.0;
    const DY: f64 = 0.3;
    const DH: f64 = 0.35;
    lines.sort_by(|a, b| a.0[0][0].total_cmp(&b.0[0][0]));
    let n = lines.len();
    let sx: Vec<f64> = lines.iter().map(|l| l.0[0][0] as f64).collect();
    let sy: Vec<f64> = lines.iter().map(|l| l.0[0][1] as f64).collect();
    let hl: Vec<f64> = lines.iter().map(|l| l.1 as f64).collect();
    let mut hmax_from = vec![0f64; n + 1];
    for j in (0..n).rev() {
        hmax_from[j] = hmax_from[j + 1].max(hl[j]);
    }
    let mut used = vec![false; n];
    let mut out = vec![];
    for i in 0..n {
        if used[i] {
            continue;
        }
        used[i] = true;
        let (mut c, h0, s0) = lines[i].clone();
        let (mut hcur, mut sc) = (h0 as f64, s0 as f64);
        loop {
            let ex = c[c.len() - 1][0] as f64;
            let ey = c[c.len() - 1][1] as f64;
            let mut best: Option<(f64, usize)> = None;
            for j in i + 1..n {
                if sx[j] - ex > GAP * hcur.max(hmax_from[j]) * (1.0 + 1e-6) + 1e-6 {
                    break;
                }
                if used[j] {
                    continue;
                }
                let h2 = hl[j];
                let g = sx[j] - ex;
                let hm = hcur.max(h2);
                if g > GAP * hm || g < -0.5 * hm || (h2 - hcur).abs() > DH * hm || (sy[j] - ey).abs() > DY * hm {
                    continue;
                }
                if best.is_none_or(|b| g < b.0) {
                    best = Some((g, j));
                }
            }
            let Some((_, j)) = best else { break };
            used[j] = true;
            let (c2, h2, s2) = &lines[j];
            let w1 = (c[c.len() - 1][0] - c[0][0]) as f64;
            let w2 = (c2[c2.len() - 1][0] - c2[0][0]) as f64;
            let ww = (w1 + w2).max(1e-3);
            hcur = (hcur * w1 + *h2 as f64 * w2) / ww;
            sc = (sc * w1 + *s2 as f64 * w2) / ww;
            c.extend_from_slice(c2);
        }
        out.push((c, hcur as f32, sc as f32));
    }
    out
}

/// Detector lines → page lines (clipped to the page; slivers dropped).
fn to_lines(raw: &[Raw], s: f64, gray: &Gray) -> Vec<Line> {
    let (w, h) = (gray.w as f32, gray.h as f32);
    let mut out = vec![];
    for (c, hh, sc) in raw {
        let centre: Vec<[f32; 2]> = c.iter().map(|p| [((p[0] as f64 / s) as f32).clamp(0.0, w), (p[1] as f64 / s) as f32]).collect();
        let lh = (*hh as f64 / s) as f32;
        let b = line_box(&centre, lh);
        let b = [b[0].clamp(0.0, w), b[1].clamp(0.0, h), b[2].clamp(0.0, w), b[3].clamp(0.0, h)];
        if b[2] - b[0] < 2.0 || b[3] - b[1] < 2.0 {
            continue;
        }
        out.push(Line { centre, h: lh, score: *sc, bx: b });
    }
    out
}

fn line_box(c: &[[f32; 2]], h: f32) -> [f32; 4] {
    let mut b = [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY];
    for p in c {
        b[0] = b[0].min(p[0]);
        b[1] = b[1].min(p[1]);
        b[2] = b[2].max(p[0]);
        b[3] = b[3].max(p[1]);
    }
    [b[0], b[1] - h / 2.0, b[2], b[3] + h / 2.0]
}

fn overlap(a: &[f32; 4], e: &[f32; 4]) -> bool {
    let iw = a[2].min(e[2]) - a[0].max(e[0]);
    let ih = a[3].min(e[3]) - a[1].max(e[1]);
    iw > 0.0 && ih > 0.0 && iw * ih >= 0.3 * ((a[2] - a[0]) * (a[3] - a[1])).min((e[2] - e[0]) * (e[3] - e[1])).max(1.0)
}

/// Whether box `b` overlaps none of `boxes` (by 30% of the smaller one).
fn free(b: &[f32; 4], boxes: &[[f32; 4]]) -> bool {
    let ab = ((b[2] - b[0]) * (b[3] - b[1])).max(1.0);
    boxes.iter().all(|e| {
        let iw = b[2].min(e[2]) - b[0].max(e[0]);
        let ih = b[3].min(e[3]) - b[1].max(e[1]);
        !(iw > 0.0 && ih > 0.0 && iw * ih >= 0.3 * ab.min(((e[2] - e[0]) * (e[3] - e[1])).max(1.0)))
    })
}

/// Every 8th pixel of every 8th row.
fn reduced(gray: &Gray) -> (Vec<u8>, usize, usize) {
    let (w8, h8) = (gray.w.div_ceil(8), gray.h.div_ceil(8));
    let mut v = Vec::with_capacity(w8 * h8);
    for y in (0..gray.h).step_by(8) {
        for x in (0..gray.w).step_by(8) {
            v.push(gray.px[y * gray.w + x]);
        }
    }
    (v, w8, h8)
}

/// Dark ink on the page that no line covers (a title too big for the page-scale pass).
fn unexplained_ink(gray: &Gray, lines: &[Line]) -> bool {
    let (sm, w8, h8) = reduced(gray);
    if sm.is_empty() {
        return false;
    }
    let bg = median_u8(&sm) as i64;
    let thr = 160.min(bg - 60);
    if thr <= 0 {
        return false;
    }
    let ink: Vec<bool> = sm.iter().map(|v| (*v as i64) < thr).collect();
    let n_ink = ink.iter().filter(|v| **v).count();
    if n_ink == 0 {
        return false;
    }
    let mut cov = vec![false; sm.len()];
    for ln in lines {
        let b: Vec<i64> = ln.bx.iter().map(|v| (v / 8.0) as i64).collect();
        for y in b[1].max(0)..(b[3] + 1).min(h8 as i64) {
            for x in b[0].max(0)..(b[2] + 1).min(w8 as i64) {
                cov[y as usize * w8 + x as usize] = true;
            }
        }
    }
    let un = ink.iter().zip(&cov).filter(|(i, c)| **i && !**c).count();
    un as f64 >= 0.005 * sm.len() as f64 && un as f64 >= 0.25 * n_ink as f64
}

/// Lines the page pass misses: very large type, and light type on dark ground.
fn extra(net: &mut impl Net, gray: &Gray, mut base: Vec<Line>, s: f64) -> Result<Vec<Line>, String> {
    let mut add: Vec<Line> = vec![];
    if base.len() < BIG_MAX_LINES && unexplained_ink(gray, &base) {
        let (l2, s2) = at(net, gray, MULTIPLE.max(DET_LONG / 2))?;
        for ln in to_lines(&l2, s2, gray) {
            if ln.h as f64 * s >= BIG_H as f64 {
                // Lines under it much shorter than it are its fragments: it replaces them.
                base.retain(|b| !(overlap(&b.bx, &ln.bx) && b.h < 0.6 * ln.h));
                let boxes: Vec<[f32; 4]> = base.iter().chain(&add).map(|l| l.bx).collect();
                if free(&ln.bx, &boxes) {
                    add.push(ln);
                }
            }
        }
    }
    let (small, _, _) = reduced(gray);
    let dark = small.iter().filter(|v| **v < 110).count() as f64 / small.len().max(1) as f64;
    if !small.is_empty() && dark >= DARK_SHARE {
        let ground = |b: &[f32; 4]| -> f64 {
            let b: Vec<i64> = b.iter().map(|v| *v as i64).collect();
            let (y0, y1) = (b[1].max(0), b[3].max(b[1] + 1).min(gray.h as i64));
            let (x0, x1) = (b[0].max(0), b[2].max(b[0] + 1).min(gray.w as i64));
            let mut reg = vec![];
            for y in y0..y1 {
                for x in x0..x1 {
                    reg.push(gray.px[y as usize * gray.w + x as usize]);
                }
            }
            if reg.is_empty() { 255.0 } else { median_u8(&reg) }
        };
        let inv = Gray { w: gray.w, h: gray.h, px: gray.px.iter().map(|v| 255 - v).collect() };
        let (l3, s3, _) = find(net, &inv)?;
        let light: Vec<Line> = to_lines(&l3, s3, gray).into_iter().filter(|l| ground(&l.bx) < 128.0).collect();
        if !light.is_empty() {
            // A page-pass line on dark ground under a light-type line is the ground's texture read as type.
            base.retain(|l| !(ground(&l.bx) < 128.0 && light.iter().any(|m| overlap(&l.bx, &m.bx))));
            let mut boxes: Vec<[f32; 4]> = base.iter().chain(&add).map(|l| l.bx).collect();
            for ln in light {
                if free(&ln.bx, &boxes) {
                    boxes.push(ln.bx);
                    add.push(ln);
                }
            }
        }
    }
    base.extend(add);
    Ok(base)
}

// ---- column gutters -------------------------------------------------------------------------

const GUTTER_GAP: f32 = 0.5;
const GUTTER_SHARE: f64 = 0.8;
const GUTTER_LINES: usize = 6;
const GUTTER_MINLINE: f32 = 12.0;
const GUTTER_MINCOL: f32 = 6.0;
const GUTTER_MAXW: f64 = 0.2;
const ALIGN_EDGES: usize = 3;
const ALIGN_TOL: f32 = 1.0;
const ALIGN_WIN: f32 = 20.0;
const CHAN_WIN: f32 = 3.0;
const CHAN_GAP: f32 = 0.6;
const CHAN_SIDE: f32 = 12.0;
const CHAN_MINLINES: usize = 200;

/// The page's median gray.
fn page_bg(gray: &Gray) -> i64 {
    // Four tables, summed after: a flat page repeats one value, and one table would wait on each count.
    let mut part = [[0u32; 256]; 4];
    let (quads, rest) = gray.px.as_chunks::<4>();
    for q in quads {
        for (t, v) in part.iter_mut().zip(q) {
            t[*v as usize] += 1;
        }
    }
    for v in rest {
        part[0][*v as usize] += 1;
    }
    let hist: [u64; 256] = std::array::from_fn(|k| part.iter().map(|t| t[k] as u64).sum());
    let n = gray.px.len() as u64;
    let search = |target: u64| {
        let mut cum = 0;
        for (k, c) in hist.iter().enumerate() {
            cum += c;
            if cum >= target {
                return k;
            }
        }
        255
    };
    let lo = search((n.saturating_sub(1)) / 2 + 1);
    let hi = search(n / 2 + 1);
    ((lo + hi) as f64 / 2.0) as i64
}

/// Ink: whatever differs from the page background (light type on dark pages too).
struct Ink<'a> {
    g: &'a Gray,
    dark: bool,
    t: i64,
}

impl<'a> Ink<'a> {
    fn new(g: &'a Gray) -> Self {
        let bg = page_bg(g);
        let dark = bg >= 128;
        Ink { g, dark, t: if dark { 160.min(bg - 40) } else { 95.max(bg + 40) } }
    }

    fn at(&self, x: usize, y: usize) -> bool {
        let v = self.g.px[y * self.g.w + x] as i64;
        if self.dark { v < self.t } else { v > self.t }
    }

    /// Per column of [x0, x1): any ink in rows [y0, y1).
    fn columns(&self, x0: usize, x1: usize, y0: usize, y1: usize) -> Vec<bool> {
        (x0..x1).map(|x| (y0..y1).any(|y| self.at(x, y))).collect()
    }
}

/// The blank columns lying in a blank run at least `min_w` wide.
fn blank_runs(inked: &[bool], min_w: usize) -> Vec<bool> {
    let mut out = vec![false; inked.len()];
    let mut i = 0;
    while i < inked.len() {
        if !inked[i] {
            let mut j = i;
            while j < inked.len() && !inked[j] {
                j += 1;
            }
            if j - i >= min_w {
                out[i..j].iter_mut().for_each(|v| *v = true);
            }
            i = j;
        } else {
            i += 1;
        }
    }
    out
}

/// Runs of true values: [start, end).
fn runs(v: &[bool]) -> Vec<(usize, usize)> {
    let mut out = vec![];
    let mut i = 0;
    while i < v.len() {
        if v[i] {
            let mut j = i;
            while j < v.len() && v[j] {
                j += 1;
            }
            out.push((i, j));
            i = j;
        } else {
            i += 1;
        }
    }
    out
}

fn interp(x: f32, c: &[[f32; 2]]) -> f32 {
    if x <= c[0][0] {
        return c[0][1];
    }
    for k in 1..c.len() {
        if x <= c[k][0] {
            let (a, b) = (c[k - 1], c[k]);
            let t = if b[0] > a[0] { ((x - a[0]) as f64 / (b[0] - a[0]) as f64) as f32 } else { 0.0 };
            return a[1] + (b[1] - a[1]) * t;
        }
    }
    c[c.len() - 1][1]
}

/// The part of a line between x = a and x = b.
fn cut(ln: &Line, a: f32, b: f32) -> Line {
    let mut c = vec![[a, interp(a, &ln.centre)]];
    c.extend(ln.centre.iter().filter(|p| a < p[0] && p[0] < b));
    c.push([b, interp(b, &ln.centre)]);
    Line { centre: c, h: ln.h, score: ln.score, bx: [a, ln.bx[1], b, ln.bx[3]] }
}

fn inked_between(x0: usize, inked: &[bool], p: f32, q: f32) -> bool {
    let a = (p as i64 - x0 as i64).max(0) as usize;
    let b = ((q as i64 - x0 as i64).max(0) as usize).min(inked.len());
    a < b && inked[a..b].iter().any(|v| *v)
}

fn median_y(c: &[[f32; 2]]) -> f32 {
    median_f32(c.iter().map(|p| p[1]).collect())
}

/// A long, level line's span and its ink columns around the centre, if it has enough ink.
fn scan(ink: &Ink, ln: &Line) -> Option<(usize, usize, Vec<bool>)> {
    let (w, h) = (ink.g.w as f32, ink.g.h as f32);
    let c = &ln.centre;
    let flat = (c[c.len() - 1][1] - c[0][1]).abs() < 0.5 * ln.h;
    let x0 = ln.bx[0].max(0.0) as usize;
    let x1 = ln.bx[2].min(w) as usize;
    if !flat || (x1 as f32 - x0 as f32) < GUTTER_MINLINE * ln.h {
        return None;
    }
    let cy = median_y(c);
    let y0 = (cy - 0.35 * ln.h).max(0.0) as usize;
    let y1 = (cy + 0.35 * ln.h + 1.0).min(h) as usize;
    let inked = ink.columns(x0, x1, y0, y1);
    if (inked.iter().filter(|v| **v).count() as f32) < 2.0 * ln.h {
        return None;
    }
    Some((x0, x1, inked))
}

/// Cut lines at column gutters: an x range blank in most lines over it (two-column pages, side-by-side panels).
fn split_gutters(ink: &Ink, lines: Vec<Line>) -> Vec<Line> {
    if lines.len() < GUTTER_LINES {
        return lines;
    }
    let w = ink.g.w;
    let mut span = vec![0i32; w];
    let mut gap = vec![0i32; w];
    let mut masks = vec![];
    for ln in &lines {
        let m = scan(ink, ln).map(|(x0, x1, inked)| {
            let g = blank_runs(&inked, 2.max((GUTTER_GAP * ln.h) as usize));
            for x in x0..x1 {
                span[x] += 1;
                gap[x] += g[x - x0] as i32;
            }
            (x0, x1, g, inked)
        });
        masks.push(m);
    }
    let mut gut: Vec<bool> = (0..w).map(|x| span[x] >= GUTTER_LINES as i32 && gap[x] as f64 >= GUTTER_SHARE * span[x].max(1) as f64).collect();
    gut[..(0.15 * w as f64) as usize].iter_mut().for_each(|v| *v = false);
    gut[(0.85 * w as f64) as usize..].iter_mut().for_each(|v| *v = false);
    let gutters: Vec<(usize, usize)> = runs(&gut).into_iter().filter(|(i, j)| (j - i) as f64 <= GUTTER_MAXW * w as f64).collect();
    if gutters.is_empty() {
        return lines;
    }
    let mut out = vec![];
    for (ln, m) in lines.into_iter().zip(masks) {
        let Some((x0, x1, g, inked)) = m else {
            out.push(ln);
            continue;
        };
        let minc = GUTTER_MINCOL * ln.h;
        let mut pieces = vec![];
        let mut a = ln.bx[0];
        for (r0, r1) in &gutters {
            let mid = (r0 + r1) / 2;
            let midf = mid as f32;
            if (x0 as f32 + minc) < midf && midf < (x1 as f32 - minc) && g[mid - x0] && midf - a >= minc {
                let (mut l, mut r) = (mid - x0, mid - x0);
                while l > 0 && g[l - 1] {
                    l -= 1;
                }
                while r + 1 < g.len() && g[r + 1] {
                    r += 1;
                }
                pieces.push((a, (x0 + l) as f32));
                a = (x0 + r + 1) as f32;
            }
        }
        keep_pieces(&mut out, ln, pieces, a, x0, &inked);
    }
    out
}

fn keep_pieces(out: &mut Vec<Line>, ln: Line, mut pieces: Vec<(f32, f32)>, a: f32, x0: usize, inked: &[bool]) {
    if pieces.is_empty() {
        out.push(ln);
        return;
    }
    pieces.push((a, ln.bx[2]));
    let kept: Vec<Line> = pieces.iter().filter(|(p, q)| q - p >= ln.h && inked_between(x0, inked, *p, *q)).map(|(p, q)| cut(&ln, *p, *q)).collect();
    if kept.is_empty() {
        out.push(ln); // never lose a line
    } else {
        out.extend(kept);
    }
}

/// Cut a long line at a blank gap where nearby lines end on its left edge and start on its right.
fn split_aligned(ink: &Ink, lines: Vec<Line>) -> Vec<Line> {
    if lines.len() < 2 * ALIGN_EDGES + 1 {
        return lines;
    }
    let boxes: Vec<[f32; 4]> = lines.iter().map(|l| l.bx).collect();
    let cy: Vec<f32> = boxes.iter().map(|b| (b[1] + b[3]) / 2.0).collect();
    let mut out = vec![];
    for (k, ln) in lines.iter().enumerate() {
        let Some((x0, x1, inked)) = scan(ink, ln) else {
            out.push(ln.clone());
            continue;
        };
        let g = blank_runs(&inked, 2.max((GUTTER_GAP * ln.h) as usize));
        let y = median_y(&ln.centre);
        let win: Vec<bool> = (0..boxes.len()).map(|i| i != k && (cy[i] - y).abs() < ALIGN_WIN * ln.h).collect();
        let near: Vec<bool> = (0..boxes.len()).map(|i| win[i] && boxes[i][2] - boxes[i][0] < 0.8 * (x1 - x0) as f32).collect();
        let tol = ALIGN_TOL * ln.h;
        let minc = GUTTER_MINCOL * ln.h;
        let mut pieces = vec![];
        let mut a = ln.bx[0];
        for (i, j) in runs(&g) {
            let (l, r) = ((x0 + i) as f32, (x0 + j) as f32);
            let ends = (0..boxes.len()).filter(|&q| near[q] && (boxes[q][2] - l).abs() < tol).count();
            let starts = (0..boxes.len()).filter(|&q| near[q] && (boxes[q][0] - r).abs() < tol).count();
            let cross = (0..boxes.len()).filter(|&q| win[q] && boxes[q][0] < l - tol && boxes[q][2] > r + tol).count();
            if ends >= ALIGN_EDGES && starts >= ALIGN_EDGES && cross < ends.min(starts) && l - a >= minc && x1 as f32 - r >= minc {
                pieces.push((a, l));
                a = r;
            }
        }
        keep_pieces(&mut out, ln.clone(), pieces, a, x0, &inked);
    }
    out
}

/// Cut a long line where a vertical blank channel runs through it (dense pages only).
fn split_channels(ink: &Ink, lines: Vec<Line>) -> Vec<Line> {
    if lines.len() < 4.max(CHAN_MINLINES) {
        return lines;
    }
    let gray = ink.g;
    let (wf, hf) = (gray.w as f32, gray.h as f32);
    let mut out = vec![];
    for ln in lines {
        let x0 = ln.bx[0].max(0.0) as usize;
        let x1 = ln.bx[2].min(wf) as usize;
        let h = ln.h;
        if h < 4.0 || ((x1 as f32) - (x0 as f32)) < 2.0 * CHAN_SIDE * h {
            out.push(ln);
            continue;
        }
        let y0 = (ln.bx[1] - CHAN_WIN * h).max(0.0) as usize;
        let y1 = (ln.bx[3] + CHAN_WIN * h).min(hf) as usize;
        let any = ink.columns(x0, x1, y0, y1);
        let own = ink.columns(x0, x1, ln.bx[1].max(0.0) as usize, ((ln.bx[3].min(hf)) as usize + 1).min(gray.h));
        let g = blank_runs(&any, 2.max((CHAN_GAP * h) as usize));
        let mut pieces = vec![];
        let mut a = ln.bx[0];
        for (i, j) in runs(&g) {
            let (l, r) = ((x0 + i) as f32, (x0 + j) as f32);
            if l - a >= CHAN_SIDE * h && x1 as f32 - r >= CHAN_SIDE * h && own[..i].iter().any(|v| *v) && own[j..].iter().any(|v| *v) {
                pieces.push((a, l));
                a = r;
            }
        }
        keep_pieces(&mut out, ln, pieces, a, x0, &own);
    }
    out
}

fn median_f32(mut v: Vec<f32>) -> f32 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(f32::total_cmp);
    let n = v.len();
    if n % 2 == 1 { v[n / 2] } else { (v[n / 2 - 1] + v[n / 2]) / 2.0 }
}

fn median_u8(v: &[u8]) -> f64 {
    let mut hist = [0usize; 256];
    for x in v {
        hist[*x as usize] += 1;
    }
    let n = v.len();
    let nth = |k: usize| {
        let mut cum = 0;
        for (val, c) in hist.iter().enumerate() {
            cum += c;
            if cum > k {
                return val as f64;
            }
        }
        255.0
    };
    if n % 2 == 1 { nth(n / 2) } else { (nth(n / 2 - 1) + nth(n / 2)) / 2.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pieces_of_one_line_join_and_distant_ones_do_not() {
        let a = (vec![[0.0, 10.0], [50.0, 10.0]], 10.0, 0.9);
        let b = (vec![[55.0, 10.5], [100.0, 10.5]], 10.0, 0.8);
        let far = (vec![[300.0, 10.0], [350.0, 10.0]], 10.0, 0.9);
        let other_row = (vec![[105.0, 40.0], [150.0, 40.0]], 10.0, 0.9);
        let out = join(vec![far.clone(), b, a, other_row]);
        assert_eq!(out.len(), 3);
        assert_eq!(out[0].0.len(), 4, "the two pieces became one line");
        assert!((out[0].2 - 0.8526).abs() < 1e-3, "score weighted by width");
    }

    #[test]
    fn blank_runs_keep_only_wide_gaps() {
        let inked = [true, false, true, false, false, false, true];
        assert_eq!(blank_runs(&inked, 2), [false, false, false, true, true, true, false]);
        assert_eq!(runs(&[false, true, true, false, true]), [(1, 3), (4, 5)]);
    }

    #[test]
    fn decode_finds_a_line_where_the_score_is_high() {
        // 4 rows × 20 columns at stride 2: row 1, columns 2..18 are text, height e^2 ≈ 7.4.
        let (h, w) = (4, 20);
        let mut out = vec![0f32; 3 * h * w];
        out[..h * w].iter_mut().for_each(|v| *v = -10.0);
        for x in 2..18 {
            out[w + x] = 5.0;
            out[2 * h * w + w + x] = 2.0;
        }
        let lines = decode(&out, h, w);
        assert_eq!(lines.len(), 1);
        let (c, hh, sc) = &lines[0];
        assert!((hh - 2f32.exp()).abs() < 1e-4);
        assert!(*sc > 0.99);
        assert!(c.iter().all(|p| (p[1] - 3.0).abs() < 1e-4), "centre at (row 1 + 0.5) × 2");
        assert!(c[0][0] < 5.0 && c[c.len() - 1][0] > 35.0);
    }

    #[test]
    fn a_gutter_cuts_joined_columns() {
        // 8 text rows: ink at x 10..90 and 110..190 on a 200-wide light page, 10 px lines.
        let (w, h) = (200, 100);
        let mut px = vec![250u8; w * h];
        let mut lines = vec![];
        for r in 0..8 {
            let cy = 6 + r * 12;
            for y in cy - 2..cy + 3 {
                for x in (10..90).chain(110..190) {
                    px[y * w + x] = 20;
                }
            }
            let c = vec![[5.0, cy as f32], [195.0, cy as f32]];
            let bx = line_box(&c, 6.0);
            lines.push(Line { centre: c, h: 6.0, score: 0.9, bx });
        }
        let out = split_gutters(&Ink::new(&Gray { w, h, px }), lines);
        assert_eq!(out.len(), 16);
        assert!(out[0].bx[2] <= 100.0 && out[1].bx[0] >= 100.0);
    }
}
