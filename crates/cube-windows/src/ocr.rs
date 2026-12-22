//! Text recognition with Windows' own OCR engine (Windows.Media.Ocr, in
//! every Windows 10 and 11), in the languages of the user's profile. Lines
//! come back as words; they are joined into phrases the way Apple Vision
//! returns them: no wider gap than about a line's height, so a toolbar's
//! separate buttons stay separate marks (the rule cube-linux uses too).
//! Windows' engine reports no confidence; every mark gets 1.0.
//! Frames are read enlarged (`UPSCALE`): the engine misses and misreads
//! small UI text in Cube's downscaled JPEG frames. Lab note 22.

pub use cube_frame::ocr::TextMark;
use windows::Graphics::Imaging::{BitmapAlphaMode, BitmapDecoder, BitmapInterpolationMode, BitmapPixelFormat, BitmapTransform, ColorManagementMode, ExifOrientationMode};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::{DataWriter, InMemoryRandomAccessStream};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};

/// One recognized word, in image pixels.
#[derive(Debug, Clone)]
struct Word {
    text: String,
    left: f64,
    top: f64,
    width: f64,
    height: f64,
}

fn err(what: &str) -> impl Fn(windows::core::Error) -> String + '_ {
    move |e| format!("{what}: {e}")
}

/// How much larger the engine reads a frame. On a 1440 px display frame of
/// a dark web page, 25 words to find: 15 as is, 20 at 1.5x, 21 at 2x, 22 at
/// 3x. In a Notepad frame, 1x misreads the status bar ("IDO%"), 1.5x and 2x
/// the menu bar ("Eile Edit"); 3x reads both. 3x costs ~350 ms on the display
/// frame against ~80 ms as is.
const UPSCALE: f64 = 3.0;

/// Nothing to load: Windows keeps the engine.
pub fn prepare() -> Result<String, String> {
    Ok("Windows OCR".into())
}

/// Recognize text in an encoded image (JPEG/PNG bytes).
pub fn recognize(image: &[u8]) -> Result<Vec<TextMark>, String> {
    recognize_at_scale(image, 1.0)
}

/// Count any enlargement already in the screenshot toward the OCR scale.
pub fn recognize_at_scale(image: &[u8], enlargement: f64) -> Result<Vec<TextMark>, String> {
    // WinRT needs COM on this thread; an apartment already set up is fine.
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let stream = InMemoryRandomAccessStream::new().map_err(err("stream"))?;
    let writer = DataWriter::CreateDataWriter(&stream).map_err(err("writer"))?;
    writer.WriteBytes(image).map_err(err("write"))?;
    writer.StoreAsync().map_err(err("store"))?.join().map_err(err("store"))?;
    writer.DetachStream().map_err(err("detach"))?;
    stream.Seek(0).map_err(err("seek"))?;
    let decoder = BitmapDecoder::CreateAsync(&stream).map_err(err("decoder"))?.join().map_err(err("decode"))?;
    let (w, h) = (decoder.PixelWidth().map_err(err("size"))?.max(1), decoder.PixelHeight().map_err(err("size"))?.max(1));
    // Up to UPSCALE, within the largest image the engine takes.
    let max = OcrEngine::MaxImageDimension().unwrap_or(2600).max(1) as f64;
    let scale = (max / w.max(h) as f64).clamp(1.0, (UPSCALE / enlargement).max(1.0));
    let t = BitmapTransform::new().map_err(err("transform"))?;
    t.SetScaledWidth((w as f64 * scale) as u32).map_err(err("transform"))?;
    t.SetScaledHeight((h as f64 * scale) as u32).map_err(err("transform"))?;
    t.SetInterpolationMode(BitmapInterpolationMode::Cubic).map_err(err("transform"))?;
    let bmp = decoder
        .GetSoftwareBitmapTransformedAsync(BitmapPixelFormat::Bgra8, BitmapAlphaMode::Premultiplied, &t, ExifOrientationMode::IgnoreExifOrientation, ColorManagementMode::DoNotColorManage)
        .map_err(err("bitmap"))?
        .join()
        .map_err(err("bitmap"))?;
    let (pw, ph) = (bmp.PixelWidth().unwrap_or(1).max(1) as f64, bmp.PixelHeight().unwrap_or(1).max(1) as f64);
    let engine = OcrEngine::TryCreateFromUserProfileLanguages()
        .map_err(|_| "Windows OCR has no language for this profile: add one with OCR support in Settings › Time & language › Language & region".to_string())?;
    let result = engine.RecognizeAsync(&bmp).map_err(err("ocr"))?.join().map_err(err("ocr"))?;
    let mut lines: Vec<Vec<Word>> = vec![];
    for line in result.Lines().map_err(err("lines"))? {
        let mut ws = vec![];
        for w in line.Words().map_err(err("words"))? {
            let (Ok(r), Ok(t)) = (w.BoundingRect(), w.Text()) else { continue };
            ws.push(Word { text: t.to_string_lossy(), left: r.X as f64, top: r.Y as f64, width: r.Width as f64, height: r.Height as f64 });
        }
        lines.push(ws);
    }
    Ok(phrases(&lines, pw, ph))
}

/// Join the words of each line into phrases, splitting at wide gaps.
fn phrases(lines: &[Vec<Word>], pw: f64, ph: f64) -> Vec<TextMark> {
    let near = |a: &Word, b: &Word| b.left - (a.left + a.width) <= a.height.max(b.height).max(8.0) * 1.2;
    let mut out: Vec<TextMark> = lines
        .iter()
        .flat_map(|words| words.chunk_by(near))
        .map(|ws| {
            let x0 = ws.iter().map(|w| w.left).fold(f64::INFINITY, f64::min);
            let y0 = ws.iter().map(|w| w.top).fold(f64::INFINITY, f64::min);
            let x1 = ws.iter().map(|w| w.left + w.width).fold(0.0, f64::max);
            let y1 = ws.iter().map(|w| w.top + w.height).fold(0.0, f64::max);
            // Languages without spaces (Chinese, Japanese) come back one character per word.
            let cjk = ws.iter().all(|w| w.text.chars().all(|c| c as u32 >= 0x2E80));
            TextMark {
                text: ws.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(if cjk { "" } else { " " }),
                x: x0 / pw * 1000.0,
                y: y0 / ph * 1000.0,
                w: (x1 - x0) / pw * 1000.0,
                h: (y1 - y0) / ph * 1000.0,
                confidence: 1.0,
            }
        })
        .collect();
    // Reading order: top to bottom, then left to right.
    out.sort_by_key(|a| ((a.y / 12.0) as i64, a.x as i64));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wide_gaps_split_a_line() {
        let w = |t: &str, left: f64| Word { text: t.into(), left, top: 10.0, width: 30.0, height: 12.0 };
        let lines = vec![vec![w("Save", 0.0), w("As", 34.0), w("Cancel", 200.0)], vec![w("日", 0.0), w("本", 31.0)]];
        let marks = phrases(&lines, 1000.0, 1000.0);
        let texts: Vec<&str> = marks.iter().map(|m| m.text.as_str()).collect();
        assert_eq!(texts, ["Save As", "日本", "Cancel"]);
        assert!((marks[0].w - 64.0).abs() < 1e-9);
    }
}
