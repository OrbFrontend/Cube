//! Selecting text in the TUI by dragging. Cube takes the mouse, so the
//! terminal's own selection is out of reach without a modifier key, and it
//! would take box borders, padding and the text beside a box along. Each box
//! records its text as it is drawn (`TextArea`); a drag selects within the
//! box it starts in, and what is copied has wrapped lines whole again.

use ratatui::buffer::{Buffer, CellWidth};
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_segmentation::UnicodeSegmentation;

/// What was between a row and the one before it, in the text they show.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Join {
    /// A line break.
    Break,
    /// A space, where the text was wrapped.
    Space,
    /// Nothing: a long word or line was split.
    Split,
}

/// One row of text in a box.
#[derive(Clone, Debug)]
pub struct Row {
    pub line: Line<'static>,
    pub join: Join,
    /// Columns at its start that only line it up with the row above.
    pub indent: usize,
}

impl Row {
    /// Put `span` before the text: a label, or blanks that line it up.
    pub fn after(mut self, span: Span<'static>) -> Self {
        if span.content.trim().is_empty() {
            self.indent += span.width();
        }
        self.line.spans.insert(0, span);
        self
    }
    pub fn style(mut self, style: Style) -> Self {
        self.line = self.line.patch_style(style);
        self
    }
}

impl From<Line<'static>> for Row {
    fn from(line: Line<'static>) -> Self {
        Self { line, join: Join::Break, indent: 0 }
    }
}

impl From<(Join, String)> for Row {
    fn from((join, text): (Join, String)) -> Self {
        Self { join, ..Line::from(text).into() }
    }
}

/// Text on screen, a row of it on each row of `area`.
#[derive(Clone, Debug)]
pub struct TextArea {
    pub area: Rect,
    rows: Vec<Row>,
}

impl TextArea {
    pub fn new(area: Rect, rows: &[Row]) -> Self {
        Self { area, rows: rows.iter().take(area.height as usize).cloned().collect() }
    }

    /// The row and column in the text at `p`, which may be outside: above is
    /// the start of the text, below its end.
    fn place(&self, p: Position) -> (usize, usize) {
        if p.y < self.area.y {
            return (0, 0);
        }
        let row = (p.y - self.area.y) as usize;
        if row >= self.rows.len() {
            return (self.rows.len(), 0);
        }
        // Left of the box is before the row's first column, not on it.
        (row, (p.x + 1).saturating_sub(self.area.x) as usize)
    }

    /// The characters from one place to the other, both included: the row,
    /// column and width of each, and its text.
    fn chars(&self, a: Position, b: Position) -> Vec<(usize, usize, usize, &str)> {
        let (a, b) = (self.place(a), self.place(b));
        let (from, to) = (a.min(b), a.max(b));
        let mut out = vec![];
        for (n, row) in self.rows.iter().enumerate().take(to.0 + 1).skip(from.0) {
            let mut end = 0;
            for g in row.line.spans.iter().flat_map(|s| s.content.graphemes(true)) {
                // ratatui draws no control characters; they are still copied.
                let w = if g.contains(char::is_control) { 0 } else { g.cell_width() as usize };
                let start = end;
                end += w;
                // Columns count from 1 here, as in `place`.
                if start >= row.indent && end <= self.area.width as usize && (n, end) >= from && (n, start + 1) <= to {
                    out.push((n, start, w, g));
                }
            }
        }
        out
    }

    /// The text from one place to the other, as it was before wrapping.
    pub fn text(&self, a: Position, b: Position) -> String {
        let mut out = String::new();
        let mut last = None;
        for (n, _, _, g) in self.chars(a, b) {
            // Every row passed since, as empty ones have no characters.
            for row in last.map_or(&[][..], |l| &self.rows[l + 1..=n]) {
                out.push_str(match row.join {
                    Join::Break => "\n",
                    Join::Space => " ",
                    Join::Split => "",
                });
            }
            last = Some(n);
            out.push_str(g);
        }
        out.trim_end().into()
    }

    /// Mark what `text` returns.
    pub fn highlight(&self, a: Position, b: Position, buf: &mut Buffer) {
        let style = Style::new().fg(Color::White).bg(Color::Blue).remove_modifier(Modifier::REVERSED);
        for (n, start, w, _) in self.chars(a, b) {
            let at = Rect { x: self.area.x + start as u16, y: self.area.y + n as u16, width: w as u16, height: 1 };
            buf.set_style(at.intersection(self.area), style);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn at(x: u16, y: u16) -> Position {
        Position::new(x, y)
    }

    fn area(rows: &[(Join, &str)]) -> TextArea {
        let rows: Vec<Row> = rows.iter().map(|&(j, t)| (j, t.to_string()).into()).collect();
        TextArea::new(Rect::new(10, 5, 20, 8), &rows)
    }

    #[test]
    fn wrapped_rows_are_whole_again() {
        let t = area(&[(Join::Break, "pick the"), (Join::Space, "kindest op"), (Join::Split, "tion"), (Join::Break, ""), (Join::Break, "then stop")]);
        assert_eq!(t.text(at(10, 5), at(29, 12)), "pick the kindest option\n\nthen stop");
        assert_eq!(t.text(at(15, 5), at(12, 7)), "the kindest optio");
        assert_eq!(t.text(at(12, 7), at(15, 5)), t.text(at(15, 5), at(12, 7)), "either way round");
        assert_eq!(t.text(at(10, 5), at(10, 5)), "p");
    }

    #[test]
    fn outside_the_box_is_its_nearest_text() {
        let t = area(&[(Join::Break, "one two"), (Join::Break, "three")]);
        assert_eq!(t.text(at(14, 5), at(0, 0)), "one t");
        assert_eq!(t.text(at(14, 5), at(3, 20)), "two\nthree");
        assert_eq!(t.text(at(14, 5), at(0, 6)), "two", "left of a row is before it");
        assert_eq!(t.text(at(25, 5), at(28, 5)), "", "right of the text");
        assert_eq!(t.text(at(12, 9), at(20, 10)), "", "under the text");
    }

    #[test]
    fn what_the_box_cuts_off_stays_out() {
        let t = area(&[(Join::Break, "twenty columns wide, and then more"), (Join::Break, "next")]);
        assert_eq!(t.text(at(10, 5), at(29, 12)), "twenty columns wide,\nnext");
    }

    #[test]
    fn labels_are_text_and_indents_are_not() {
        let rows = [
            Row::from((Join::Break, "a long".to_string())).after(Span::raw("14:02 ")),
            Row::from((Join::Space, "reply".to_string())).after(Span::raw("      ")),
        ];
        let t = TextArea::new(Rect::new(0, 0, 20, 2), &rows);
        assert_eq!(t.text(at(6, 0), at(19, 1)), "a long reply");
        assert_eq!(t.text(at(0, 0), at(19, 1)), "14:02 a long reply");
        let mut buf = Buffer::empty(Rect::new(0, 0, 20, 2));
        t.highlight(at(11, 0), at(7, 1), &mut buf);
        let marked: Vec<_> = buf.area.positions().filter(|&p| buf[p].bg == Color::Blue).collect();
        assert_eq!(marked, [at(11, 0), at(6, 1), at(7, 1)]);
    }

    #[test]
    fn wide_characters_and_tabs() {
        let t = area(&[(Join::Break, "a日本b\tc")]);
        assert_eq!(t.text(at(12, 5), at(13, 5)), "日本", "either half takes it whole");
        assert_eq!(t.text(at(15, 5), at(29, 5)), "b\tc");
    }
}
