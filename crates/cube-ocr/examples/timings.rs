//! OCR time on JPEGs you name: `cargo run -p cube-ocr --example timings -- [--rounds N] shot.jpg…`
//! Prints times, how many marks were read and a hash of them (never the text), so two builds
//! can be compared on private screenshots.
fn main() {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    run();
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn run() {
    use std::hash::{Hash, Hasher};
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut rounds = 3;
    if let Some(i) = args.iter().position(|a| a == "--rounds") {
        rounds = args[i + 1].parse().expect("a number after --rounds");
        rounds = rounds.max(1);
        args.drain(i..i + 2);
    }
    let t = std::time::Instant::now();
    println!("{} · loaded in {:.0} ms", cube_ocr::prepare().expect("OCR loads"), t.elapsed().as_secs_f64() * 1000.0);
    let shots: Vec<Vec<u8>> = args.iter().map(|p| std::fs::read(p).expect("a readable JPEG")).collect();
    let mut all = vec![];
    for (i, shot) in shots.iter().enumerate() {
        let mut times = vec![];
        let mut last = vec![];
        for _ in 0..rounds {
            let t = std::time::Instant::now();
            last = cube_ocr::recognize(shot).expect("reads");
            times.push(t.elapsed().as_secs_f64() * 1000.0);
        }
        let mut h = std::hash::DefaultHasher::new();
        for m in &last {
            (&m.text, [m.x, m.y, m.w, m.h].map(f64::to_bits), m.confidence.to_bits()).hash(&mut h);
        }
        times.sort_by(f64::total_cmp);
        println!("{i:>3}  {:>4} marks  {:>6.1} ms  {:016x}", last.len(), times[rounds / 2], h.finish());
        all.push(times[rounds / 2]);
    }
    all.sort_by(f64::total_cmp);
    if !all.is_empty() {
        println!("p50 {:.1} ms, p90 {:.1} ms", all[all.len() / 2], all[all.len() * 9 / 10]);
    }
}
