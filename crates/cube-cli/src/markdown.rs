//! Markdown as rows of text for the TUI: models write headings, lists and
//! tables whether asked to or not. Line breaks and blank lines stay where the
//! source has them, and what a terminal can't show (HTML, `~~`) stays as
//! written.

use pulldown_cmark::{Alignment, CowStr, Event, LinkType, Options, Parser, Tag, TagEnd};
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};

use crate::select::Row;
use crate::tui::{wrap_hard, wrap_line};

const DIM: Style = Style::new().fg(Color::DarkGray);
const CODE: Style = Style::new().fg(Color::Cyan);

/// Columns between those of a table.
const GAP: usize = 2;
/// A table that would need columns narrower than this isn't drawn as one.
const NARROW: usize = 6;

fn parse(text: &str) -> Parser<'_> {
    Parser::new_ext(text, Options::ENABLE_TABLES)
}

/// `text` laid out in `width` columns: at least one row.
pub fn rows(text: &str, width: usize) -> Vec<Row> {
    let mut page = Page { text, width, ..Page::default() };
    for (event, at) in parse(text).into_offset_iter() {
        page.event(event, at.start);
    }
    page.flush();
    if page.rows.is_empty() {
        // Nothing in it shows, such as a link's definition.
        return wrap_line(&Line::from(text.to_string()), width);
    }
    page.rows
}

/// `text` without its marks, for a line of its own. Lists keep theirs.
pub fn plain(text: &str) -> String {
    let (mut out, mut lists) = (String::new(), vec![]);
    for event in parse(text) {
        match event {
            Event::Start(Tag::List(first)) => lists.push(first),
            Event::Start(Tag::Item) => {
                out.push(' ');
                out += &mark(&mut lists);
            }
            Event::Text(t) | Event::Code(t) | Event::Html(t) | Event::InlineHtml(t) => out += &t,
            Event::End(TagEnd::Emphasis | TagEnd::Strong | TagEnd::Link | TagEnd::Image) => {}
            Event::End(end) => {
                if matches!(end, TagEnd::List(_)) {
                    lists.pop();
                }
                out.push(' ');
            }
            Event::SoftBreak | Event::HardBreak => out.push(' '),
            _ => {}
        }
    }
    if out.trim().is_empty() { text.into() } else { out }
}

/// What the next item of the innermost list starts with.
fn mark(lists: &mut [Option<u64>]) -> String {
    match lists.last_mut() {
        Some(Some(n)) => {
            *n += 1;
            format!("{}. ", *n - 1)
        }
        _ => "• ".into(),
    }
}

/// A list item or quote around the text.
struct Around {
    /// Starts its first row.
    mark: Option<String>,
    /// Starts every other row.
    rest: Span<'static>,
}

#[derive(Default)]
struct Page<'a> {
    text: &'a str,
    width: usize,
    rows: Vec<Row>,
    around: Vec<Around>,
    /// The next number of each list the text is in; None has bullets.
    lists: Vec<Option<u64>>,
    /// The paragraph, heading or cell being read.
    lines: Vec<Line<'static>>,
    styles: Vec<Style>,
    /// Where each open link goes, and its text so far.
    links: Vec<(CowStr<'a>, String)>,
    /// The code or HTML block being read.
    code: Option<String>,
    /// The table being read: its rows of cells, the header first.
    table: Vec<Vec<Vec<Line<'static>>>>,
    align: Vec<Alignment>,
}

impl<'a> Page<'a> {
    fn event(&mut self, event: Event<'a>, at: usize) {
        match event {
            Event::Start(tag) => self.start(tag, at),
            Event::End(tag) => self.end(tag),
            Event::Text(t) | Event::Html(t) => match &mut self.code {
                Some(code) => *code += &t,
                None => self.write(&t, Style::new()),
            },
            Event::Code(t) => self.write(&t, CODE),
            // The only way to break a line in a table's cell.
            Event::InlineHtml(t) if matches!(&*t.to_ascii_lowercase(), "<br>" | "<br/>" | "<br />") => self.new_line(),
            Event::InlineHtml(t) => self.write(&t, Style::new()),
            Event::SoftBreak | Event::HardBreak => self.new_line(),
            Event::Rule => {
                self.block(at);
                self.place(Line::styled("─".repeat(self.room()), DIM).into());
            }
            // Not asked of the parser.
            Event::InlineMath(_) | Event::DisplayMath(_) | Event::FootnoteReference(_) | Event::TaskListMarker(_) => {}
        }
    }

    fn start(&mut self, tag: Tag<'a>, at: usize) {
        match tag {
            Tag::Emphasis => self.style(Style::new().italic()),
            Tag::Strong => self.style(Style::new().bold()),
            Tag::Link { link_type, dest_url, .. } => {
                // One written as its address says where it goes.
                let to = if matches!(link_type, LinkType::Autolink | LinkType::Email) { "".into() } else { dest_url };
                self.links.push((to, String::new()));
            }
            Tag::Image { dest_url, .. } => self.links.push((dest_url, String::new())),
            Tag::TableHead => {
                self.table.push(vec![]);
                self.style(Style::new().bold());
            }
            Tag::TableRow => self.table.push(vec![]),
            Tag::TableCell => {}
            _ => {
                self.block(at);
                match tag {
                    Tag::Heading { .. } => self.style(Style::new().bold().underlined()),
                    Tag::BlockQuote(_) => self.around.push(Around { mark: None, rest: Span::styled("│ ", DIM) }),
                    Tag::CodeBlock(_) | Tag::HtmlBlock => self.code = Some(String::new()),
                    Tag::List(first) => self.lists.push(first),
                    Tag::Item => {
                        let mark = mark(&mut self.lists);
                        let rest = Span::raw(" ".repeat(Span::raw(&mark).width()));
                        self.around.push(Around { mark: Some(mark), rest });
                    }
                    Tag::Table(align) => self.align = align,
                    _ => {}
                }
            }
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Emphasis | TagEnd::Strong => {
                self.styles.pop();
            }
            TagEnd::Link | TagEnd::Image => {
                if let Some((to, said)) = self.links.pop()
                    && !to.is_empty()
                    && *to != *said
                {
                    self.write(&format!(" ({to})"), DIM);
                }
            }
            TagEnd::TableHead => {
                self.styles.pop();
            }
            TagEnd::TableCell => {
                let cell = std::mem::take(&mut self.lines);
                if let Some(row) = self.table.last_mut() {
                    row.push(cell);
                }
            }
            TagEnd::Table => self.draw_table(),
            TagEnd::CodeBlock | TagEnd::HtmlBlock => {
                // A tab has no width on screen.
                let code = self.code.take().unwrap_or_default().replace('\t', "    ");
                for (join, line) in wrap_hard(&code, self.room().saturating_sub(2)) {
                    let row = Row { join, ..Line::from(Span::styled(line, CODE)).into() };
                    self.place(row.after(Span::raw("  ")));
                }
            }
            TagEnd::Heading(_) => {
                self.flush();
                self.styles.pop();
            }
            TagEnd::List(_) => {
                self.lists.pop();
            }
            TagEnd::Item | TagEnd::BlockQuote(_) => {
                self.flush();
                if self.around.last().is_some_and(|a| a.mark.is_some()) {
                    // An empty item.
                    self.place(Line::default().into());
                }
                self.around.pop();
            }
            _ => self.flush(),
        }
    }

    /// Styles add up: bold in a heading keeps the heading's.
    fn style(&mut self, style: Style) {
        self.styles.push(self.styles.last().copied().unwrap_or_default().patch(style));
    }

    fn write(&mut self, text: &str, style: Style) {
        for (_, said) in &mut self.links {
            *said += text;
        }
        let style = self.styles.last().copied().unwrap_or_default().patch(style);
        if self.lines.is_empty() {
            self.lines.push(Line::default());
        }
        self.lines.last_mut().expect("never empty").spans.push(Span::styled(text.to_string(), style));
    }

    fn new_line(&mut self) {
        self.lines.push(Line::default());
    }

    /// Columns left beside what is around the text.
    fn room(&self) -> usize {
        self.width.saturating_sub(self.around.iter().map(|a| a.rest.width()).sum()).max(1)
    }

    /// A block starts `at` this byte: below a blank line if the source has one.
    fn block(&mut self, at: usize) {
        self.flush();
        let before = &self.text[..at];
        let between = &before[before.trim_end_matches(|c: char| c.is_whitespace() || c == '>').len()..];
        // Of a list and its first item, only the list gets one.
        let blank = self.rows.last().is_none_or(|r| r.line.width() == r.indent);
        if !blank && between.matches('\n').count() > 1 {
            self.place(Line::default().into());
        }
    }

    /// Lay out the text read so far.
    fn flush(&mut self) {
        let room = self.room();
        for line in std::mem::take(&mut self.lines) {
            for row in wrap_line(&line, room) {
                self.place(row);
            }
        }
    }

    /// Add a row, after the marks of what is around it.
    fn place(&mut self, mut row: Row) {
        let (mut spans, mut marked) = (vec![], false);
        for a in &mut self.around {
            let mark = a.mark.take();
            marked |= mark.is_some();
            spans.push(mark.map_or_else(|| a.rest.clone(), Span::raw));
        }
        // An item's mark is text to copy, and so is what sets it in.
        row.indent = if marked { 0 } else { row.indent + spans.iter().map(Span::width).sum::<usize>() };
        row.line.spans.splice(0..0, spans);
        self.rows.push(row);
    }

    /// Draw the table read: its columns as wide as their text, or if that
    /// doesn't fit, the widest wrapped.
    fn draw_table(&mut self) {
        let (table, align) = (std::mem::take(&mut self.table), std::mem::take(&mut self.align));
        let room = self.room();
        let fits = room.saturating_sub(GAP * align.len().saturating_sub(1));
        let natural = |c: usize| table.iter().filter_map(|r| r.get(c)).flatten().map(Line::width).max().unwrap_or(0).clamp(1, fits.max(1));
        let mut widths: Vec<usize> = (0..align.len()).map(natural).collect();
        while widths.iter().sum::<usize>() > fits {
            if fits < NARROW * widths.len() {
                // No room for columns: each row is a line of text.
                for row in table {
                    let cells = row.into_iter().map(|cell| cell.into_iter().flat_map(|l| l.spans).collect::<Vec<_>>());
                    let line = Line::from(cells.collect::<Vec<_>>().join(&Span::styled(" · ", DIM)));
                    wrap_line(&line, room).into_iter().for_each(|r| self.place(r));
                }
                return;
            }
            *widths.iter_mut().max().expect("a table has columns") -= 1;
        }
        let table: Vec<Vec<Vec<Row>>> = table
            .into_iter()
            .map(|row| row.into_iter().zip(&widths).map(|(cell, &w)| cell.iter().flat_map(|l| wrap_line(l, w)).collect()).collect())
            .collect();
        let height = |row: &Vec<Vec<Row>>| row.iter().map(Vec::len).max().unwrap_or(0).max(1);
        // Wrapped rows need something between them to tell them apart.
        let apart = table.iter().skip(1).any(|row| height(row) > 1);
        for (n, row) in table.iter().enumerate() {
            if n > 1 && apart {
                self.place(Line::default().into());
            }
            for i in 0..height(row) {
                let (mut line, mut pad) = (Line::default(), 0);
                for ((cell, &width), align) in row.iter().zip(&widths).zip(&align) {
                    let text = cell.get(i).map(|r| &r.line);
                    let free = width.saturating_sub(text.map_or(0, Line::width));
                    let left = match align {
                        Alignment::Right => free,
                        Alignment::Center => free / 2,
                        Alignment::Left | Alignment::None => 0,
                    };
                    line.push_span(" ".repeat(pad + left));
                    line.spans.extend(text.into_iter().flat_map(|t| t.spans.clone()));
                    pad = free - left + GAP;
                }
                self.place(line.into());
            }
            if n == 0 {
                let rules: Vec<String> = widths.iter().map(|&w| "─".repeat(w)).collect();
                self.place(Line::styled(rules.join(&" ".repeat(GAP)), DIM).into());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::layout::{Position, Rect};
    use ratatui::style::Modifier;

    use crate::select::TextArea;

    fn shown(text: &str, width: usize) -> Vec<String> {
        rows(text, width).iter().map(|r| r.line.to_string().trim_end().to_string()).collect()
    }

    /// The style `part` shows in.
    fn style_of(text: &str, part: &str) -> Style {
        let rows = rows(text, 80);
        rows.iter().flat_map(|r| &r.line.spans).find(|s| s.content.contains(part)).unwrap_or_else(|| panic!("{part:?} in {rows:?}")).style
    }

    #[test]
    fn plain_text_stays_as_it_is() {
        let text = "Done: 2 * 3 * 4 = 24, see C:\\Users\\me and *.rs.\nNext line.\n\nAfter a gap, ~~not~~ <b>this</b>.";
        assert_eq!(shown(text, 80), text.lines().collect::<Vec<_>>());
        assert_eq!(shown("", 80), [""]);
        assert_eq!(shown("[a]: https://example.com", 80), ["[a]: https://example.com"], "never nothing");
    }

    #[test]
    fn headings_and_emphasis() {
        assert_eq!(shown("## What *I* found\nIt **works** with `cargo`.", 80), ["What I found", "It works with cargo."]);
        let heading = Modifier::BOLD | Modifier::UNDERLINED;
        assert_eq!(style_of("# Found", "Found").add_modifier, heading);
        assert_eq!(style_of("# What *I* found", "I").add_modifier, heading | Modifier::ITALIC);
        assert_eq!(style_of("# A\nIt **works**", "works").add_modifier, Modifier::BOLD);
        assert_eq!(style_of("# A\nIt **works**", "It").add_modifier, Modifier::empty());
        assert_eq!(style_of("run `ls`", "ls"), CODE);
    }

    #[test]
    fn lists_hang_and_nest() {
        let text = "Found:\n- one two three\n  - deeper\n- **four**\n\n9. nine\n10. ten\n\n    more of ten\n-\n- x";
        let want = ["Found:", "• one two", "  three", "  • deeper", "• four", "", "9. nine", "10. ten", "", "    more of", "    ten", "•", "• x"];
        assert_eq!(shown(text, 11), want);
    }

    #[test]
    fn quotes_code_and_rules() {
        let text = "> one two three\n>\n> four\n\n```sh\nls  -la\n\n\tcd\n```\n---\n<div>\nraw\n</div>";
        assert_eq!(shown(text, 10), ["│ one two", "│ three", "│", "│ four", "", "  ls  -la", "", "      cd", "──────────", "  <div>", "  raw", "  </div>"]);
    }

    #[test]
    fn links_say_where_they_go() {
        assert_eq!(shown("[Docs](https://a.b/c), <https://a.b>, [https://a.b](https://a.b), ![Cube](cube.png)", 99), [
            "Docs (https://a.b/c), https://a.b, https://a.b, Cube (cube.png)"
        ]);
    }

    const TABLE: &str = "Files:\n| Name | Size | What it is |\n|:--|--:|---|\n| `a.txt` | 12 | notes |\n| 日本.md | 3400 | a much longer description of it |\n| b |";

    #[test]
    fn tables_line_up() {
        assert_eq!(shown(TABLE, 80), [
            "Files:",
            "Name     Size  What it is",
            "───────  ────  ───────────────────────────────",
            "a.txt      12  notes",
            "日本.md  3400  a much longer description of it",
            "b",
        ]);
        assert_eq!(style_of(TABLE, "Size").add_modifier, Modifier::BOLD);
        assert_eq!(style_of(TABLE, "a.txt"), CODE);
    }

    #[test]
    fn a_wide_table_wraps_its_widest_column() {
        assert_eq!(shown(TABLE, 32), [
            "Files:",
            "Name     Size  What it is",
            "───────  ────  ─────────────────",
            "a.txt      12  notes",
            "",
            "日本.md  3400  a much longer",
            "               description of it",
            "",
            "b",
        ]);
        assert_eq!(shown("|a|b|\n|-|-|\n|1<br>2|3|", 80), ["a  b", "─  ─", "1  3", "2"]);
        // Too narrow for columns.
        assert_eq!(shown(TABLE, 16)[..4], ["Files:", "Name · Size ·", "What it is", "a.txt · 12 ·"]);
    }

    /// Nothing is wider than its box, whatever its size.
    #[test]
    fn fits_any_width() {
        let text = format!("{TABLE}\n\n> - quoted `code` and [a link](https://example.com/long/address)\n>   1. nested\n\n```\nlong code line\n```\n\n# Heading\n\n---");
        for width in 0..60 {
            for row in rows(&text, width) {
                // Below that, what is around the text alone is too wide.
                assert!(width < 12 || row.line.width() <= width, "{width}: {row:?}");
            }
        }
    }

    #[test]
    fn copies_whole_lines_without_layout() {
        let rows = rows("> quoted words\n\n- one two three\n  - deeper\n\n```\nif x:\n    go\n```", 10);
        let area = Rect::new(0, 0, 10, rows.len() as u16);
        let all = TextArea::new(area, &rows).text(Position::new(0, 0), Position::new(9, area.height));
        assert_eq!(all, "quoted words\n\n• one two three\n  • deeper\n\nif x:\n    go");
    }

    #[test]
    fn one_line_has_no_marks() {
        let one = |t: &str| plain(t).split_whitespace().collect::<Vec<_>>().join(" ");
        assert_eq!(one("## Found\n1. **one**\n2. `two`\n   - in\n\n|a|b|\n|-|-|\n|c|[d](https://e.f)|"), "Found 1. one 2. two • in a b c d");
        assert_eq!(one("---"), "---");
    }
}
