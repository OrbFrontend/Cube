//! Who has the computer: one pointer, one keyboard, one window in front.
//!
//! `Desk` says whose *turn* it is within this Cube. A turn covers many looks
//! and batches: agents that alternate batch by batch act on screenshots the
//! others have just made stale (lab 79). The main agent takes it whenever it
//! acts. Its subagents stand in line. It only keeps the books: it does no
//! I/O and is given the time. Everyone asks it again before each batch.
//!
//! `Acting` is the lock for one batch, which several Cubes share.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use crate::clock;

/// How long an agent keeps the computer while others wait for it.
const SHARE: Duration = Duration::from_secs(180);
/// How long the main agent keeps it after it last acted.
const MAIN_KEEPS: Duration = Duration::from_secs(60);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Who {
    Main,
    Agent(String),
}

impl std::fmt::Display for Who {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Self::Main => write!(f, "the main agent"),
            Self::Agent(name) => write!(f, "agent {name}"),
        }
    }
}

/// Someone who has the computer, or waits for it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Claim {
    pub(crate) who: Who,
    pub(crate) why: String,
    pub(crate) since: Instant,
    /// The same as the clock showed it.
    pub(crate) at: String,
}

impl Claim {
    fn new(who: Who, why: &str, now: Instant) -> Self {
        Self { who, why: why.split_whitespace().collect::<Vec<_>>().join(" "), since: now, at: clock::time(clock::now_ms()) }
    }

    /// "agent mail-search (reading the invoice list, since 14:05:01)".
    fn says(&self) -> String {
        if self.why.is_empty() { format!("{} (since {})", self.who, self.at) } else { format!("{} ({}, since {})", self.who, self.why, self.at) }
    }
}

/// What `ask` answers.
#[derive(Debug, PartialEq)]
pub(crate) enum Turn {
    Yours,
    /// Who has it, why and since when, and the place in line.
    Waits(String),
}

#[derive(Default)]
pub(crate) struct Desk {
    holder: Option<Claim>,
    /// Counts up each time someone gets it: an agent whose turn is another
    /// than the one it looked in has to look again.
    turns: u64,
    line: VecDeque<Claim>,
    /// The main agent is deciding on a screenshot, which another's turn
    /// would make stale.
    pub(crate) deciding: bool,
    /// You wrote, and the main agent hasn't read it: it may need the computer.
    pub(crate) unread: bool,
    /// You are at the mouse or keyboard: an agent that gets the computer now
    /// would raise its window over yours.
    pub(crate) busy: bool,
    /// When the main agent last acted.
    acted: Option<Instant>,
    /// Who lost it before giving it back, and why.
    lost: Vec<(Who, String)>,
}

impl Desk {
    pub(crate) fn holder(&self) -> Option<&Claim> {
        self.holder.as_ref()
    }

    pub(crate) fn line(&self) -> impl Iterator<Item = &Claim> {
        self.line.iter()
    }

    /// The subagent that has it.
    pub(crate) fn agent(&self) -> Option<&Claim> {
        self.holder.as_ref().filter(|c| c.who != Who::Main)
    }

    /// Which turn `who` has now. None: it isn't theirs. What they saw in
    /// another turn is out of date.
    pub(crate) fn turn_of(&self, who: &Who) -> Option<u64> {
        self.holder.as_ref().is_some_and(|c| c.who == *who).then_some(self.turns)
    }

    fn hand_to(&mut self, claim: Claim, now: Instant) {
        self.turns += 1;
        self.lost.retain(|(who, _)| *who != claim.who);
        self.holder = Some(Claim { since: now, at: clock::time(clock::now_ms()), ..claim });
    }

    /// An agent wants it: it gets it if it's free, else joins the line, or
    /// stays where it was in it.
    pub(crate) fn ask(&mut self, who: &Who, why: &str, now: Instant) -> Turn {
        if self.turn_of(who).is_none() {
            let claim = Claim::new(who.clone(), why, now);
            match self.line.iter_mut().find(|c| c.who == *who) {
                Some(c) if !claim.why.is_empty() => c.why = claim.why,
                Some(_) => {}
                None => self.line.push_back(claim),
            }
        }
        self.pass_on(now);
        match self.turn_of(who) {
            Some(_) => Turn::Yours,
            None => Turn::Waits(self.describe(who)),
        }
    }

    /// The main agent acts: it has it from now. An agent that had it is told
    /// why, and is first in line to get it back.
    pub(crate) fn take(&mut self, why: &str, now: Instant) {
        self.acted = Some(now);
        if self.turn_of(&Who::Main).is_some() {
            return;
        }
        let claim = Claim::new(Who::Main, why, now);
        if let Some(had) = self.holder.take() {
            let reason = if claim.why.is_empty() { String::new() } else { format!(": {}", claim.why) };
            self.lost.push((had.who.clone(), format!("The main agent took the computer at {}{reason}. You are first in line to get it back.", claim.at)));
            self.line.push_front(had);
        }
        self.hand_to(claim, now);
    }

    /// The main agent goes on acting: its minute starts again.
    pub(crate) fn acts(&mut self, now: Instant) {
        self.acted = Some(now);
    }

    /// `who` is done with it, or no longer waits for it.
    pub(crate) fn give(&mut self, who: &Who, now: Instant) {
        self.line.retain(|c| c.who != *who);
        self.lost.retain(|(w, _)| w != who);
        if self.turn_of(who).is_some() {
            self.holder = None;
        }
        self.pass_on(now);
    }

    /// What time brings: the main agent hasn't acted for a while, or others
    /// have waited long enough. Then whoever is next gets it.
    pub(crate) fn pass_on(&mut self, now: Instant) {
        let first = self.line.iter().map(|c| c.since).min();
        match (&self.holder, first) {
            (Some(c), _) if c.who == Who::Main => {
                // While it decides or has to read you, it keeps it anyway.
                if !self.deciding && !self.unread && self.acted.is_none_or(|t| now.saturating_duration_since(t) >= MAIN_KEEPS) {
                    self.holder = None;
                }
            }
            (Some(c), Some(first)) if now.saturating_duration_since(first.max(c.since)) >= SHARE => {
                let had = self.holder.take().expect("just matched");
                self.lost.push((had.who.clone(), format!("You had the computer for a while and others waited over {} minutes for it, so it went to the next one. You are last in line to get it back.", SHARE.as_secs() / 60)));
                self.line.push_back(Claim { since: now, ..had });
            }
            _ => {}
        }
        if self.holder.is_none() && !self.deciding && !self.unread && !self.busy
            && let Some(next) = self.line.pop_front()
        {
            self.hand_to(next, now);
        }
    }

    /// How `who` lost it, once.
    pub(crate) fn told_lost(&mut self, who: &Who) -> Option<String> {
        let i = self.lost.iter().position(|(w, _)| w == who)?;
        Some(self.lost.remove(i).1)
    }

    /// Who has it, for `who`, and their place in line.
    pub(crate) fn describe(&self, who: &Who) -> String {
        let has = match &self.holder {
            Some(c) if c.who == *who => "You have the computer.".into(),
            Some(c) => format!("The computer is in use by {}.", c.says()),
            None if self.unread => "The computer is free, but the user has just written and the main agent answers first.".into(),
            None if self.deciding => "The computer is free, but the main agent is deciding what to do on it.".into(),
            None if self.busy => "The user is at the computer: nobody gets it until they pause.".into(),
            None => "The computer is free.".into(),
        };
        match self.line.iter().position(|c| c.who == *who) {
            Some(0) => format!("{has} You are first in line."),
            Some(n) => format!("{has} You are number {} in line.", n + 1),
            None => has,
        }
    }

    /// For the one who has it: who waits, and why.
    pub(crate) fn waiting(&self) -> Option<String> {
        let all: Vec<String> = self.line.iter().map(Claim::says).collect();
        (!all.is_empty()).then(|| all.join(", "))
    }
}

/// The mouse and keyboard for one batch: several Cubes share them, and act
/// one at a time. Beside the lock lies who has it and why, for the others.
pub(crate) struct Acting {
    /// None if this machine can't lock files: Cube acts all the same.
    lock: Option<crate::config::Locked>,
}

impl Acting {
    /// Longer than most batches take.
    const WITHIN: Duration = Duration::from_secs(30);

    /// Err if another has them all that time, or `go_on` ends the wait: who
    /// that is, for the model.
    pub(crate) fn take(who: &Who, why: &str, go_on: impl Fn() -> bool) -> Result<Self, String> {
        let (since, dir) = (Instant::now(), crate::config::dir());
        loop {
            if let Ok(lock) = crate::config::take_desk(&dir) {
                if lock.is_some() {
                    crate::config::note_acting(&dir, &match who { Who::Main => String::new(), Who::Agent(name) => name.clone() }, why);
                }
                return Ok(Self { lock });
            }
            if since.elapsed() >= Self::WITHIN || !go_on() {
                return Err(crate::config::who_acts(&dir));
            }
            platform::overlay::pump(0.1);
        }
    }
}

impl Drop for Acting {
    fn drop(&mut self) {
        // While it is still locked: afterwards it could be another's.
        if self.lock.is_some() {
            crate::config::forget_acting(&crate::config::dir());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(name: &str) -> Who {
        Who::Agent(name.into())
    }

    fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    fn waits(turn: Turn) -> String {
        match turn {
            Turn::Waits(says) => says,
            Turn::Yours => panic!("it has the computer"),
        }
    }

    fn has(d: &Desk) -> Option<Who> {
        d.holder().map(|c| c.who.clone())
    }

    #[test]
    fn the_line_keeps_its_order() {
        let (a, b, c) = (agent("a"), agent("b"), agent("c"));
        let mut d = Desk::default();
        let t = Instant::now();
        assert_eq!(d.ask(&a, "reading  the\nlist", t), Turn::Yours);
        assert_eq!(d.ask(&a, "again", t), Turn::Yours, "asking for what you have is no new turn");
        let turn = d.turn_of(&a).unwrap();
        let says = waits(d.ask(&b, "prices", t + secs(1)));
        assert!(says.starts_with("The computer is in use by agent a (reading the list, since ") && says.ends_with(" You are first in line."), "{says}");
        let says = waits(d.ask(&c, "", t + secs(2)));
        assert!(says.ends_with(" You are number 2 in line."), "{says}");
        assert_eq!(d.ask(&b, "", t + secs(3)), Turn::Waits(d.describe(&b)), "still first");
        assert!(d.waiting().unwrap().starts_with("agent b (prices, since "));
        assert_eq!((d.turn_of(&a), d.turn_of(&b)), (Some(turn), None));
        d.give(&a, t + secs(4));
        assert_eq!(has(&d), Some(b.clone()));
        assert_eq!(d.turn_of(&a), None);
        // One that stops waiting leaves the line.
        d.ask(&a, "", t + secs(5));
        d.give(&c, t + secs(5));
        d.give(&b, t + secs(6));
        assert_eq!(has(&d), Some(a.clone()));
        assert!(d.turn_of(&a).is_some_and(|t| t != turn), "another turn: it has to look again");
        d.give(&a, t + secs(7));
        assert_eq!((has(&d), d.waiting()), (None, None));
    }

    /// The main agent takes it from an agent, which is told why and gets it
    /// back before those who waited longer.
    #[test]
    fn the_main_agent_takes_over_and_gives_back() {
        let (a, b) = (agent("a"), agent("b"));
        let mut d = Desk::default();
        let t = Instant::now();
        d.ask(&a, "list", t);
        d.ask(&b, "prices", t);
        d.take("you asked for a song", t + secs(1));
        assert_eq!(has(&d), Some(Who::Main));
        let lost = d.told_lost(&a).unwrap();
        assert!(lost.starts_with("The main agent took the computer at ") && lost.contains(": you asked for a song.") && lost.contains("first in line"), "{lost}");
        assert_eq!(d.told_lost(&a), None, "told once");
        assert!(d.describe(&a).ends_with("You are first in line."));
        // It keeps it while it acts, a minute after, and while it has you to read.
        d.acts(t + secs(30));
        d.pass_on(t + secs(80));
        assert_eq!(has(&d), Some(Who::Main));
        d.unread = true;
        d.pass_on(t + secs(100));
        assert_eq!(has(&d), Some(Who::Main));
        d.unread = false;
        d.pass_on(t + secs(100));
        assert_eq!(has(&d), Some(a.clone()));
        // Or until it says it is done.
        d.take("", t + secs(101));
        d.give(&Who::Main, t + secs(102));
        assert_eq!(has(&d), Some(a));
    }

    #[test]
    fn nobody_gets_it_while_the_main_agent_decides_or_has_you_to_read() {
        let a = agent("a");
        let mut d = Desk::default();
        let t = Instant::now();
        d.deciding = true;
        let says = waits(d.ask(&a, "", t));
        assert!(says.contains("deciding"), "{says}");
        d.unread = true;
        d.deciding = false;
        d.pass_on(t);
        assert!(has(&d).is_none() && d.describe(&a).contains("just written"));
        d.unread = false;
        d.pass_on(t);
        assert_eq!(has(&d), Some(a.clone()));
        // Neither takes it from an agent that has it: only acting does.
        (d.deciding, d.unread) = (true, true);
        d.pass_on(t + secs(1000));
        assert_eq!(has(&d), Some(a));
    }

    /// You are at the keyboard: whoever has it goes on, but no new one gets it.
    #[test]
    fn nobody_gets_it_while_you_use_the_computer() {
        let (a, b) = (agent("a"), agent("b"));
        let mut d = Desk { busy: true, ..Desk::default() };
        let t = Instant::now();
        let says = waits(d.ask(&a, "", t));
        assert!(says.starts_with("The user is at the computer") && says.ends_with("You are first in line."), "{says}");
        d.busy = false;
        d.pass_on(t);
        assert_eq!(has(&d), Some(a.clone()));
        d.busy = true;
        d.ask(&b, "", t);
        assert_eq!(has(&d), Some(a.clone()));
        d.give(&a, t);
        assert_eq!(has(&d), None);
        // The main agent goes by its own rules.
        d.take("", t);
        assert_eq!(has(&d), Some(Who::Main));
    }

    /// Three minutes, counted from when both it had it and others waited.
    #[test]
    fn others_waiting_long_enough_get_it() {
        let (a, b) = (agent("a"), agent("b"));
        let mut d = Desk::default();
        let t = Instant::now();
        d.ask(&a, "", t);
        d.pass_on(t + secs(1000));
        assert_eq!(has(&d), Some(a.clone()), "nobody waits");
        d.ask(&b, "", t + secs(1000));
        d.pass_on(t + secs(1179));
        assert_eq!(has(&d), Some(a.clone()));
        d.pass_on(t + secs(1180));
        assert_eq!(has(&d), Some(b.clone()));
        assert!(d.told_lost(&a).unwrap().contains("last in line"));
        // Now b's three minutes begin.
        d.pass_on(t + secs(1359));
        assert_eq!(has(&d), Some(b));
        d.pass_on(t + secs(1360));
        assert_eq!(has(&d), Some(a));
    }
}
