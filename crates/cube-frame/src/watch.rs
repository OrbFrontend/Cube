//! What a platform's input watcher saw of the user, and the questions Cube
//! asks about it. The watcher (an event tap, hooks, XInput2) leaves out
//! Cube's own events and reports the rest here. Times are unix ms, 0 for never.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::time::{SystemTime, UNIX_EPOCH};

static LAST_CANCEL_MS: AtomicU64 = AtomicU64::new(0);
static BORROWING: AtomicBool = AtomicBool::new(false);
static LAST_INPUT_MS: AtomicU64 = AtomicU64::new(0);
static LAST_KEY_MS: AtomicU64 = AtomicU64::new(0);
static LAST_ESC_MS: AtomicU64 = AtomicU64::new(0);
/// The last click, and its global point (f64 bits).
static LAST_CLICK_MS: AtomicU64 = AtomicU64::new(0);
static LAST_CLICK_X: AtomicU64 = AtomicU64::new(0);
static LAST_CLICK_Y: AtomicU64 = AtomicU64::new(0);
/// The pause modifier went down at, for the double tap.
static PAUSE_DOWN_MS: AtomicU64 = AtomicU64::new(0);
static PAUSE_TAPS: AtomicU64 = AtomicU64::new(0);

const DOUBLE_TAP_MS: u64 = 400;

/// Unix millis: the clock of every `*_since` query.
pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

// ---- what the watcher reports --------------------------------------------------

/// The user's input at `ms`, of any kind.
pub fn saw_input(ms: u64) {
    LAST_INPUT_MS.store(ms, Relaxed);
}

/// A key (not a modifier alone). Esc cancels.
pub fn saw_key(esc: bool) {
    let t = now();
    if esc {
        LAST_CANCEL_MS.store(t, Relaxed);
        LAST_ESC_MS.store(t, Relaxed);
    }
    LAST_KEY_MS.store(t, Relaxed);
    saw_input(t);
}

/// A click at a global point (NaN: unknown).
pub fn saw_click(x: f64, y: f64) {
    let t = now();
    LAST_CLICK_X.store(x.to_bits(), Relaxed);
    LAST_CLICK_Y.store(y.to_bits(), Relaxed);
    LAST_CLICK_MS.store(t, Relaxed);
    saw_input(t);
}

/// The pause modifier went down: two taps close together, with no key or
/// click between them, are the pause gesture.
pub fn saw_pause_modifier() {
    let t = now();
    let prev = PAUSE_DOWN_MS.swap(t, Relaxed);
    let clean = LAST_KEY_MS.load(Relaxed) < prev && LAST_CLICK_MS.load(Relaxed) < prev;
    if prev > 0 && t.saturating_sub(prev) <= DOUBLE_TAP_MS && clean {
        PAUSE_TAPS.fetch_add(1, Relaxed);
        PAUSE_DOWN_MS.store(0, Relaxed);
    }
}

/// A pause shortcut of the desktop's, which also stops a task.
pub fn saw_pause_shortcut() {
    PAUSE_TAPS.fetch_add(1, Relaxed);
    LAST_CANCEL_MS.store(now(), Relaxed);
}

// ---- what Cube asks ------------------------------------------------------------

/// Esc (or the pause shortcut) was pressed since the run started. It stays so:
/// only for a task, which that ends. Always-on Cube goes on, and what it does
/// next asks `cancelled_since`.
pub fn cancelled() -> bool {
    LAST_CANCEL_MS.load(Relaxed) > 0
}

/// The same after `since_ms`.
pub fn cancelled_since(since_ms: u64) -> bool {
    LAST_CANCEL_MS.load(Relaxed) > since_ms
}

/// Bracket Cube's own borrowed-cursor actions so they don't count as the user's.
pub fn set_borrowing(on: bool) {
    BORROWING.store(on, Relaxed);
}

/// Mark a cursor warp as ours, returning the previous borrow state.
pub fn begin_warp() -> bool {
    BORROWING.swap(true, Relaxed)
}

pub fn borrowing() -> bool {
    BORROWING.load(Relaxed)
}

/// The user's last input (0: none seen).
pub fn last_input_ms() -> u64 {
    LAST_INPUT_MS.load(Relaxed)
}

/// Did the user touch mouse/keyboard after `since_ms`?
pub fn user_input_since(since_ms: u64) -> bool {
    last_input_ms() > since_ms
}

/// Last user click after `since_ms`, as a global point.
pub fn user_click_since(since_ms: u64) -> Option<(f64, f64)> {
    let at = || (f64::from_bits(LAST_CLICK_X.load(Relaxed)), f64::from_bits(LAST_CLICK_Y.load(Relaxed)));
    (LAST_CLICK_MS.load(Relaxed) > since_ms).then(at)
}

/// Did the user press a key after `since_ms`?
pub fn user_key_since(since_ms: u64) -> bool {
    LAST_KEY_MS.load(Relaxed) > since_ms
}

/// Was Esc pressed after `since_ms`?
pub fn esc_since(since_ms: u64) -> bool {
    LAST_ESC_MS.load(Relaxed) > since_ms
}

/// How many times the user made the pause gesture.
pub fn pause_taps() -> u64 {
    PAUSE_TAPS.load(Relaxed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::keep_down;
    use std::time::{Duration, Instant};

    /// Always-on Cube goes on after an Esc: only one pressed during a hold ends it.
    #[test]
    fn an_esc_ends_the_hold_it_came_in_and_no_later_one() {
        let hold = |during: fn()| {
            let (since, start) = (now(), Instant::now());
            std::thread::sleep(Duration::from_millis(5));
            during();
            keep_down(Duration::from_millis(200), || user_key_since(since) || cancelled_since(since));
            start.elapsed() >= Duration::from_millis(200)
        };
        for cancel in [|| saw_key(true), saw_pause_shortcut] {
            assert!(!hold(cancel));
            std::thread::sleep(Duration::from_millis(5));
            assert!(hold(|| {}) && cancelled(), "a task still sees it");
        }
    }
}
