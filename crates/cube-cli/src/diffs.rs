//! What changed in files, drawn: under an `edits` entry, and in `/diff`.

use cube_core::ambient::{Entry, Kind, Shared};
use cube_core::diff::{Changed, Edits, FileDiff, by_file, counts};
use cube_core::files::from_here;
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use crate::select::Row;
use crate::tui::{DIM, wrap_hard};

/// Rows of a diff in a log, under an entry that isn't open.
const IN_A_LOG: usize = 40;

/// Whether Cube sees which files a command changes.
const FOLLOWS: bool = cfg!(target_os = "linux");
const HERE: &str = if cfg!(target_os = "macos") { "macOS" } else { "Windows" };

/// The lines of one file: added green, removed red. A line wraps under itself.
fn text_rows(d: &FileDiff, width: usize) -> Vec<Row> {
    let mut rows = vec![];
    for line in d.text.lines() {
        let style = match line.as_bytes().first() {
            Some(b'+') => Style::new().green(),
            Some(b'-') => Style::new().red(),
            Some(b'@' | b'\\') => DIM,
            _ => Style::new(),
        };
        if style == DIM {
            rows.extend(wrap_hard(line, width).into_iter().map(|r| Row::from(r).style(DIM)));
            continue;
        }
        let (sign, text) = line.split_at(line.len().min(1));
        // The terminal has no tabs: drawn as they are, they take no room.
        let mut wrapped = wrap_hard(&text.replace('\t', "    "), width.saturating_sub(1));
        if wrapped.is_empty() {
            wrapped = vec![(crate::select::Join::Break, String::new())];
        }
        for (n, row) in wrapped.into_iter().enumerate() {
            let mark = if n == 0 { sign.to_string() } else { " ".into() };
            rows.push(Row::from(row).style(style).after(Span::styled(mark, style)));
        }
    }
    if !d.text.is_empty() && let Some(left) = d.left_out() {
        rows.push(dim(format!("… {left}")));
    }
    rows
}

fn dim(text: String) -> Row {
    Line::styled(text, DIM).into()
}

/// A line that names a file, `more` in gray after it.
fn heading(path: &str, lines: Option<(usize, usize)>, more: &[String], width: usize) -> Vec<Row> {
    let mut spans = vec![Span::styled(from_here(path), Style::new().bold())];
    if let Some((added, removed)) = lines {
        let sides = [((added, 0), Style::new().green()), ((0, removed), Style::new().red())];
        let shown = sides.into_iter().filter(|(n, _)| *n != (0, 0)).enumerate();
        spans.extend(shown.map(|(i, (n, style))| Span::styled(format!("{}{}", if i == 0 { "  " } else { " " }, counts(n)), style)));
    }
    spans.extend(more.iter().filter(|m| !m.is_empty()).map(|m| Span::styled(format!("  {m}"), DIM)));
    let line = Line::from(spans);
    if line.width() <= width {
        return vec![line.into()];
    }
    // Rarely: without its colors, but whole.
    let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
    wrap_hard(&text, width).into_iter().map(|r| Row::from(r).style(Style::new().bold())).collect()
}

fn why(d: &FileDiff) -> String {
    if d.text.is_empty() { d.left_out().unwrap_or_default() } else { String::new() }
}

/// What the entry of one command or call opens to. Its line names a lone file.
pub fn entry_rows(edits: &Edits, width: usize) -> Vec<Row> {
    let alone = edits.files.len() == 1 && edits.more == 0;
    let mut rows = vec![];
    for d in &edits.files {
        if !alone {
            let what = if d.what.label() == "changed" { String::new() } else { d.what.label().into() };
            rows.extend(heading(&d.path, d.lines, &[what, why(d)], width));
        } else if d.text.is_empty() {
            rows.push(dim(capitalized(&why(d))));
        }
        rows.extend(text_rows(d, width));
    }
    rows.extend((edits.more > 0).then(|| dim(more_files(edits.more))));
    rows
}

fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

fn more_files(n: usize) -> String {
    if n == 1 { "1 more file".into() } else { format!("{n} more files") }
}

/// The same under an entry that isn't open, cut where it would fill the log.
pub fn log_rows(edits: &Edits, width: usize) -> Vec<Row> {
    let mut rows = entry_rows(edits, width);
    let left = rows.len().saturating_sub(IN_A_LOG);
    if left > 1 {
        rows.truncate(IN_A_LOG);
        rows.push(dim(format!("… {left} more lines. /diff shows them.")));
    }
    rows
}

/// The same as text, to copy.
pub fn text(edits: &Edits) -> String {
    let one = |d: &FileDiff| {
        let head: Vec<String> = [from_here(&d.path), d.counts(), why(d)].into_iter().filter(|s| !s.is_empty()).collect();
        let left = d.left_out().filter(|_| !d.text.is_empty()).map(|l| format!("… {l}\n")).unwrap_or_default();
        format!("{}\n{}{left}", head.join("  "), d.text)
    };
    edits.files.iter().map(one).chain((edits.more > 0).then(|| more_files(edits.more) + "\n")).collect()
}

/// When a change was made, and by which agent.
type Made = (String, Option<String>);

/// The screen `/diff` opens: every file changed in this session.
pub struct Changes {
    edits: Vec<Entry>,
    /// The number the next entry of the log gets: what is new from there on.
    next: u64,
    /// The files, and their rows at a width.
    pub files: Vec<Changed<Made>>,
    rows: (usize, Vec<Row>),
}

impl Changes {
    pub fn new((edits, next): (Vec<Entry>, u64)) -> Self {
        let mut c = Self { edits, next, files: vec![], rows: Default::default() };
        c.sort();
        c
    }

    /// Something was changed, though it may have been put back.
    pub fn any(&self) -> bool {
        !self.edits.is_empty()
    }

    fn sort(&mut self) {
        let made = |e: &Entry| (e.clock.clone(), e.agent.clone());
        let all = self.edits.iter().flat_map(|e| e.diff.iter().flat_map(|d| &d.files).map(move |d| (made(e), d.clone())));
        self.files = by_file(all);
        self.rows = Default::default();
    }

    /// Take in what was changed since.
    pub fn update(&mut self, s: &Shared) {
        let new: Vec<Entry> = s.entries_from(self.next).map(|(_, e)| e).filter(|e| e.kind == Kind::Edit && e.diff.is_some() && !e.restored).cloned().collect();
        self.next = s.log_end();
        if !new.is_empty() {
            self.edits.extend(new);
            self.sort();
        }
    }

    /// "3 files", "+20 −4".
    pub fn facts(&self) -> Vec<String> {
        let n = self.files.len();
        let lines = self.files.iter().filter_map(Changed::lines).fold((0, 0), |a, l| (a.0 + l.0, a.1 + l.1));
        [if n == 1 { "1 file".into() } else { format!("{n} files") }, counts(lines)].into_iter().filter(|f| !f.is_empty()).collect()
    }

    pub fn rows(&mut self, width: usize) -> &[Row] {
        if self.rows.0 != width || self.rows.1.is_empty() {
            self.rows = (width, self.draw(width));
        }
        &self.rows.1
    }

    fn draw(&self, width: usize) -> Vec<Row> {
        let mut rows = vec![];
        for f in &self.files {
            let what = f.what().label();
            let by = |(clock, agent): &Made| format!("{clock}{}", agent.as_ref().map(|a| format!(" by {a}")).unwrap_or_default());
            let alone = f.changes.len() == 1;
            let (made, d) = &f.changes[0];
            let more = if alone { vec![what.into(), by(made), why(d)] } else { vec![what.into(), format!("{} changes", f.changes.len())] };
            rows.extend(heading(&f.path, f.lines(), &more, width));
            for (made, d) in &f.changes {
                if !alone {
                    let line = [by(made), d.counts(), why(d)].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("  ");
                    rows.push(dim(line));
                }
                rows.extend(text_rows(d, width));
            }
            rows.push(Line::default().into());
        }
        let more: usize = self.edits.iter().filter_map(|e| e.diff.as_ref()).map(|d| d.more).sum();
        rows.extend((more > 0).then(|| dim(format!("{} changed, too many to list.", more_files(more)))));
        rows.extend((!FOLLOWS).then(|| dim(format!("Only what Cube changed with its edit tool is here. It can’t see which files shell commands change on {HERE}."))));
        while rows.last().is_some_and(|r| r.line.width() == 0) {
            rows.pop();
        }
        rows
    }
}

/// Why there is nothing to show.
pub fn nothing(c: &Changes) -> String {
    if c.any() {
        "Nothing to show. What changed in this session was put back.".into()
    } else if FOLLOWS {
        "Cube hasn’t changed any project files in this session".into()
    } else {
        format!("Cube hasn’t changed any files with its edit tool in this session. It can’t see which files shell commands change on {HERE}.")
    }
}

/// An approval's lines, with the change of a file or skill in color.
pub fn approval_rows(question: &str, width: usize) -> Vec<Row> {
    let first = question.lines().next().unwrap_or("");
    let head = if ["Change this file?", "Create this file?", "Change this skill?", "Create this skill?"].iter().any(|q| first.ends_with(q)) { question.split_once("\n\n").map(|(head, _)| head.lines().count() + 1) } else { None };
    let color = |n: usize, line: &str| match (head, line.as_bytes().first()) {
        (Some(h), Some(b'+')) if n > h => Style::new().green(),
        (Some(h), Some(b'-')) if n > h => Style::new().red(),
        _ => Style::new(),
    };
    let lines = question.lines().enumerate();
    lines.flat_map(|(n, l)| {
        let shown = if head.is_some_and(|h| n > h) { l.replace('\t', "    ") } else { l.into() };
        let mut rows = wrap_hard(&shown, width);
        if rows.is_empty() {
            rows = wrap_hard("\n", width);
        }
        rows.into_iter().map(move |r| Row::from(r).style(color(n, l)))
    }).collect()
}
