//! What a command prints, held in bounded memory as it arrives: its start and
//! its end. What falls between is only counted, so a command that prints
//! without end (`yes`: 1.6 GB in 2 s) can't fill Cube's memory.

use std::collections::VecDeque;

/// Kept of each end. Far more than a model is shown, so progress bars and
/// PowerShell's CLIXML are turned into text before the final cut.
const KEEP: usize = 128 * 1024;

/// Left out of a file after a gap: longer than any private key.
const EDGE: usize = 16 * 1024;

#[derive(Debug, Default)]
pub struct Output {
    head: Vec<u8>,
    tail: VecDeque<u8>,
    dropped: usize,
}

/// An `Output` as text. All of it is in `head` unless bytes were dropped,
/// which were between `head` and `tail`.
#[derive(Debug, Default, PartialEq)]
pub struct Text {
    pub head: String,
    pub tail: String,
    pub dropped: usize,
}

impl Output {
    pub fn push(&mut self, bytes: &[u8]) {
        let (head, tail) = bytes.split_at(bytes.len().min(KEEP - self.head.len()));
        self.head.extend_from_slice(head);
        self.tail.extend(tail);
        let over = self.tail.len().saturating_sub(KEEP);
        self.tail.drain(..over);
        self.dropped += over;
    }

    pub fn into_text(self) -> Text {
        let Self { mut head, tail, dropped } = self;
        let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
        let tail = Vec::from(tail);
        if dropped > 0 {
            return Text { head: text(&head), tail: text(&tail), dropped };
        }
        head.extend(tail);
        Text { head: text(&head), ..Text::default() }
    }
}

impl Text {
    /// Its length, the dropped bytes included.
    pub fn len(&self) -> usize {
        self.head.len() + self.dropped + self.tail.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Both ends through `f`.
    pub fn map(self, mut f: impl FnMut(&str) -> String) -> Self {
        Self { head: f(&self.head), tail: f(&self.tail), dropped: self.dropped }
    }

    /// All that was held, for a file. After a gap the tail starts `EDGE` bytes
    /// late: a private key whose BEGIN line fell in the gap can't be
    /// recognized, and its body would be there to read.
    pub fn held(&self) -> String {
        if self.dropped == 0 {
            return format!("{}{}", self.head, self.tail);
        }
        let tail = &self.tail[self.tail.ceil_char_boundary(EDGE.min(self.tail.len()))..];
        let gap = self.len() - self.head.len() - tail.len();
        format!("{}\n[… {gap} bytes not kept …]\n{tail}", self.head)
    }

    /// Within `limit` bytes: the start, a line saying how much is missing, and
    /// the end. The end gets two thirds, since the last error is in the tail of
    /// a long output more often (66%) than the first is in its head (33%,
    /// oppi's count over leaderboard runs).
    /// `rest` tells the model how to read what is missing.
    pub fn cut(&self, limit: usize, rest: &str) -> String {
        if self.len() <= limit {
            return format!("{}{}", self.head, self.tail);
        }
        let end = if self.dropped > 0 { &self.tail } else { &self.head };
        let (a, b) = (first(&self.head, limit / 3), last(end, limit - limit / 3));
        let gap = self.len() - a.len() - b.len();
        let br = if a.is_empty() || a.ends_with('\n') { "" } else { "\n" };
        format!("{a}{br}[… {gap} bytes cut here. {rest} …]\n{b}")
    }
}

/// At most `max` bytes from the start, to the end of a line if one is near.
fn first(s: &str, max: usize) -> &str {
    let s = &s[..s.floor_char_boundary(max)];
    match s.rfind('\n') {
        Some(i) if i >= max / 2 => &s[..=i],
        _ => s,
    }
}

/// At most `max` bytes from the end, from the start of a line if one is near.
fn last(s: &str, max: usize) -> &str {
    let s = &s[s.ceil_char_boundary(s.len().saturating_sub(max))..];
    match s.find('\n') {
        Some(i) if i < max / 2 => &s[i + 1..],
        _ => s,
    }
}

/// What a terminal would still show of each line: a progress bar redraws
/// itself after a `\r`, and only its last state counts.
pub fn settle_lines(s: &str) -> String {
    if !s.contains('\r') {
        return s.to_string();
    }
    let lines: Vec<&str> = s.split('\n').map(|l| l.rsplit('\r').find(|p| !p.is_empty()).unwrap_or("")).collect();
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(s: &str) -> Text {
        let mut o = Output::default();
        o.push(s.as_bytes());
        o.into_text()
    }

    #[test]
    fn memory_stays_bounded_and_every_byte_is_counted() {
        let mut o = Output::default();
        o.push(b"first\n");
        for _ in 0..100 {
            o.push(&[b'y'; 16384]);
        }
        o.push(b"\nlast");
        assert!(o.head.len() == KEEP && o.tail.len() == KEEP);
        let t = o.into_text();
        assert_eq!(t.len(), 6 + 100 * 16384 + 5);
        let cut = t.cut(300, "");
        assert!(cut.starts_with("first\n") && cut.ends_with("last") && cut.contains("bytes cut here"), "{cut}");
        let held = t.held();
        assert!(held.starts_with("first\n") && held.ends_with("\nlast") && held.contains("bytes not kept"));
        assert!(held.len() < 2 * KEEP - EDGE + 100, "the edge of the gap is left out");
    }

    #[test]
    fn output_that_fits_is_whole_across_the_two_buffers() {
        let s = "é".repeat(KEEP - 1);
        let t = text(&s);
        assert_eq!((t.dropped, t.tail.as_str()), (0, ""));
        assert!(t.head == s, "a character split between head and tail is put back together");
        assert_eq!(text("short\n").cut(300, ""), "short\n");
    }

    #[test]
    fn a_cut_keeps_whole_lines_of_both_ends_and_says_what_is_missing() {
        let s: String = (1..=2000).map(|i| format!("line {i}\n")).collect();
        let cut = text(&s).cut(600, "");
        let (a, rest) = cut.split_once("[… ").unwrap();
        let (gap, b) = rest.split_once(" …]\n").unwrap();
        assert!(a.starts_with("line 1\n") && a.ends_with('\n'), "{a}");
        assert!(b.starts_with("line ") && b.ends_with("line 2000\n"), "{b}");
        assert!(b.len() > a.len() && a.len() + b.len() <= 600);
        let gap: usize = gap.split(' ').next().unwrap().parse().unwrap();
        assert_eq!(a.len() + gap + b.len(), s.len());
        // One endless line of wide characters: cut inside it, between characters.
        let cut = text(&"語".repeat(5000)).cut(100, "");
        assert!(cut.starts_with('語') && cut.ends_with('語') && !cut.contains('\u{fffd}'), "{cut}");
    }

    #[test]
    fn progress_bars_keep_their_last_state() {
        assert_eq!(settle_lines("a\r\nb\r\n"), "a\nb\n");
        assert_eq!(settle_lines("\r1%\r50%\r100%\ndone\n"), "100%\ndone\n");
        assert_eq!(settle_lines("100%\r"), "100%");
    }
}
