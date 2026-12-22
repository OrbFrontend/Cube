//! Lab 58: does a window captured small differ from one captured full and
//! scaled down, with nothing changed? Prints shares and times only.
use cube_mac::screen::{capture, changed_share, windows};
use std::time::{Duration, Instant};

#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {
    fn NSApplicationLoad() -> bool;
}

fn main() -> Result<(), String> {
    unsafe { NSApplicationLoad() };
    println!("still means up to 0.200%. Each window: small against small (moving?), small against full scaled down; small + full ms, full only ms");
    for w in windows().iter().filter(|w| w.bounds.w.max(w.bounds.h) > 800.0).take(5) {
        let (mut same, mut mixed, mut two, mut one) = (vec![], vec![], vec![], vec![]);
        for _ in 0..8 {
            std::thread::sleep(Duration::from_millis(100));
            let t = Instant::now();
            let a = capture(w, 720)?;
            let full = capture(w, 1440)?;
            two.push(t.elapsed().as_secs_f64() * 1e3);
            let b = capture(w, 720)?;
            std::thread::sleep(Duration::from_millis(100));
            let t = Instant::now();
            capture(w, 1440)?.scaled(720);
            one.push(t.elapsed().as_secs_f64() * 1e3);
            same.push(changed_share(&a, &b, None) * 100.0);
            mixed.push(changed_share(&full.scaled(720), &b, None) * 100.0);
        }
        let mid = |mut v: Vec<f64>| {
            v.sort_by(f64::total_cmp);
            v[v.len() / 2]
        };
        println!("{:5.0}x{:<5.0} {:7.3}%  {:7.3}%   {:6.1} ms {:6.1} ms", w.bounds.w, w.bounds.h, mid(same), mid(mixed), mid(two), mid(one));
    }
    Ok(())
}
