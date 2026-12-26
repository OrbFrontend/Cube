//! Lab 79: does the platform layer work from a thread that isn't the main
//! one, where a subagent runs?
//!
//!   cargo run --manifest-path lab/probes/agents/Cargo.toml -- PID [--input]
//!
//! PID is an app with a text field in its front window that you can spare
//! (Notepad, TextEdit, kwrite). Reads its controls, captures and recognizes
//! its window: on the main thread, on a worker, and on two workers at once.
//! `--input` also types and clicks there from the worker, and checks that
//! none of it counts as the user's. Takes about 20 s. Prints times and
//! counts, never what the window says.

use std::time::{Duration, Instant};

use platform::{ax, input, ocr, overlay, screen, watch};

const ROUNDS: usize = 5;

#[derive(Default)]
struct Times {
    controls: Vec<f64>,
    capture: Vec<f64>,
    ocr: Vec<f64>,
    found: (usize, usize),
    failed: Vec<String>,
}

fn ms(since: Instant) -> f64 {
    since.elapsed().as_secs_f64() * 1000.0
}

fn looks(pid: i32) -> Times {
    let mut t = Times::default();
    for _ in 0..ROUNDS {
        let Some(win) = screen::front_window(pid) else {
            t.failed.push("no window".into());
            continue;
        };
        let at = Instant::now();
        t.found.0 = ax::controls_in(pid, win.bounds, 200).list.len();
        t.controls.push(ms(at));
        let at = Instant::now();
        let frame = match screen::capture(&win, 1440) {
            Ok(f) => f,
            Err(e) => {
                t.failed.push(e);
                continue;
            }
        };
        t.capture.push(ms(at));
        let at = Instant::now();
        match screen::jpeg(&frame).and_then(|j| ocr::recognize(&j)) {
            Ok(marks) => t.found.1 = marks.len(),
            Err(e) => t.failed.push(e),
        }
        t.ocr.push(ms(at));
    }
    t
}

fn show(who: &str, t: &Times) {
    let median = |v: &[f64]| {
        let mut v = v.to_vec();
        v.sort_by(f64::total_cmp);
        v.get(v.len() / 2).copied().unwrap_or(f64::NAN)
    };
    println!(
        "{who:<16} controls {:>6.1} ms ({}) · capture {:>6.1} ms · ocr {:>6.1} ms ({} lines) · {} failed {:?}",
        median(&t.controls), t.found.0, median(&t.capture), median(&t.ocr), t.found.1, t.failed.len(), t.failed.first()
    );
}

/// How long a pump of half a second takes, and the processor time it burns.
fn pumped(who: &str) {
    let at = Instant::now();
    let mut turns = 0u32;
    // What a wait does today: pump in slices until the time is up.
    while at.elapsed() < Duration::from_millis(500) && turns < 5_000_000 {
        overlay::pump(0.1);
        turns += 1;
    }
    println!("{who:<16} 0.5 s of pump(0.1): {turns} turns, {:.0} ms (5 turns: it waits; many: a busy loop)", ms(at));
}

/// Whether what `act` does counts as the user's.
fn own(what: &str, act: impl Fn() -> Result<(), String>) {
    // You may touch the mouse meanwhile: three tries.
    for left in (0..3).rev() {
        std::thread::sleep(Duration::from_millis(300));
        let t = watch::now();
        std::thread::sleep(Duration::from_millis(5));
        let done = act();
        std::thread::sleep(Duration::from_millis(200));
        let seen = (watch::user_input_since(t), watch::user_key_since(t), watch::user_click_since(t).is_some(), watch::esc_since(t));
        let clean = seen == (false, false, false, false);
        if clean || left == 0 {
            println!("{what:<16} {done:?} · counted as yours (input, key, click, esc): {seen:?}{}", if clean { "" } else { "  <-- WRONG, unless you moved the mouse" });
            return;
        }
    }
}

fn main() {
    platform::init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let pid: i32 = args.first().and_then(|p| p.parse().ok()).expect("a process ID");
    println!("input watch: {}", watch::start());
    show("main", &looks(pid));
    let one = std::thread::spawn(move || looks(pid)).join();
    show("worker", &one.expect("the worker panicked"));
    let two: Vec<_> = (0..2).map(|_| std::thread::spawn(move || looks(pid))).collect();
    for (i, t) in two.into_iter().enumerate() {
        show(&format!("both at once {}", i + 1), &t.join().expect("a worker panicked"));
    }
    pumped("main");
    std::thread::spawn(|| pumped("worker")).join().unwrap();
    if !args.iter().any(|a| a == "--input") {
        return;
    }
    std::thread::spawn(move || {
        println!("in front: {}", ax::bring_to_front(pid));
        let win = screen::front_window(pid).expect("a window");
        let (x, y) = (win.bounds.x + win.bounds.w / 2.0, win.bounds.y + win.bounds.h / 2.0);
        own("type", || input::type_text(pid, "typed by a worker\n"));
        own("key", || input::key_combo(pid, "end", Duration::ZERO));
        own("esc", || input::key_combo(pid, "esc", Duration::ZERO));
        own("click by app", || input::click(input::Route::Pid(pid), x, y, input::Button::Left, 1));
        let back = input::cursor_location();
        own("global click", || {
            watch::set_borrowing(true);
            let r = input::click(input::Route::Global, x, y, input::Button::Left, 1);
            input::warp(back.0, back.1);
            watch::set_borrowing(false);
            r
        });
        own("scroll", || input::scroll(input::Route::Pid(pid), x, y, -2));
    })
    .join()
    .unwrap();
}
