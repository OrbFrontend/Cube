//! Replies that go in circles: some models, local ones above all, write the
//! same passage again and again until a limit ends them. What the model thinks
//! and says is watched closely. Arguments may repeat for good reason, as a file
//! full of zeros does, so there it takes far more: some models never stop
//! writing blanks between two of them.

use std::collections::{HashMap, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};

/// The same block this often in a row, at the end of what was written…
const COPIES: usize = 4;
/// …and that much text in all, in characters. In 610 tool calls and 149 source
/// files the longest repeat was 72.
const LEAST: usize = 2_000;
/// What is looked at: room for blocks of up to 4,000 characters.
const TAIL: usize = 16_000;
/// Characters between two checks.
const EVERY: usize = 500;

/// The same in other words. Normal thinking comes back to things too, so this
/// is only logged, to learn how well it tells them apart: of the last
/// `WINDOW` phrases, `PHRASE` words each, nine in ten were there `BEFORE`.
const PHRASE: usize = 6;
const WINDOW: usize = 300;
const BEFORE: u32 = 3;

#[derive(Default)]
pub(crate) struct Circles {
    said: Tail,
    arguments: Tail,
    reworded: Reworded,
}

/// The end of a text that is still being written.
#[derive(Default)]
struct Tail {
    text: Vec<char>,
    unchecked: usize,
}

impl Tail {
    /// Whether it now ends in repeats, at least `least` characters of them.
    fn add(&mut self, piece: &str, least: usize) -> bool {
        let before = self.text.len();
        self.text.extend(piece.chars());
        self.unchecked += self.text.len() - before;
        if self.unchecked < EVERY {
            return false;
        }
        self.unchecked = 0;
        self.text.drain(..self.text.len().saturating_sub(TAIL));
        repeats(&self.text, least)
    }
}

impl Circles {
    /// Take in what the model wrote next. True: it goes in circles.
    pub(crate) fn add(&mut self, piece: &str) -> bool {
        if self.reworded.add(piece) {
            eprintln!("The model's reply may be going in circles in other words, {} words in. Only noted: it goes on.", self.reworded.words);
        }
        self.said.add(piece, LEAST)
    }

    /// The same for a call's arguments: nothing but repeats, as far back as
    /// is looked at.
    pub(crate) fn add_arguments(&mut self, piece: &str) -> bool {
        self.arguments.add(piece, TAIL)
    }

    /// The reply came to its end: whether the note about it was right.
    pub(crate) fn ended(&self) {
        if let Some(at) = self.reworded.noted {
            eprintln!("The reply noted for going in circles ended by itself, {} words later.", self.reworded.words - at);
        }
    }
}

/// Whether `text` ends in the same block `COPIES` times or more, which come to
/// `least` characters.
fn repeats(text: &[char], least: usize) -> bool {
    let n = text.len();
    if n < least {
        return false;
    }
    // The Z-function of the text read backwards: how far it matches itself
    // `p` characters on.
    let at = |i: usize| text[n - 1 - i];
    let (mut z, mut left, mut right) = (vec![0; n], 0, 0);
    for p in 1..n {
        let mut same = if p < right { z[p - left].min(right - p) } else { 0 };
        while p + same < n && at(same) == at(p + same) {
            same += 1;
        }
        z[p] = same;
        if p + same > right {
            (left, right) = (p, p + same);
        }
        if p + same >= least.max(COPIES * p) {
            return true;
        }
    }
    false
}

#[derive(Default)]
struct Reworded {
    word: String,
    words: usize,
    /// The last words, hashed.
    phrase: VecDeque<u64>,
    seen: HashMap<u64, u32>,
    /// Whether each of the last phrases was old.
    old: VecDeque<bool>,
    noted: Option<usize>,
}

fn hash(v: impl Hash) -> u64 {
    let mut h = DefaultHasher::new();
    v.hash(&mut h);
    h.finish()
}

impl Reworded {
    /// True once: when it first looks like circles.
    fn add(&mut self, piece: &str) -> bool {
        let mut found = false;
        for c in piece.chars() {
            if c.is_alphanumeric() {
                self.word.extend(c.to_lowercase());
            } else if !self.word.is_empty() {
                let word = hash(std::mem::take(&mut self.word));
                found |= self.next(word);
            }
        }
        found
    }

    fn next(&mut self, word: u64) -> bool {
        self.words += 1;
        self.phrase.push_back(word);
        if self.phrase.len() > PHRASE {
            self.phrase.pop_front();
        }
        if self.phrase.len() < PHRASE || self.noted.is_some() {
            return false;
        }
        let times = self.seen.entry(hash(&self.phrase)).or_default();
        self.old.push_back(*times >= BEFORE);
        *times += 1;
        if self.old.len() > WINDOW {
            self.old.pop_front();
        }
        if self.old.len() < WINDOW || self.old.iter().filter(|o| **o).count() * 10 < WINDOW * 9 {
            return false;
        }
        self.noted = Some(self.words);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Text that says something new in every line.
    fn thoughts(lines: std::ops::Range<usize>) -> String {
        lines.map(|i| format!("Row {i} holds {} and its total is {}, so I check cell {} next. ", hash(i) % 9973, hash(i + 7) % 99_991, hash(i * 3) % 677)).collect()
    }

    /// The characters taken in until `add` found it, in small pieces.
    fn found_by(add: fn(&mut Circles, &str) -> bool, text: &str) -> Option<usize> {
        let (mut c, chars) = (Circles::default(), text.chars().collect::<Vec<_>>());
        chars.chunks(7).position(|p| add(&mut c, &p.iter().collect::<String>())).map(|i| (i + 1) * 7)
    }

    fn found(text: &str) -> Option<usize> {
        found_by(Circles::add, text)
    }

    #[test]
    fn a_passage_over_and_over_is_found() {
        let start = thoughts(0..40);
        for block in ["Wait, let me check the button again. ", "嗯，我再看一下。", "\n", &thoughts(100..105), &thoughts(100..140)] {
            let size = block.chars().count();
            let at = found(&(start.clone() + &block.repeat(40_000 / size))).unwrap_or_else(|| panic!("{size} characters"));
            let looped = at - start.chars().count();
            assert!(looped + size >= LEAST && looped <= LEAST.max(COPIES * size) + EVERY + 7, "{size} characters: after {looped}");
        }
    }

    #[test]
    fn thinking_that_gets_on_is_not() {
        assert_eq!(found(&thoughts(0..2_000)), None);
        // Three drafts of the same thing, a table's rule, a list that counts.
        assert_eq!(found(&(thoughts(0..60).repeat(3) + &thoughts(200..230))), None);
        assert_eq!(found(&format!("{}{}", "-".repeat(1_500), thoughts(0..50))), None);
        assert_eq!(found(&(0..3_000).map(|i| format!("Step {i}: still loading. ")).collect::<String>()), None);
    }

    #[test]
    fn arguments_may_repeat_far_longer() {
        let found = |text: &str| found_by(Circles::add_arguments, text).is_some();
        assert!(!found(&format!("{{\"command\": \"{}", "0, ".repeat(5_000))));
        assert!(found(&format!("{{\"command\": \"ls\",{}", "\n".repeat(20_000))));
    }

    #[test]
    fn the_same_in_other_words_is_only_noted() {
        let said = ["Maybe the button is hidden behind the dialog on the left side. ", "Let me look at the list of windows again to be sure. ", "The user asked for the second file and not for the first one. "];
        // Its order never settles into a block.
        let text: String = (0..400).map(|i| said[hash(i) as usize % 3]).collect();
        assert_eq!(found(&text), None);
        let noted = |text: &str| {
            let mut r = Reworded::default();
            r.add(text);
            r.noted
        };
        assert!(noted(&text).is_some());
        assert_eq!(noted(&thoughts(0..2_000)), None);
        assert_eq!(noted(&thoughts(0..60).repeat(3)), None);
    }
}
