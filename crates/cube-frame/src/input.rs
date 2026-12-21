//! Input vocabulary shared by the platform layers.

use std::thread::sleep;
use std::time::{Duration, Instant};

/// How long a shortcut's key stays down at least. Games check which keys are
/// down once a frame (33 ms at 30 fps): a key let go sooner can fall between
/// two checks, and moving needs it seen down.
pub const TAP: Duration = Duration::from_millis(40);

/// Wait `hold` with a key down, in short naps, and stop early once `stop`
/// is true (you pressed a key, or cancelled Cube): your keys would combine
/// with the held one.
pub fn keep_down(hold: Duration, stop: impl Fn() -> bool) {
    let end = Instant::now() + hold;
    loop {
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() || stop() {
            return;
        }
        sleep(left.min(Duration::from_millis(10)));
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Button {
    Left,
    Right,
}

/// Where events go: one process without moving your pointer (tier 2:
/// macOS posts to the pid, Windows posts window messages, Wayland has no
/// equivalent), or the whole system (tier 3).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Route {
    Pid(i32),
    Global,
}

/// Up to six steps, at least one whole unit each (a pixel or a wheel notch).
/// Only the last step carries a partial unit.
pub fn scroll_steps(total: i64, unit: i64) -> Vec<i32> {
    if total == 0 {
        return vec![];
    }
    let amount = total.abs().max(unit);
    let whole = amount / unit;
    let n = whole.min(6);
    (0..n).map(|i| {
        let units = whole / n + i64::from(i < whole % n);
        let tail = if i == n - 1 { amount % unit } else { 0 };
        ((units * unit + tail) * total.signum()) as i32
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keep_down_waits_the_hold_or_stops_early() {
        let t = Instant::now();
        keep_down(Duration::from_millis(60), || false);
        assert!(t.elapsed() >= Duration::from_millis(60));
        let t = Instant::now();
        keep_down(Duration::from_secs(5), || true);
        assert!(t.elapsed() < Duration::from_secs(1));
        let checks = std::cell::Cell::new(0);
        let t = Instant::now();
        keep_down(Duration::from_secs(5), || {
            checks.set(checks.get() + 1);
            checks.get() > 3
        });
        assert!(t.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn pixel_steps_keep_the_total() {
        for dy in [i32::MIN, -100, -5, -1, 0, 1, 6, 100, i32::MAX] {
            let total = -i64::from(dy);
            let steps = scroll_steps(total, 1);
            assert_eq!(steps.len(), total.abs().min(6) as usize);
            assert!(steps.iter().all(|s| s.signum() == total.signum() as i32));
            assert_eq!(steps.into_iter().map(i64::from).sum::<i64>(), total);
        }
    }

    #[test]
    fn wheel_steps_keep_whole_notches() {
        assert!(scroll_steps(0, 120).is_empty());
        for sign in [-1, 1] {
            for amount in [1, 119, 120, 121, 240, 550, 720, 1441, 1900] {
                let steps = scroll_steps(sign * amount, 120);
                assert!((1..=6).contains(&steps.len()));
                assert!(steps.iter().all(|&s| i64::from(s) * sign >= 120));
                assert!(steps[..steps.len() - 1].iter().all(|s| s % 120 == 0));
                assert_eq!(steps.into_iter().map(i64::from).sum::<i64>(), sign * amount.max(120));
            }
        }
    }
}
