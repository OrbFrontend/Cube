//! A model that lost track does the same thing over and over, and every time
//! something changes: one more item in the cart. Steps that did nothing are
//! caught elsewhere (dead spots, `stalled`). The limits are opensky's
//! (2de0e0c, 8a88b24, 101cb0e).

use std::time::{Duration, Instant};

/// The same batch may run this often…
const MOST: usize = 5;
/// …and this often with nothing else in between, where that is plain work:
/// one button (a year ahead in a calendar), or one cell after another.
const MOST_IN_A_ROW: usize = 12;
/// Always-on Cube may do the same thing now and then all day.
const WITHIN: Duration = Duration::from_secs(10 * 60);
/// Points this close (on the 0–1000 grid) are the same place.
const NEAR: f64 = 25.0;

/// One step, as far as doing it again counts.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Did {
    pub action: String,
    /// What was typed or pressed, or the name of what was clicked: another
    /// name in the same place is another row of a list.
    pub text: String,
    pub at: Option<(f64, f64)>,
    pub to: Option<(f64, f64)>,
    pub dy: Option<i64>,
}

impl Did {
    fn same(&self, other: &Self) -> bool {
        let near = |a: Option<(f64, f64)>, b: Option<(f64, f64)>| match (a, b) {
            (Some(a), Some(b)) => (a.0 - b.0).abs() <= NEAR && (a.1 - b.1).abs() <= NEAR,
            (a, b) => a == b,
        };
        self.action == other.action && self.text == other.text && self.dy == other.dy && near(self.at, other.at) && near(self.to, other.to)
    }
}

/// The batches that changed something, and in which window.
#[derive(Default)]
pub(crate) struct Repeats(Vec<(u32, Vec<Did>, Instant)>);

impl Repeats {
    /// Scrolling or waiting on is no sign of trouble.
    fn leaves_traces(steps: &[Did]) -> bool {
        steps.iter().any(|s| matches!(s.action.as_str(), "click" | "double_click" | "right_click" | "drag" | "type_text" | "menu"))
    }

    /// How often this batch ran, once that is as often as it may.
    pub(crate) fn too_often(&self, window: u32, steps: &[Did], now: Instant) -> Option<usize> {
        if !Self::leaves_traces(steps) {
            return None;
        }
        let same = |(w, before, at): &(u32, Vec<Did>, Instant)| {
            *w == window && now.saturating_duration_since(*at) < WITHIN && before.len() == steps.len() && before.iter().zip(steps).all(|(a, b)| a.same(b))
        };
        let ran = self.0.iter().filter(|b| same(b)).count();
        let doing: Vec<&Did> = steps.iter().filter(|s| s.action != "wait").collect();
        let plain = match doing[..] {
            [one] => one.action == "click",
            [typed, key] => typed.action == "type_text" && key.action == "key" && matches!(key.text.to_lowercase().as_str(), "tab" | "down" | "right"),
            _ => false,
        };
        let most = if plain && self.0.iter().rev().take(ran).all(same) { MOST_IN_A_ROW } else { MOST };
        (ran >= most).then_some(ran)
    }

    pub(crate) fn ran(&mut self, window: u32, steps: Vec<Did>, now: Instant) {
        self.0.retain(|(_, _, at)| now.saturating_duration_since(*at) < WITHIN);
        if Self::leaves_traces(&steps) {
            self.0.push((window, steps, now));
        }
    }

    /// The user had a say.
    pub(crate) fn clear(&mut self) {
        self.0.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn click(text: &str, x: f64) -> Did {
        Did { action: "click".into(), text: text.into(), at: Some((x, 500.0)), ..Did::default() }
    }

    fn step(action: &str, text: &str) -> Did {
        Did { action: action.into(), text: text.into(), ..Did::default() }
    }

    /// How often `steps` may run, with `between` after each.
    fn runs(steps: &[Did], between: &[Did]) -> usize {
        let (mut r, now) = (Repeats::default(), Instant::now());
        let mut n = 0;
        while r.too_often(1, steps, now).is_none() {
            r.ran(1, steps.to_vec(), now);
            r.ran(1, between.to_vec(), now);
            n += 1;
        }
        n
    }

    #[test]
    fn the_same_steps_run_only_so_often() {
        let add = [click("Search", 100.0), step("type_text", "milk"), click("Add", 900.0)];
        assert_eq!(runs(&add, &[]), 5);
        assert_eq!(runs(&[click("Next month", 900.0)], &[]), 12);
        assert_eq!(runs(&[click("Skip", 900.0), step("wait", "")], &[]), 12);
        assert_eq!(runs(&[click("Add", 900.0)], &[click("Back", 10.0)]), 5, "something in between");
        assert_eq!(runs(&[step("type_text", "0"), step("key", "Tab")], &[]), 12);
        assert_eq!(runs(&[step("type_text", "hi"), step("key", "return")], &[]), 5);
    }

    #[test]
    fn moving_along_is_fine() {
        let (mut r, now) = (Repeats::default(), Instant::now());
        for i in 0..40 {
            for steps in [vec![step("scroll", "")], vec![click(&format!("Mail {i}"), 300.0), click("Archive", 800.0)]] {
                assert_eq!(r.too_often(1, &steps, now), None);
                r.ran(1, steps, now);
            }
        }
    }

    #[test]
    fn nearly_the_same_place_counts_but_not_another_window_or_long_ago() {
        let (mut r, start) = (Repeats::default(), Instant::now());
        let at = |x| [click("", x), click("", 700.0)];
        (0..5).for_each(|i| r.ran(1, at(300.0 + i as f64).to_vec(), start));
        assert_eq!(r.too_often(1, &at(310.0), start), Some(5));
        assert_eq!(r.too_often(1, &at(400.0), start), None);
        assert_eq!(r.too_often(2, &at(310.0), start), None);
        assert_eq!(r.too_often(1, &at(310.0), start + WITHIN), None);
        r.clear();
        assert_eq!(r.too_often(1, &at(310.0), start), None);
    }
}
