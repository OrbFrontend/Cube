//! What a reply sounds like: models write Markdown, and a voice would read
//! out its asterisks and pipes. Only words that are in the text are said, as
//! it can be in any language; what the layout says to the eye becomes pauses.

use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};

/// The words of `text`: a sentence for each heading, list item and table row.
pub fn words(text: &str) -> String {
    let mut out = String::new();
    // The next number of each list the text is in; None has bullets.
    let mut lists: Vec<Option<u64>> = vec![];
    let (mut names, mut row, mut first) = (vec![], vec![], true);
    let mut cell = 0;
    for event in Parser::new_ext(text, Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH) {
        match event {
            Event::Text(t) | Event::Code(t) => out += &t,
            Event::SoftBreak | Event::HardBreak => out.push('\n'),
            Event::InlineHtml(t) if t.to_ascii_lowercase().starts_with("<br") => out.push('\n'),
            Event::InlineHtml(t) if t.starts_with("</") || t.starts_with("<!") => {}
            // More often a name in brackets, as in "press <Save>", than HTML.
            Event::Html(t) | Event::InlineHtml(t) => out += &t.replace(['<', '>'], " "),
            Event::Start(Tag::Item) => {
                // You may be asked to pick a number.
                if let Some(Some(n)) = lists.last_mut() {
                    out += &format!("{n}. ");
                    *n += 1;
                }
            }
            Event::Start(Tag::TableCell) => cell = out.len(),
            Event::End(TagEnd::TableCell) => row.push(out.split_off(cell)),
            Event::End(TagEnd::TableHead) => (names, first) = (std::mem::take(&mut row), true),
            Event::End(TagEnd::TableRow) => {
                out += &table_row(&names, &std::mem::take(&mut row), first);
                first = false;
                stop(&mut out);
            }
            Event::Start(tag @ (Tag::List(_) | Tag::BlockQuote(_) | Tag::CodeBlock(_) | Tag::HtmlBlock | Tag::Heading { .. } | Tag::Table(_))) => {
                stop(&mut out);
                if let Tag::List(from) = tag {
                    lists.push(from);
                }
            }
            Event::End(end @ (TagEnd::Paragraph | TagEnd::Heading(_) | TagEnd::Item | TagEnd::List(_) | TagEnd::CodeBlock | TagEnd::HtmlBlock)) => {
                stop(&mut out);
                if matches!(end, TagEnd::List(_)) {
                    lists.pop();
                }
            }
            _ => {}
        }
    }
    out.trim().into()
}

/// A table's row as you would read it to someone: "beta, Result: failed, Why:
/// the disk filled up". The first row names every column; later ones start
/// with what they are about, and with one more column that needs no name.
fn table_row(names: &[String], row: &[String], first: bool) -> String {
    let tidy = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ").trim_end_matches(['.', ',', ';', ':']).to_string();
    let mut said = vec![];
    for (n, cell) in row.iter().enumerate() {
        let cell = tidy(cell);
        // Nothing there, or a dash that says so.
        if cell.chars().all(|c| matches!(c, '-' | '–' | '—')) {
            continue;
        }
        let name = names.get(n).map(|n| tidy(n)).filter(|name| !name.is_empty() && (first || (n > 0 && names.len() > 2)));
        said.push(name.map_or(cell.clone(), |name| format!("{name}: {cell}")));
    }
    said.join(", ")
}

/// End a sentence, so that the voice pauses.
fn stop(out: &mut String) {
    out.truncate(out.trim_end().len());
    let last = out.trim_end_matches(['"', '\'', '”', '’', '»', ')', ']']).chars().last();
    if last.is_some_and(|c| !".!?:;,…。！？：；，、".contains(c)) {
        out.push('.');
    }
    if !out.is_empty() {
        out.push('\n');
    }
}
