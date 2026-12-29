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
struct Gray {
    w: usize,
    h: usize,
    px: Vec<u8>,
}

/// Recognize text in a JPEG.
pub fn recognize(image: &[u8]) -> Result<Vec<TextMark>, String> {
    let gray = decode_gray(image)?;
    let words = model::with(false, |m| read::page(m, &gray))?;
    Ok(phrases(&words, gray.w as f64, gray.h as f64))
}

/// The detector already chooses its second pass by measured text height.
pub fn recognize_at_scale(image: &[u8], _enlargement: f64) -> Result<Vec<TextMark>, String> {
    recognize(image)
}

pub use model::prepare;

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
    let near = |prev: &Word, cur: &Word| {
        let line_h = (prev.y1 - prev.y0).max(cur.y1 - cur.y0).max(8.0);
        let split = cur.x0 - prev.x1 > line_h * 1.2;
        prev.line == cur.line && !split
    };
    for ws in words.chunk_by(near) {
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
    }
    // Reading order: top to bottom, then left to right.
    out.sort_by_key(|a| ((a.y / 12.0) as i64, a.x as i64));
    out
}
