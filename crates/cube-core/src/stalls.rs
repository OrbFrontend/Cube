//! Agents that wait and get nowhere: for each other's files, for an answer,
//! for a lock (lab 93). Whoever such an agent works for hears of it, and
//! decides. Nothing is stopped here: a slow download looks the same.
//!
//! What is counted is time in commands that use next to no CPU (`Ready::quiet`)
//! and time spent on waiting for an answer, since the agent last changed a file
//! or read a message. What it hears is made up from this as it is read: an
//! agent that got on meanwhile isn't in it, and nothing old ever reaches a
//! conversation.

use std::collections::VecDeque;
use std::time::Duration;

/// How long an agent waits before whoever it works for hears of it. Again at
/// twice that, and so on.
pub(crate) const STALLED: Duration = Duration::from_secs(180);
/// The waits that are named.
const NAMED: usize = 3;

/// How long an agent has waited, and in what.
#[derive(Default)]
pub(crate) struct Waits {
    time: Duration,
    /// When it is told of next. Zero: at the limit.
    next: Duration,
    /// Told of, and not heard yet.
    due: bool,
    /// The last of them, and how long each took.
    last: VecDeque<(String, Duration)>,
}

impl Waits {
    /// It waited `time` more, in `what`. True once it is to be told of.
    pub(crate) fn add(&mut self, what: &str, time: Duration, limit: Duration) -> bool {
        if time.is_zero() {
            return false;
        }
        self.time += time;
        match self.last.back_mut() {
            Some((was, t)) if was == what => *t += time,
            _ => self.last.push_back((what.into(), time)),
        }
        if self.last.len() > NAMED {
            self.last.pop_front();
        }
        if self.time < self.next.max(limit) {
            return false;
        }
        self.next = self.time.max(limit) * 2;
        self.due = true;
        true
    }

    /// Whether it is named beside one that is due. Two that wait for each other
    /// get there one after the other: they are to be in one note, not in two.
    pub(crate) fn stuck(&self, limit: Duration) -> bool {
        self.time * 2 >= limit
    }

    pub(crate) fn due(&self) -> bool {
        self.due
    }

    /// It is told of now, whether it was due or not.
    pub(crate) fn told(&mut self, limit: Duration) {
        self.due = false;
        self.next = self.next.max(self.time.max(limit) * 2);
    }

    pub(crate) fn time(&self) -> String {
        said(self.time)
    }

    /// In what it waited last.
    pub(crate) fn last(&self) -> String {
        self.last.iter().map(|(what, t)| format!("{what} ({})", said(*t))).collect::<Vec<_>>().join("; ")
    }
}

fn said(t: Duration) -> String {
    match t.as_secs() {
        s @ 0..120 => format!("{s} s"),
        s => format!("{} min", s / 60),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_is_told_of_less_and_less_often() {
        let (mut w, limit) = (Waits::default(), Duration::from_secs(10));
        let told: Vec<_> = (1..=100).filter(|_| w.add("x", Duration::from_secs(1), limit)).collect();
        assert_eq!(told, [10, 20, 40, 80]);
        assert!(w.due());
        w.told(limit);
        assert!(!w.due());
        // Named beside another: its own time to be told of is the next one.
        let mut w = Waits::default();
        assert!(!w.stuck(limit) && !w.add("x", Duration::from_secs(9), limit) && w.stuck(limit));
        w.told(limit);
        assert!(!w.add("x", Duration::from_secs(9), limit) && w.add("x", Duration::from_secs(9), limit));
        // One long wait is one, however far past the limit.
        let mut w = Waits::default();
        assert!(w.add("x", limit * 50, limit) && !w.add("x", limit, limit));
    }

    #[test]
    fn the_last_waits_are_named_once_each() {
        let (mut w, limit) = (Waits::default(), Duration::from_secs(1000));
        for what in ["a", "b", "b", "c", "d"] {
            w.add(what, Duration::from_secs(5), limit);
        }
        w.add("nothing", Duration::ZERO, limit);
        assert_eq!(w.last(), "b (10 s); c (5 s); d (5 s)");
    }
}
