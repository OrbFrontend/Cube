//! A call's arguments while the model still writes them, so that a call that
//! can't work is stopped where that shows (`Doomed`).

use std::ops::Range;

/// Reads JSON as it grows, each byte once.
#[derive(Default)]
pub(crate) struct Written {
    read: usize,
    /// What closes each object and list that is open.
    open: Vec<u8>,
    in_text: bool,
    escaped: bool,
    /// The next text, or the one being read, is a key.
    key: bool,
    /// Where the latest key is.
    named: Range<usize>,
}

impl Written {
    /// Read on in `args`, which has grown. Some if a text among the values
    /// ended since, or one of the arguments themselves began: all up to there,
    /// closed so that it is JSON. For one that only began that is null, as it
    /// is never half of what it will be, and its key comes with it: null can
    /// also be what the model wrote.
    pub(crate) fn read_on<'a>(&mut self, args: &'a str) -> Option<(String, Option<&'a str>)> {
        let mut last = None;
        for (i, b) in args.bytes().enumerate().skip(self.read) {
            match b {
                _ if self.escaped => self.escaped = false,
                b'\\' if self.in_text => self.escaped = true,
                b'"' => {
                    self.in_text = !self.in_text;
                    match (self.key, self.in_text) {
                        (true, true) => self.named = i + 1..i + 1,
                        (true, false) => self.named.end = i,
                        (false, true) if self.open == *b"}" => last = Some((i, self.open.clone(), Some(self.named.clone()))),
                        (false, true) => {}
                        (false, false) => last = Some((i + 1, self.open.clone(), None)),
                    }
                }
                _ if self.in_text => {}
                b'{' | b'[' => {
                    self.open.push(if b == b'{' { b'}' } else { b']' });
                    self.key = b == b'{';
                }
                b'}' | b']' => _ = self.open.pop(),
                b':' => self.key = false,
                b',' => self.key = self.open.last() == Some(&b'}'),
                _ => {}
            }
        }
        self.read = args.len();
        // Whole: nothing is left to save.
        let (end, open, begun) = last.filter(|_| !self.open.is_empty())?;
        let begun = begun.and_then(|key| args.get(key));
        let mut closed = String::with_capacity(end + 4 + open.len());
        closed.push_str(&args[..end]);
        if begun.is_some() {
            closed.push_str("null");
        }
        closed.extend(open.into_iter().rev().map(char::from));
        Some((closed, begun))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_are_read_as_far_as_they_are_sure() {
        let whole = r#"{"all":true,"path":"a\"}\\","replace":[{"old":"é{[,:","with":"x"},{"old":"b"}],"text":"c"}"#;
        let expected = [
            (r#"{"all":true,"path":null}"#, Some("path")),
            (r#"{"all":true,"path":"a\"}\\"}"#, None),
            (r#"{"all":true,"path":"a\"}\\","replace":[{"old":"é{[,:"}]}"#, None),
            (r#"{"all":true,"path":"a\"}\\","replace":[{"old":"é{[,:","with":"x"}]}"#, None),
            (r#"{"all":true,"path":"a\"}\\","replace":[{"old":"é{[,:","with":"x"},{"old":"b"}]}"#, None),
            (r#"{"all":true,"path":"a\"}\\","replace":[{"old":"é{[,:","with":"x"},{"old":"b"}],"text":null}"#, Some("text")),
            (r#"{"all":true,"path":"a\"}\\","replace":[{"old":"é{[,:","with":"x"},{"old":"b"}],"text":"c"}"#, None),
        ];
        let mut w = Written::default();
        let ends = whole.char_indices().map(|(i, c)| i + c.len_utf8());
        let got: Vec<_> = ends.filter_map(|end| w.read_on(&whole[..end])).collect();
        assert_eq!(got.iter().map(|(args, begun)| (args.as_str(), *begun)).collect::<Vec<_>>(), expected);
        // However it is cut into pieces, the latest counts; whole, none does.
        let mut w = Written::default();
        assert_eq!(w.read_on(&whole[..whole.find("x\"").unwrap()]), Some((expected[2].0.into(), None)));
        assert_eq!(w.read_on(whole), None);
    }

    /// Null that the model wrote is no text that began.
    #[test]
    fn null_in_full_is_told_from_a_text_that_began() {
        assert_eq!(Written::default().read_on(r#"{"text":null,"path":"a""#), Some((r#"{"text":null,"path":"a"}"#.into(), None)));
        assert_eq!(Written::default().read_on(r#"{"path":"a","text":""#), Some((r#"{"path":"a","text":null}"#.into(), Some("text"))));
    }
}
