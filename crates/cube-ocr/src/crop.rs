//! Line crops: a line resampled along its centre polyline as an ink map, ported from
//! myna_ocr/crop.py and native/straighten.c (Myna 1.0.0, Apache-2.0).
//!
//! 1. Straighten: sample the page along the centre line, 0.25 × H above and below the body band
//!    and 0.25 × H beyond each end (OpenCV's fixed-point bilinear remap, border 255).
//! 2. Polarity: a dark strip is inverted; light type on a mid-grey ground (white on blue) is
//!    flipped first. A forced flip serves the dual-polarity re-read.
//! 3. Contrast: paper is the strip's 90th percentile, ink its 3rd (at least 40 apart), mapped
//!    to 0..1. Then resized to the reader's height.

const PAD: f64 = 0.25;
const PAPER_PCT: f64 = 90.0;
const INK_PCT: f64 = 3.0;
const MIN_CONTRAST: f64 = 40.0;
const DARK_MEDIAN: usize = 100;
const DP_LIGHT: f64 = 0.03;
const MAX_WIDTH: usize = 4096;

/// How a strip's polarity is chosen.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Polarity {
    /// Dark strips inverted, light type on mid ground flipped.
    Auto,
    /// Read as light type (the dual-polarity re-read).
    Flip,
}

/// An ink map: rows × cols, 0 paper .. 1 ink.
pub(crate) struct Strip {
    pub rows: usize,
    pub cols: usize,
    pub px: Vec<f32>,
    /// Could be light type on a textured mid ground (worth a flipped re-read).
    pub flip_candidate: bool,
}

/// OpenCV 4.x's bilinear weights table (INTER_BITS 5), fixed-point, with its sum fix-up.
fn weights() -> &'static [[i16; 4]; 1024] {
    static T: std::sync::OnceLock<[[i16; 4]; 1024]> = std::sync::OnceLock::new();
    T.get_or_init(|| std::array::from_fn(|i| {
        // The fractions are exact multiples of 1/32, so the products scaled by 32768 are integers.
        // Only (0, 0) saturates. OpenCV raises the last weight (it scans past the entry,
        // where the next one is still zero).
        if i == 0 {
            return [32767, 0, 0, 1];
        }
        let (x, y) = ((i % 32) as i16, (i / 32) as i16);
        [(32 - y) * (32 - x), (32 - y) * x, y * (32 - x), y * x].map(|w| w * 32)
    }))
}

fn sample(gray: &super::Gray, x: i32, y: i32) -> u8 {
    let (cols, rows) = (gray.w as i64, gray.h as i64);
    let (sx, fx, sy, fy) = ((x >> 5) as i64, (x & 31) as usize, (y >> 5) as i64, (y & 31) as usize);
    let w = &weights()[fy * 32 + fx];
    let at = |xx: i64, yy: i64| -> i32 {
        if xx >= 0 && xx < cols && yy >= 0 && yy < rows { gray.px[(yy * cols + xx) as usize] as i32 } else { 255 }
    };
    if sx >= cols || sx + 1 < 0 || sy >= rows || sy + 1 < 0 {
        return 255;
    }
    let v = at(sx, sy) * w[0] as i32 + at(sx + 1, sy) * w[1] as i32 + at(sx, sy + 1) * w[2] as i32 + at(sx + 1, sy + 1) * w[3] as i32;
    ((v + (1 << 14)) >> 15).clamp(0, 255) as u8
}

/// np.percentile (linear) of n values from their cumulative 256-bin counts.
fn pct(cum: &[u64; 256], n: u64, q: f64) -> f64 {
    let pos = (n - 1) as f64 * q / 100.0;
    let lo = pos.floor() as u64;
    let hi = (lo + 1).min(n - 1);
    let right = |v: u64| cum.partition_point(|c| *c <= v) as f64;
    right(lo) + (right(hi) - right(lo)) * (pos - lo as f64)
}

/// The line's ink map: sampled along `centre` with body height `h`.
pub(crate) fn strip_ink(gray: &super::Gray, centre: &[[f32; 2]], h: f32, pol: Polarity) -> Strip {
    let hf = (h as f64).max(2.0);
    let half = (hf * (0.5 + PAD)).round_ties_even() as i64;
    let ext = hf * PAD;
    let mut c = centre.to_vec();
    if c.len() == 1 {
        c.push([c[0][0] + 1.0, c[0][1]]);
    }
    let x0 = c[0][0] as f64 - ext;
    let x1 = c[c.len() - 1][0] as f64 + ext;
    let xs0 = x0.floor() as f32;
    let n = ((x1.ceil() + 1.0) - x0.floor()).max(0.0) as usize;
    let rows = (2 * half + 1) as usize;
    if n == 0 {
        return Strip { rows, cols: 1, px: vec![0.0; rows], flip_candidate: false };
    }
    let mut tmp = vec![0u8; rows * n];
    for col in 0..n {
        let xf = xs0 + col as f32;
        let yc = interp_f64(xf as f64, &c) as f32;
        let x = (xf * 32.0).round_ties_even() as i32;
        for r in 0..rows {
            let y = ((yc + (r as i64 - half) as f32) * 32.0).round_ties_even() as i32;
            tmp[r * n + col] = sample(gray, x, y);
        }
    }
    let total = tmp.len() as u64;
    let mut hist = [0u64; 256];
    for v in &tmp {
        hist[*v as usize] += 1;
    }
    let cumulate = |h: [u64; 256]| {
        let mut sum = 0;
        h.map(|n| {
            sum += n;
            sum
        })
    };
    let mut cum = cumulate(hist);
    let mut flip_candidate = false;
    let mut flip = pol == Polarity::Flip;
    if total >= 64 {
        // Median (searchsorted left of n / 2), and the share of pixels well below / above it.
        let med = cum.partition_point(|c| *c < total / 2);
        if med >= DARK_MEDIAN {
            let dark = hist[..med.saturating_sub(40)].iter().sum::<u64>() as f64 / total as f64;
            let light = hist[(med + 41).min(256)..].iter().sum::<u64>() as f64 / total as f64;
            flip_candidate = light >= DP_LIGHT && dark >= 0.005;
            flip |= light >= DP_LIGHT && dark < 0.005;
        }
    }
    if flip || pct(&cum, total, 50.0) < DARK_MEDIAN as f64 {
        flip = true;
        hist.reverse();
        cum = cumulate(hist);
    }
    let paper = pct(&cum, total, PAPER_PCT);
    let ink = pct(&cum, total, INK_PCT).min(paper - MIN_CONTRAST);
    let (p32, d32) = (paper as f32, (paper - ink) as f32);
    let mut lut = [0f32; 256];
    for (k, v) in lut.iter_mut().enumerate() {
        let s = if flip { 255.0 - k as f32 } else { k as f32 };
        *v = ((p32 - s) / d32).clamp(0.0, 1.0);
    }
    Strip { rows, cols: n, px: tmp.iter().map(|v| lut[*v as usize]).collect(), flip_candidate }
}

/// np.interp: y at x along the polyline (constant beyond the ends).
fn interp_f64(x: f64, c: &[[f32; 2]]) -> f64 {
    if x <= c[0][0] as f64 {
        return c[0][1] as f64;
    }
    for k in 1..c.len() {
        let (a, b) = (c[k - 1], c[k]);
        if x <= b[0] as f64 {
            let (ax, bx) = (a[0] as f64, b[0] as f64);
            if bx <= ax {
                return b[1] as f64;
            }
            return a[1] as f64 + (b[1] as f64 - a[1] as f64) * (x - ax) / (bx - ax);
        }
    }
    c[c.len() - 1][1] as f64
}

/// A crop for a reader of `height` rows: the width in proportion, at most 4096 × height / 32.
pub(crate) fn to_height(s: &Strip, height: usize) -> (Vec<f32>, usize) {
    let ow = (MAX_WIDTH * height / 32).min(8.max((s.cols as f64 * height as f64 / s.rows.max(1) as f64).round_ties_even() as usize));
    (resize_f32(&s.px, s.cols, s.rows, ow, height, s.rows > height), ow)
}

/// cv2.resize's INTER_AREA weights along one axis: (dst, src, weight).
fn area_tab(ssize: usize, dsize: usize) -> Vec<(usize, usize, f32)> {
    let scale = ssize as f64 / dsize as f64;
    let mut tab = vec![];
    for dx in 0..dsize {
        let fsx1 = dx as f64 * scale;
        let fsx2 = fsx1 + scale;
        let cell = scale.min(ssize as f64 - fsx1);
        let sx2 = (fsx2.floor() as usize).min(ssize - 1);
        let sx1 = (fsx1.ceil() as usize).min(sx2);
        if sx1 as f64 - fsx1 > 1e-3 {
            tab.push((dx, sx1 - 1, ((sx1 as f64 - fsx1) / cell) as f32));
        }
        for sx in sx1..sx2 {
            tab.push((dx, sx, (1.0 / cell) as f32));
        }
        if fsx2 - sx2 as f64 > 1e-3 {
            tab.push((dx, sx2, ((fsx2 - sx2 as f64).min(1.0).min(cell) / cell) as f32));
        }
    }
    tab
}

/// cv2.resize's INTER_LINEAR taps along one axis: (i0, i1, weight of i1), borders replicated.
fn linear_tab(ssize: usize, dsize: usize) -> Vec<(usize, usize, f32)> {
    let scale = ssize as f64 / dsize as f64;
    (0..dsize)
        .map(|d| {
            let f = ((d as f64 + 0.5) * scale - 0.5).clamp(0.0, (ssize - 1) as f64);
            let i0 = f.floor() as usize;
            (i0, (i0 + 1).min(ssize - 1), (f - i0 as f64) as f32)
        })
        .collect()
}

/// Separable resize of a single-channel image (area when shrinking, else linear).
fn resize_f32(src: &[f32], sw: usize, sh: usize, dw: usize, dh: usize, area: bool) -> Vec<f32> {
    let mut out = vec![0f32; dh * dw];
    resize_rows(src, sw, sh, dw, dh, area, |y, row| out[y * dw..(y + 1) * dw].copy_from_slice(row));
    out
}

/// The resize, handing each output row to `emit` in turn: no whole output image is kept.
pub(crate) fn resize_rows<T: Copy + Into<f32>>(src: &[T], sw: usize, sh: usize, dw: usize, dh: usize, area: bool, mut emit: impl FnMut(usize, &[f32])) {
    // OpenCV averages areas only when both sides shrink.
    let area = area && dw <= sw && dh <= sh;
    let mut mid = vec![0f32; sh * dw];
    let mut row = vec![0f32; dw];
    if area {
        let tx = area_tab(sw, dw);
        for (s, m) in src.chunks_exact(sw).zip(mid.chunks_exact_mut(dw)) {
            for &(d, k, wt) in &tx {
                m[d] += s[k].into() * wt;
            }
        }
        // The table runs in output order: each output row sums its source rows.
        let ty = area_tab(sh, dh);
        let mut k = 0;
        for d in 0..dh {
            row.fill(0.0);
            while k < ty.len() && ty[k].0 == d {
                let (_, s, wt) = ty[k];
                for (o, m) in row.iter_mut().zip(&mid[s * dw..(s + 1) * dw]) {
                    *o += m * wt;
                }
                k += 1;
            }
            emit(d, &row);
        }
    } else {
        let tx = linear_tab(sw, dw);
        for (s, m) in src.chunks_exact(sw).zip(mid.chunks_exact_mut(dw)) {
            for (o, &(a, b, t)) in m.iter_mut().zip(&tx) {
                *o = s[a].into() * (1.0 - t) + s[b].into() * t;
            }
        }
        for (d, (a, b, t)) in linear_tab(sh, dh).into_iter().enumerate() {
            let (ra, rb) = (&mid[a * dw..(a + 1) * dw], &mid[b * dw..(b + 1) * dw]);
            for ((o, p), q) in row.iter_mut().zip(ra).zip(rb) {
                *o = p * (1.0 - t) + q * t;
            }
            emit(d, &row);
        }
    }
}
