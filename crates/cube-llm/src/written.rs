//! A call's arguments while the model still writes them, so that a call that
//! can't work is stopped where that shows (`Doomed`).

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
}

impl Written {
    /// Read on in `args`, which has grown. Some if a text among the values
    /// began or ended since: all up to there, closed so that it is JSON. A text
    /// that only began is null, never half of what it will be.
    pub(crate) fn read_on(&mut self, args: &str) -> Option<String> {
        let mut last = None;
        for (i, b) in args.bytes().enumerate().skip(self.read) {
            match b {
                _ if self.escaped => self.escaped = false,
                b'\\' if self.in_text => self.escaped = true,
                b'"' => {
                    self.in_text = !self.in_text;
                    if !self.key {
                        last = Some(if self.in_text { (i, "null", self.open.clone()) } else { (i + 1, "", self.open.clone()) });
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
        let (end, null, open) = last.filter(|_| !self.open.is_empty())?;
        Some(args[..end].chars().chain(null.chars()).chain(open.iter().rev().map(|b| *b as char)).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_are_read_as_far_as_they_are_sure() {
        let whole = r#"{"all":true,"path":"a\"}\\","replace":[{"old":"é{[,:","with":"x"},{"old":"b"}]}"#;
        let expected = [
            r#"{"all":true,"path":null}"#,
            r#"{"all":true,"path":"a\"}\\"}"#,
            r#"{"all":true,"path":"a\"}\\","replace":[{"old":null}]}"#,
            r#"{"all":true,"path":"a\"}\\","replace":[{"old":"é{[,:"}]}"#,
            r#"{"all":true,"path":"a\"}\\","replace":[{"old":"é{[,:","with":null}]}"#,
            r#"{"all":true,"path":"a\"}\\","replace":[{"old":"é{[,:","with":"x"}]}"#,
            r#"{"all":true,"path":"a\"}\\","replace":[{"old":"é{[,:","with":"x"},{"old":null}]}"#,
            r#"{"all":true,"path":"a\"}\\","replace":[{"old":"é{[,:","with":"x"},{"old":"b"}]}"#,
        ];
        let mut w = Written::default();
        let ends = whole.char_indices().map(|(i, c)| i + c.len_utf8());
        assert_eq!(ends.filter_map(|end| w.read_on(&whole[..end])).collect::<Vec<_>>(), expected);
        // However it is cut into pieces, the latest counts; whole, none does.
        let mut w = Written::default();
        assert_eq!(w.read_on(&whole[..whole.find("x\"").unwrap()]).as_deref(), Some(expected[4]));
        assert_eq!(w.read_on(whole), None);
    }
}
