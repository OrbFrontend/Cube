//! From lines to words, ported from myna_ocr (pipeline.ocr_segments, refine.py, recognize.py;
//! Myna 1.0.0, Apache-2.0): each detected line is re-centred by the refine net, cut as a 32-row
//! ink crop, read by the Latin reader (greedy CTC: each character at the frame it was emitted at),
//! and lines that may be light type on a textured ground are read again flipped. Words get boxes
//! from their characters' positions.

use super::Gray;
use super::crop::{self, Polarity, Strip};
use super::detect::{self, Line};

const REFINE_ROWS: usize = 48;
const REFINE_COLS: usize = 320;
const REFINE_CUT: f32 = 1.6;
const REFINE_BATCH: usize = 64;
const ROWS: usize = 32;
const BATCH: usize = 8;
const BATCH_PIXELS: usize = 32 * 1200;
const WIDTH_MULTIPLE: usize = 8;
const MIN_CONF: f32 = 0.3;
const DUALPOL_GAIN: f32 = 0.05;
/// The reader emits a character about 5 frames after it (0.46 × the text height on the page, at every
/// scale); characters move back by this many crop pixels. Measured on rendered pages (lab note 34):
/// word boxes were 7.5 px right of the words at 1440 px, within 0.2 px after.
const CTC_LAG: f64 = 11.0;

/// Per line, its frames (class id, confidence); and the frame count T of the batch.
pub(crate) type Frames = (Vec<Vec<(i64, f32)>>, usize);
/// Crops for the reader: B × 1 × 32 × `w`, each padded on the right from its own width.
pub(crate) struct Batch {
    pub px: Vec<f32>,
    pub w: usize,
    pub widths: Vec<i64>,
}
/// A line's centre polyline and body height.
type Geometry = (Vec<[f32; 2]>, f32);

/// The nets a page goes through.
pub(crate) trait Nets: detect::Net {
    /// Refine net: B × 1 × 48 × W crops (widths) → (log height scale, centre shift) per line.
    fn refine(&mut self, x: Vec<f32>, b: usize, w: usize, widths: Vec<i64>) -> Result<Vec<[f32; 2]>, String>;
    /// Reader: for each batch, in order, the frames per line (class id, confidence) and the frame count T.
    fn read(&mut self, batches: Vec<Batch>) -> Result<Vec<Frames>, String>;
    /// The reader's characters: class k is chars[k − 1], 0 is blank.
    fn chars(&self) -> &[char];
}

/// A recognized word, in page pixels.
#[derive(Debug, Clone)]
pub(crate) struct Word {
    pub line: usize,
    pub x0: f64,
    pub y0: f64,
    pub x1: f64,
    pub y1: f64,
    pub conf: f32,
    pub text: String,
}

/// A line's crop for the reader: crop column u lies at page x = x0 + u × sx.
struct Crop {
    px: Vec<f32>,
    w: usize,
    x0: f64,
    sx: f64,
    flip_candidate: bool,
}

/// A line's reading: characters, their x in crop pixels, and the mean confidence.
#[derive(Clone)]
struct Reading {
    text: Vec<char>,
    xs: Vec<f64>,
    conf: f32,
}

/// Every word on the page, line by line, left to right.
pub(crate) fn page(m: &mut impl Nets, gray: &Gray) -> Result<Vec<Word>, String> {
    let lines = detect::lines(m, gray)?;
    if lines.is_empty() {
        return Ok(vec![]);
    }
    let geo = refine(m, gray, &lines)?;
    let mut crops: Vec<Crop> = geo.iter().map(|(c, h)| cut(gray, c, *h, Polarity::Auto)).collect();
    let mut reads = read(m, &crops)?;
    let cand: Vec<usize> = (0..crops.len()).filter(|k| crops[*k].flip_candidate).collect();
    if !cand.is_empty() {
        let crops2: Vec<Crop> = cand.iter().map(|k| cut(gray, &geo[*k].0, geo[*k].1, Polarity::Flip)).collect();
        let reads2 = read(m, &crops2)?;
        for ((k, c2), r2) in cand.into_iter().zip(crops2).zip(reads2) {
            let blank = |r: &Reading| r.text.iter().all(|c| c.is_whitespace());
            let before = if blank(&reads[k]) { -1.0 } else { reads[k].conf };
            if !blank(&r2) && r2.conf > before + DUALPOL_GAIN {
                reads[k] = r2;
                crops[k] = c2;
            }
        }
    }
    let mut out = vec![];
    for (k, ((ln, r), c)) in lines.iter().zip(&reads).zip(&crops).enumerate() {
        out.extend(words(k, ln, r, c));
    }
    Ok(out)
}

/// Each line's (centre, height) at the font box the reader was trained on.
fn refine(m: &mut impl Nets, gray: &Gray, lines: &[Line]) -> Result<Vec<Geometry>, String> {
    let mut out = Vec::with_capacity(lines.len());
    for part in lines.chunks(REFINE_BATCH) {
        let xs: Vec<(Vec<u8>, usize)> = part.iter().map(|l| refine_crop(gray, &l.centre, l.h)).collect();
        let w = xs.iter().map(|x| x.1).max().unwrap_or(1);
        let mut x = vec![0f32; part.len() * REFINE_ROWS * w];
        for (j, (px, cw)) in xs.iter().enumerate() {
            for r in 0..REFINE_ROWS {
                for c in 0..*cw {
                    x[(j * REFINE_ROWS + r) * w + c] = px[r * cw + c] as f32 / 255.0;
                }
            }
        }
        let res = m.refine(x, part.len(), w, xs.iter().map(|x| x.1 as i64).collect())?;
        for (l, [th, ty]) in part.iter().zip(res) {
            let shift = ty.clamp(-0.5, 0.5) * l.h;
            let centre = l.centre.iter().map(|p| [p[0], p[1] + shift]).collect();
            out.push((centre, l.h * th.clamp(-0.7, 0.7).exp()));
        }
    }
    Ok(out)
}

/// The refine net's view of a line: 1.6 × its height, 48 rows, at most 320 columns (centred), as bytes.
fn refine_crop(gray: &Gray, centre: &[[f32; 2]], h: f32) -> (Vec<u8>, usize) {
    let s = crop::strip_ink(gray, centre, h * REFINE_CUT, Polarity::Auto);
    let (im, ow) = crop::to_height(&s, REFINE_ROWS);
    let (start, w) = if ow > REFINE_COLS { ((ow - REFINE_COLS) / 2, REFINE_COLS) } else { (0, ow) };
    let mut out = Vec::with_capacity(REFINE_ROWS * w);
    for r in 0..REFINE_ROWS {
        for c in start..start + w {
            out.push((im[r * ow + c].clamp(0.0, 1.0) * 255.0).round_ties_even() as u8);
        }
    }
    (out, w)
}

fn cut(gray: &Gray, centre: &[[f32; 2]], h: f32, pol: Polarity) -> Crop {
    let s: Strip = crop::strip_ink(gray, centre, h, pol);
    let (px, w) = crop::to_height(&s, ROWS);
    let x0 = (centre[0][0] as f64 - (h as f64).max(2.0) * 0.25).floor();
    Crop { px, w, x0, sx: s.cols as f64 / w.max(1) as f64, flip_candidate: s.flip_candidate }
}

/// Read crops in batches of similar width; greedy CTC collapse.
fn read(m: &mut impl Nets, crops: &[Crop]) -> Result<Vec<Reading>, String> {
    let mut order: Vec<usize> = (0..crops.len()).collect();
    order.sort_by_key(|k| crops[*k].w);
    let (mut batches, mut members) = (vec![], vec![]);
    let mut i = 0;
    while i < order.len() {
        let mut j = i + 1;
        while j < order.len() && j - i < BATCH && crops[order[j]].w * (j - i + 1) * ROWS <= BATCH_PIXELS {
            j += 1;
        }
        let batch = &order[i..j];
        let w = batch.iter().map(|k| crops[*k].w).max().unwrap_or(1).div_ceil(WIDTH_MULTIPLE) * WIDTH_MULTIPLE;
        let mut x = vec![0f32; batch.len() * ROWS * w];
        for (b, k) in batch.iter().enumerate() {
            let c = &crops[*k];
            for r in 0..ROWS {
                x[(b * ROWS + r) * w..(b * ROWS + r) * w + c.w].copy_from_slice(&c.px[r * c.w..(r + 1) * c.w]);
            }
        }
        batches.push(Batch { px: x, w, widths: batch.iter().map(|k| crops[*k].w as i64).collect() });
        members.push((batch, w));
        i = j;
    }
    let mut out = vec![Reading { text: vec![], xs: vec![], conf: 0.0 }; crops.len()];
    for ((batch, w), (frames, t)) in members.into_iter().zip(m.read(batches)?) {
        let fw = w as f64 / t.max(1) as f64;
        for (k, fr) in batch.iter().zip(frames) {
            out[*k] = collapse(&fr, fw, m.chars());
        }
    }
    Ok(out)
}

/// Greedy CTC: repeats merged, blanks dropped; each character at its frame's centre.
fn collapse(frames: &[(i64, f32)], fw: f64, chars: &[char]) -> Reading {
    let (mut text, mut xs, mut cs) = (vec![], vec![], vec![]);
    let mut prev = -1;
    for (t, &(k, conf)) in frames.iter().enumerate() {
        if k != prev && k != 0 && k as usize <= chars.len() {
            text.push(chars[k as usize - 1]);
            xs.push((t as f64 + 0.5) * fw - CTC_LAG);
            cs.push(conf);
        }
        prev = k;
    }
    let conf = if cs.is_empty() { 0.0 } else { cs.iter().sum::<f32>() / cs.len() as f32 };
    Reading { text, xs, conf }
}

/// A line's words, boxed from their characters' positions (padded by half the character pitch).
fn words(k: usize, ln: &Line, r: &Reading, c: &Crop) -> Vec<Word> {
    let Some(a) = r.text.iter().position(|ch| !ch.is_whitespace()) else { return vec![] };
    let b = r.text.iter().rposition(|ch| !ch.is_whitespace()).unwrap_or(a) + 1;
    if r.conf < MIN_CONF {
        return vec![];
    }
    let text = &r.text[a..b];
    let px: Vec<f64> = r.xs[a..b].iter().map(|u| c.x0 + u * c.sx).collect();
    let (top, bottom) = (ln.bx[1] as f64, ln.bx[3] as f64);
    let pitch = if px.len() > 1 {
        let mut d: Vec<f64> = px.windows(2).map(|p| (p[1] - p[0]).abs()).collect();
        d.sort_by(f64::total_cmp);
        let n = d.len();
        if n % 2 == 1 { d[n / 2] } else { (d[n / 2 - 1] + d[n / 2]) / 2.0 }
    } else {
        (bottom - top) * 0.5
    }
    .max(1.0);
    let mut out = vec![];
    let mut cur: Vec<(char, f64)> = vec![];
    let mut flush = |cur: &mut Vec<(char, f64)>| {
        if !cur.is_empty() {
            let lo = cur.iter().map(|p| p.1).fold(f64::INFINITY, f64::min);
            let hi = cur.iter().map(|p| p.1).fold(f64::NEG_INFINITY, f64::max);
            out.push(Word { line: k, x0: lo - pitch / 2.0, y0: top, x1: hi + pitch / 2.0, y1: bottom, conf: r.conf, text: cur.iter().map(|p| p.0).collect() });
            cur.clear();
        }
    };
    for (ch, x) in text.iter().zip(&px) {
        if *ch == ' ' {
            flush(&mut cur);
        } else {
            cur.push((*ch, *x));
        }
    }
    flush(&mut cur);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ctc_merges_repeats_and_drops_blanks() {
        let chars = ['a', 'b', ' '];
        // a a _ a b b _ (space) b
        let frames = [(1, 0.9), (1, 0.8), (0, 0.9), (1, 0.7), (2, 0.6), (2, 0.6), (0, 0.9), (3, 0.5), (2, 1.0)];
        let r = collapse(&frames, 4.0, &chars);
        assert_eq!(r.text.iter().collect::<String>(), "aab b");
        assert_eq!(r.xs, [2.0, 14.0, 18.0, 30.0, 34.0].map(|x| x - CTC_LAG));
        assert!((r.conf - (0.9 + 0.7 + 0.6 + 0.5 + 1.0) / 5.0).abs() < 1e-6);
    }

    #[test]
    fn words_get_boxes_from_character_positions() {
        let ln = Line { centre: vec![[0.0, 20.0], [200.0, 20.0]], h: 10.0, score: 1.0, bx: [0.0, 15.0, 200.0, 25.0] };
        let r = Reading { text: " ab cd ".chars().collect(), xs: vec![0.0, 10.0, 20.0, 30.0, 40.0, 50.0, 60.0], conf: 0.9 };
        let c = Crop { px: vec![], w: 0, x0: 100.0, sx: 0.5, flip_candidate: false };
        let ws = words(3, &ln, &r, &c);
        let got: Vec<(&str, f64, f64)> = ws.iter().map(|w| (w.text.as_str(), w.x0, w.x1)).collect();
        // Characters at 105, 110 | 120, 125; pitch 5 (spaces stripped first).
        assert_eq!(got, [("ab", 102.5, 112.5), ("cd", 117.5, 127.5)]);
        assert!(ws.iter().all(|w| w.line == 3 && w.y0 == 15.0 && w.y1 == 25.0));
        let low = Reading { conf: 0.2, ..r };
        assert!(words(0, &ln, &low, &c).is_empty(), "low confidence lines are dropped");
    }
}
