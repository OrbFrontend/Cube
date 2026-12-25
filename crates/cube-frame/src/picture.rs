//! Image files someone pastes, as frames. macOS reads them itself.

use std::io::Cursor;

use crate::Frame;

/// A PNG or JPEG file's bytes.
pub fn decode(bytes: &[u8]) -> Result<Frame, String> {
    if bytes.starts_with(b"\x89PNG") {
        from_png(bytes)
    } else if bytes.starts_with(&[0xFF, 0xD8]) {
        from_jpeg(bytes)
    } else {
        Err("Cube reads only PNG and JPEG here".into())
    }
}

fn from_png(bytes: &[u8]) -> Result<Frame, String> {
    let bad = |e: png::DecodingError| format!("the image can't be read: {e}");
    let mut decoder = png::Decoder::new_with_limits(Cursor::new(bytes), png::Limits { bytes: 512 << 20 });
    // Gray, palette and 16-bit images as 8 bits a channel, with alpha.
    decoder.set_transformations(png::Transformations::normalize_to_color8() | png::Transformations::ALPHA);
    let mut reader = decoder.read_info().map_err(bad)?;
    let mut px = vec![0; reader.output_buffer_size().ok_or("the image is too large")?];
    let info = reader.next_frame(&mut px).map_err(bad)?;
    px.truncate(info.buffer_size());
    if info.color_type == png::ColorType::GrayscaleAlpha {
        px = px.as_chunks::<2>().0.iter().flat_map(|&[g, a]| [g, g, g, a]).collect();
    }
    frame(info.width as usize, info.height as usize, px)
}

fn from_jpeg(bytes: &[u8]) -> Result<Frame, String> {
    use zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};
    let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGBA);
    let mut decoder = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(bytes), options);
    let px = decoder.decode().map_err(|e| format!("the image can't be read: {e}"))?;
    let (w, h) = decoder.dimensions().ok_or("the image has no size")?;
    frame(w, h, px)
}

fn frame(w: usize, h: usize, rgba: Vec<u8>) -> Result<Frame, String> {
    if w == 0 || h == 0 || rgba.len() != w * h * 4 { Err("the image can't be read".into()) } else { Ok(Frame::picture(w, h, rgba)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(kind: png::ColorType, w: u32, h: u32, px: &[u8]) -> Vec<u8> {
        let mut out = vec![];
        let mut enc = png::Encoder::new(&mut out, w, h);
        enc.set_color(kind);
        enc.write_header().unwrap().write_image_data(px).unwrap();
        out
    }

    #[test]
    fn pasted_images_are_read_in_any_color_type() {
        let rgba = decode(&png(png::ColorType::Rgba, 2, 1, &[10, 20, 30, 255, 0, 0, 0, 0])).unwrap();
        assert_eq!((rgba.width, rgba.height, rgba.rgba()), (2, 1, &[10, 20, 30, 255, 255, 255, 255, 255][..]), "transparent is white");
        assert_eq!(decode(&png(png::ColorType::Rgb, 1, 1, &[1, 2, 3])).unwrap().rgba(), [1, 2, 3, 255]);
        assert_eq!(decode(&png(png::ColorType::Grayscale, 1, 1, &[7])).unwrap().rgba(), [7, 7, 7, 255]);
        assert_eq!(decode(include_bytes!("pixel.png")).unwrap().width, 1);
        assert!(decode(b"neither").is_err() && decode(b"\x89PNG\r\n\x1a\n").is_err() && decode(&[0xFF, 0xD8]).is_err());
    }
}
