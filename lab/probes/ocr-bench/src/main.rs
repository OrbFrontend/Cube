//! Lab 34 probe: Cube's own OCR (cube_linux::ocr::recognize until the port, tesseract then Myna; now cube_ocr::recognize) over image files.
//! One JSON line per file: {file, ms, marks:[{text,x,y,w,h,confidence}]} on the 0–1000 grid.
//!   cargo run --release -- IMG...

fn main() {
    for f in std::env::args().skip(1) {
        let bytes = std::fs::read(&f).expect("read");
        let t = std::time::Instant::now();
        let marks = cube_ocr::recognize(&bytes).unwrap_or_else(|e| panic!("{f}: {e}"));
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        println!("{}", serde_json::json!({"file": f, "ms": ms, "marks": marks}));
    }
}
