//! What every OCR backend returns.

use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct TextMark {
    pub text: String,
    /// Box on the 0–1000 grid over the image, top-left origin.
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub confidence: f32,
}

impl TextMark {
    pub fn center(&self) -> (f64, f64) {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }
}
