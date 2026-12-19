//! Text recognition with Myna OCR's text core (github.com/BevinV/myna-ocr, Apache-2.0): a line
//! detector, a refine net and the Latin reader, on ONNX Runtime. The pipeline around the nets is
//! ported from Myna's Python; layout, tables and math are left out. Lab note 34: on rendered UI
//! pages it reads 93% of words where tesseract read 58%, in less time.
//!
//! Words are joined into phrases the way Apple Vision returned them: same line, and no wider gap
//! than about a line's height, so a toolbar's separate buttons stay separate marks.
//!
//! Used by cube-linux and cube-mac as their `ocr` module. On macOS it replaced Vision, which read
//! 71% of the words (28% of 1× small type) where this reads 94% (lab note 34).
#![cfg(any(target_os = "linux", target_os = "macos"))]

mod crop;
mod detect;
mod model;
mod read;

pub use cube_frame::ocr::TextMark;

use read::Word;

/// A grayscale page.
pub(crate) struct Gray {
    pub w: usize,
    pub h: usize,
    pub px: Vec<u8>,
}

/// Recognize text in a JPEG.
pub fn recognize(image: &[u8]) -> Result<Vec<TextMark>, String> {
    let gray = decode_gray(image)?;
    let words = model::with(|m| read::page(m, &gray))?;
    Ok(phrases(&words, gray.w as f64, gray.h as f64))
}

/// The detector already chooses its second pass by measured text height.
pub fn recognize_at_scale(image: &[u8], _enlargement: f64) -> Result<Vec<TextMark>, String> {
    recognize(image)
}

/// Load the runtime and the weights (fetching them if needed); says what was loaded.
pub fn prepare() -> Result<String, String> {
    model::prepare()
}

fn decode_gray(image: &[u8]) -> Result<Gray, String> {
    use zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};
    // RGB, then BT.601 gray: the input lab note 34 measured. (The bare luma plane is 0.5 ms quicker
    // but differs by up to 11 levels at coloured edges, and read 11 fewer of 12,485 words.)
    let opts = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGB);
    let mut dec = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(image), opts);
    let px = dec.decode().map_err(|e| format!("not a JPEG Cube can read: {e}"))?;
    let (w, h) = dec.dimensions().ok_or("JPEG without a header")?;
    if px.len() != w * h * 3 {
        return Err(format!("JPEG gave {} values for {w}×{h} RGB", px.len()));
    }
    let gray = px.as_chunks::<3>().0.iter().map(|p| ((p[0] as u32 * 299 + p[1] as u32 * 587 + p[2] as u32 * 114 + 500) / 1000) as u8).collect();
    Ok(Gray { w, h, px: gray })
}

/// Join words of one line into phrases, splitting at wide gaps.
fn phrases(words: &[Word], pw: f64, ph: f64) -> Vec<TextMark> {
    let mut out = vec![];
    let mut i = 0;
    while i < words.len() {
        let mut j = i + 1;
        while j < words.len() && words[j].line == words[i].line {
            let (prev, cur) = (&words[j - 1], &words[j]);
            let line_h = (prev.y1 - prev.y0).max(cur.y1 - cur.y0).max(8.0);
            if cur.x0 - prev.x1 > line_h * 1.2 {
                break;
            }
            j += 1;
        }
        let ws = &words[i..j];
        let x0 = ws.iter().map(|w| w.x0).fold(f64::INFINITY, f64::min);
        let y0 = ws.iter().map(|w| w.y0).fold(f64::INFINITY, f64::min);
        let x1 = ws.iter().map(|w| w.x1).fold(f64::NEG_INFINITY, f64::max);
        let y1 = ws.iter().map(|w| w.y1).fold(f64::NEG_INFINITY, f64::max);
        out.push(TextMark {
            text: ws.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" "),
            x: x0 / pw * 1000.0,
            y: y0 / ph * 1000.0,
            w: (x1 - x0) / pw * 1000.0,
            h: (y1 - y0) / ph * 1000.0,
            confidence: ws.iter().map(|w| w.conf).sum::<f32>() / ws.len() as f32,
        });
        i = j;
    }
    // Reading order: top to bottom, then left to right.
    out.sort_by_key(|a| ((a.y / 12.0) as i64, a.x as i64));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(line: usize, x0: f64, x1: f64, y0: f64, text: &str) -> Word {
        Word { line, x0, y0, x1, y1: y0 + 10.0, conf: 0.9, text: text.into() }
    }

    #[test]
    fn words_join_into_phrases() {
        let words = [
            word(0, 10.0, 50.0, 20.0, "Save"),
            word(0, 55.0, 85.0, 20.0, "As"),
            word(0, 300.0, 350.0, 20.0, "Cancel"),
            word(1, 10.0, 70.0, 200.0, "Hello"),
        ];
        let marks = phrases(&words, 1000.0, 500.0);
        let texts: Vec<&str> = marks.iter().map(|m| m.text.as_str()).collect();
        assert_eq!(texts, ["Save As", "Cancel", "Hello"], "a wide gap splits a line");
        let m = &marks[0];
        assert_eq!((m.x, m.y, m.w, m.h), (10.0, 40.0, 75.0, 20.0));
        assert!((m.confidence - 0.9).abs() < 1e-6);
    }

    #[test]
    fn grayscale_jpegs_and_color_ones_decode() {
        let mut out = vec![];
        let rgba: Vec<u8> = (0..16 * 8).flat_map(|_| [200u8, 100, 50, 255]).collect();
        jpeg_encoder::Encoder::new(&mut out, 90).encode(&rgba, 16, 8, jpeg_encoder::ColorType::Rgba).unwrap();
        let g = decode_gray(&out).unwrap();
        assert_eq!((g.w, g.h, g.px.len()), (16, 8, 128));
        let want = (200 * 299 + 100 * 587 + 50 * 114) / 1000;
        assert!(g.px.iter().all(|v| (*v as i32 - want).abs() <= 3), "{} vs {want}", g.px[0]);
        let mut out = vec![];
        jpeg_encoder::Encoder::new(&mut out, 90).encode(&[77u8; 16 * 8], 16, 8, jpeg_encoder::ColorType::Luma).unwrap();
        let g = decode_gray(&out).unwrap();
        assert!(g.px.len() == 128 && g.px.iter().all(|v| v.abs_diff(77) <= 1), "{:?}", &g.px[..4]);
        assert!(decode_gray(b"\x89PNG").is_err());
    }
}
