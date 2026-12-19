//! Run with `cargo run -p cube-frame --example timings`. No screen access or model calls.

use std::hint::black_box;
use std::time::Instant;

use cube_frame::{Frame, Rect, changed_more_than, diff};

fn measure<T>(label: &str, count: u32, mut f: impl FnMut() -> T) {
    for _ in 0..5 {
        black_box(f());
    }
    let mut runs = [0.0; 7];
    for run in &mut runs {
        let start = Instant::now();
        for _ in 0..count {
            black_box(f());
        }
        *run = start.elapsed().as_secs_f64() * 1e6 / count as f64;
    }
    runs.sort_by(f64::total_cmp);
    println!("{label:24} {:>8.1} µs", runs[3]);
}

fn main() {
    let (w, h) = (1440, 900);
    let bounds = Rect { x: 0.0, y: 0.0, w: w as f64, h: h as f64 };
    let pixels: Vec<u8> = (0..w * h * 4).map(|i| (i * 1337 + i / 517) as u8).collect();
    let a = Frame::new(w, h, pixels, bounds);
    for (label, bytes) in [("unchanged", 0), ("256 pixels", 1024), ("full", a.rgba().len())] {
        let mut data = a.rgba().to_vec();
        for byte in &mut data[..bytes] {
            *byte ^= 179;
        }
        let b = Frame::new(w, h, data, bounds);
        measure(&format!("diff {label}"), 24, || diff(black_box(&a), black_box(&b), Some((100.0, 250.0))));
        measure(&format!("threshold {label}"), 24, || changed_more_than(black_box(&a), black_box(&b), 0.002));
    }
    for side in [720, 1043] {
        measure(&format!("resize to {side}"), 8, || black_box(&a).scaled(side));
    }
}
