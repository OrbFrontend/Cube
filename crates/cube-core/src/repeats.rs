//! A model that lost track does the same thing over and over.
//!
//! On screen, every time something changes: one more item in the cart
//! (`too_often`). Steps that did nothing are caught elsewhere (dead spots,
//! `stalled`). The limits are opensky's (2de0e0c, 8a88b24, 101cb0e).
//!
//! With any tool, it makes the same calls in turn (`called`). So does one that
//! waits for something, so only calls with the same results count that follow
//! each other at once: they are stopped, long after the model heard of it. If
//! time passes in between, or the results differ, it only hears of it.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::{Duration, Instant};

use serde_json::Value;

/// The same batch may run this often…
const MOST: usize = 5;
/// …and this often with nothing else in between, where that is plain work:
/// one button (a year ahead in a calendar), or one cell after another.
const MOST_IN_A_ROW: usize = 12;
/// Always-on Cube may do the same thing now and then all day.
const WITHIN: Duration = Duration::from_secs(10 * 60);
/// Points this close (on the 0–1000 grid) are the same place.
const NEAR: f64 = 25.0;

/// The longest circle of calls that is looked for: the same reply again and
/// again, however many calls it makes.
const CIRCLE: usize = cube_llm::MOST_CALLS;
/// Round it this often, the model hears of it…
const HEAR: usize = 5;
/// …and this often, it is stopped. If it may be waiting, or the results
/// differ, it hears of it each time it went round this often.
const STOP: usize = 12;
/// More calls than this aren't kept.
const CALLS: usize = 5_000;
/// A call that took this long, or came this long after the one before (not
/// counting the model's own time), is waiting.
const WAITED: Duration = Duration::from_secs(10);

/// The model goes in circles: how often it went round.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Circles {
    Hear(usize),
    Stop(usize),
    /// The same calls, but it may be waiting, or get on.
    Maybe(usize),
}

/// A call, hashed.
struct Call {
    asked: u64,
    result: u64,
    /// Time passed in it or before it.
    waited: bool,
    /// It was a step on screen, which `too_often` looks after.
    step: bool,
}

/// The smallest circle `calls` end in, of those gone round `times` or more: how
/// many calls it has, and how many went by in it.
fn circle(calls: &[Call], times: usize, same: impl Fn(&Call, &Call) -> bool) -> Option<(usize, usize)> {
    let went = |size: usize| size + (size..calls.len()).rev().take_while(|&i| same(&calls[i], &calls[i - size])).count();
    (1..=CIRCLE).map(|size| (size, went(size))).find(|(size, went)| *went >= times * size)
}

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

#[derive(Default)]
pub(crate) struct Repeats {
    /// The batches that changed something, and in which window.
    batches: Vec<(u32, Vec<Did>, Instant)>,
    /// The calls since the model last heard something new.
    calls: Vec<Call>,
    /// When the last of them was over.
    over: Option<Instant>,
    /// Time passed since then.
    waited: bool,
}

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
        let ran = self.batches.iter().filter(|b| same(b)).count();
        let doing: Vec<&Did> = steps.iter().filter(|s| s.action != "wait").collect();
        let plain = match doing[..] {
            [one] => one.action == "click",
            [typed, key] => typed.action == "type_text" && key.action == "key" && matches!(key.text.to_lowercase().as_str(), "tab" | "down" | "right"),
            _ => false,
        };
        let most = if plain && self.batches.iter().rev().take(ran).all(same) { MOST_IN_A_ROW } else { MOST };
        (ran >= most).then_some(ran)
    }

    pub(crate) fn ran(&mut self, window: u32, steps: Vec<Did>, now: Instant) {
        self.batches.retain(|(_, _, at)| now.saturating_duration_since(*at) < WITHIN);
        if Self::leaves_traces(&steps) {
            self.batches.push((window, steps, now));
        }
    }

    /// The next look begins: time may have passed since the last call.
    pub(crate) fn look(&mut self, now: Instant) {
        self.waited |= self.over.is_some_and(|t| now.saturating_duration_since(t) >= WAITED);
    }

    /// The model set itself a time to look again, or heard something new:
    /// calls from before don't count.
    pub(crate) fn fresh(&mut self) {
        self.calls.clear();
    }

    /// A call that ran for `took`, and what came of it. Some when it closes a
    /// circle once too often. A result that differs in anything counts as
    /// another: "400 of 1000" must not look stuck.
    pub(crate) fn called(&mut self, name: &str, args: &Value, result: impl Hash, took: Duration) -> Option<Circles> {
        self.over = Some(Instant::now());
        let mut args = args.clone();
        if let Some(args) = args.as_object_mut() {
            // Said differently each time, and does nothing.
            args.remove("note");
        }
        let hash = |v: &dyn Fn(&mut DefaultHasher)| {
            let mut h = DefaultHasher::new();
            v(&mut h);
            h.finish()
        };
        if self.calls.len() == CALLS {
            self.calls.clear();
        }
        self.calls.push(Call {
            asked: hash(&|h| (name, args.to_string()).hash(h)),
            result: hash(&|h| result.hash(h)),
            waited: std::mem::take(&mut self.waited) || took >= WAITED,
            step: name == "computer",
        });
        let at_once = self.calls.iter().rposition(|c| c.waited).map_or(0, |i| i + 1);
        if let Some((size, went)) = circle(&self.calls[at_once..], HEAR, |a, b| (a.asked, a.result) == (b.asked, b.result)) {
            match went / size {
                times if times >= STOP => return Some(Circles::Stop(times)),
                HEAR if went % size == 0 => return Some(Circles::Hear(HEAR)),
                _ => {}
            }
        }
        let (size, went) = circle(&self.calls, STOP, |a, b| a.asked == b.asked)?;
        let step = self.calls.iter().rev().take(size).any(|c| c.step);
        (!step && went % (size * STOP) == 0).then_some(Circles::Maybe(went / size))
    }

    /// The user had a say.
    pub(crate) fn clear(&mut self) {
        self.batches.clear();
        self.fresh();
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const AT_ONCE: Duration = Duration::from_millis(20);

    /// What came of `rounds` times these calls, each a command and its result.
    fn circles(r: &mut Repeats, calls: &[(&str, &str)], rounds: usize) -> Vec<(usize, Circles)> {
        let all = calls.iter().cycle().take(calls.len() * rounds).enumerate();
        all.filter_map(|(i, (c, result))| Some((i + 1, r.called("shell", &json!({"command": c, "note": i}), result, AT_ONCE)?))).collect()
    }

    #[test]
    fn the_same_calls_with_the_same_results_are_circles() {
        use Circles::*;
        let six = [("a", ""), ("b", ""), ("c", ""), ("a", ""), ("b", ""), ("d", "")];
        let reply: Vec<String> = (0..cube_llm::MOST_CALLS).map(|i| format!("cat {i}")).collect();
        let reply: Vec<_> = reply.iter().map(|c| (c.as_str(), "")).collect();
        for calls in [&[("ls", "x")][..], &[("ls", "x"), ("cat x", "")], &[("a", ""), ("a", ""), ("b", "")], &six, &reply] {
            let mut r = Repeats::default();
            // Something else before it.
            assert_eq!(circles(&mut r, &[("pwd", "/"), ("id", "z")], 1), []);
            let n = calls.len();
            assert_eq!(circles(&mut r, calls, 12), [(5 * n, Hear(5)), (12 * n, Stop(12))], "{n} calls");
        }
    }

    /// The rounds at which it heard something, of 40 that `call` makes.
    fn heard(mut call: impl FnMut(&mut Repeats, usize) -> Option<Circles>) -> Vec<(usize, Circles)> {
        let mut r = Repeats::default();
        (1..=40).filter_map(|i| Some((i, call(&mut r, i)?))).collect()
    }

    const MAYBE: [(usize, Circles); 3] = [(12, Circles::Maybe(12)), (24, Circles::Maybe(24)), (36, Circles::Maybe(36))];

    #[test]
    fn calls_that_may_get_on_are_never_stopped() {
        let poll = json!({"command": "tail -1 log"});
        assert_eq!(heard(|r, i| r.called("shell", &poll, format!("step {i}/40"), AT_ONCE)), MAYBE);
        assert_eq!(heard(|r, i| r.called("shell", &json!({"command": format!("rm {i}")}), "", AT_ONCE)), []);
        // Another picture each time: `too_often` knows more of steps on screen.
        assert_eq!(heard(|r, i| r.called("computer", &json!({"steps": [{"action": "scroll"}]}), i, AT_ONCE)), []);
        // An edit between two test runs.
        assert_eq!(heard(|r, i| r.called("shell", &json!({"command": format!("edit {i}")}), "", AT_ONCE).or(r.called("shell", &poll, "failed", AT_ONCE))), []);
    }

    #[test]
    fn one_that_waits_is_never_stopped() {
        let poll = json!({"command": "tail -1 log"});
        assert_eq!(heard(|r, _| r.called("shell", &poll, "running", WAITED)), MAYBE, "in the command");
        let between = |r: &mut Repeats, _| {
            r.look(Instant::now() + WAITED);
            r.called("shell", &poll, "running", AT_ONCE)
        };
        assert_eq!(heard(between), MAYBE, "between looks");
        let wakes = |r: &mut Repeats, _| {
            r.fresh();
            r.called("shell", &poll, "running", AT_ONCE)
        };
        assert_eq!(heard(wakes), [], "with a wake");
        // It waited once, then no more.
        let mut r = Repeats::default();
        r.called("shell", &poll, "running", WAITED);
        assert_eq!(circles(&mut r, &[("tail -1 log", "running")], 12).last(), Some(&(12, Circles::Stop(12))));
    }

    #[test]
    fn looking_again_at_once_is_no_wait() {
        let mut r = Repeats::default();
        let mut call = || {
            r.look(Instant::now());
            r.called("shell", &json!({}), "running", AT_ONCE)
        };
        assert_eq!([call(), call(), call(), call(), call()], [None, None, None, None, Some(Circles::Hear(HEAR))]);
    }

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
