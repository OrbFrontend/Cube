//! Pastes in the Windows console. Other terminals hand over a paste as one
//! event (bracketed paste). The Windows console has no such event in the mode
//! the TUI reads it in, and types a paste instead, a key per character: a line
//! break would send the message, a tab open settings, a "y" approve a request.
//! With raw keys and the mouse taken it also leaves Ctrl+V, Shift+Insert and
//! the right button to the app. `Reader` turns all of these into the
//! `Event::Paste` the TUI gets everywhere else.

use std::io;
use std::time::{Duration, Instant};

use ratatui::crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind};

/// A pasted key follows the last at once; nobody types two this close.
const GAP: Duration = Duration::from_millis(10);
/// Within a paste, which a busy terminal may hand over in parts. Shorter than
/// the fastest key repeat (about 33 ms), so a held key isn't a paste.
const GAP_IN_PASTE: Duration = Duration::from_millis(20);

#[derive(Default)]
pub struct Reader {
    /// Read while looking for the end of a paste, and not part of it.
    held: Option<Event>,
    /// Characters whose key is down.
    down: Vec<char>,
}

impl Reader {
    /// The next event, waiting up to `wait` for one. `source` reads the
    /// console, `clipboard` the text on the clipboard.
    pub fn next(
        &mut self,
        wait: Duration,
        mut source: impl FnMut(Duration) -> io::Result<Option<Event>>,
        clipboard: impl FnOnce() -> Option<String>,
    ) -> io::Result<Option<Event>> {
        let first = match self.held.take() {
            Some(ev) => ev,
            None => match source(wait)? {
                Some(ev) => self.alt_code(ev),
                None => return Ok(None),
            },
        };
        if asks_to_paste(&first) {
            return Ok(Some(Event::Paste(clipboard().unwrap_or_default())));
        }
        let Some(c) = text_of(&first) else { return Ok(Some(first)) };
        let mut text = String::from(c);
        let mut more = false;
        let mut until = Instant::now() + GAP;
        while let Some(ev) = source(until.saturating_duration_since(Instant::now()))? {
            let ev = self.alt_code(ev);
            if let Some(c) = text_of(&ev) {
                text.push(c);
                more = true;
                until = Instant::now() + GAP_IN_PASTE;
            } else if !is_noise(&ev) {
                self.held = Some(ev);
                break;
            }
        }
        Ok(Some(if more { Event::Paste(text) } else { first }))
    }

    /// A character that isn't on the keyboard ("—", "→") comes as an Alt code,
    /// typed or pasted, and crossterm reports it as a key let go that was never
    /// pressed: make it a press.
    fn alt_code(&mut self, ev: Event) -> Event {
        let Event::Key(k) = &ev else { return ev };
        let KeyCode::Char(c) = k.code else { return ev };
        // An emoji comes as two halves, which crossterm reports as a press
        // once it has both, and never as let go.
        if c.len_utf16() > 1 {
            return ev;
        }
        // Shift may be let go first: "A" goes down and "a" comes up.
        let key = c.to_lowercase().next().unwrap_or(c);
        let at = self.down.iter().position(|&d| d == key);
        if k.kind != KeyEventKind::Release {
            if at.is_none() {
                self.down.push(key);
            }
            return ev;
        }
        match at {
            Some(i) => _ = self.down.swap_remove(i),
            // "!" went down and "1" comes up, say.
            None if !self.down.is_empty() => self.down.clear(),
            None if !platform::clipboard::on_keyboard(c) => return Event::Key(KeyEvent::new(k.code, KeyModifiers::NONE)),
            None => {}
        }
        ev
    }
}

/// What this key press puts in a text, if anything.
fn text_of(ev: &Event) -> Option<char> {
    let Event::Key(k) = ev else { return None };
    if k.kind != KeyEventKind::Press {
        return None;
    }
    match k.code {
        // Both together are AltGr.
        KeyCode::Char(c) if k.modifiers.contains(KeyModifiers::CONTROL) == k.modifiers.contains(KeyModifiers::ALT) => Some(c),
        KeyCode::Enter => Some('\n'),
        KeyCode::Tab => Some('\t'),
        _ => None,
    }
}

/// Events the TUI has no use for: keys let go, the pointer or focus moving.
fn is_noise(ev: &Event) -> bool {
    match ev {
        Event::Key(k) => k.kind == KeyEventKind::Release,
        Event::Mouse(m) => matches!(m.kind, MouseEventKind::Moved | MouseEventKind::Drag(_)),
        Event::FocusGained | Event::FocusLost => true,
        _ => false,
    }
}

/// Ctrl+V (with or without Shift), Shift+Insert, or a right click.
fn asks_to_paste(ev: &Event) -> bool {
    match ev {
        Event::Key(k) if k.kind == KeyEventKind::Press => match k.code {
            KeyCode::Char('v' | 'V') => k.modifiers.difference(KeyModifiers::SHIFT) == KeyModifiers::CONTROL,
            KeyCode::Insert => k.modifiers == KeyModifiers::SHIFT,
            _ => false,
        },
        Event::Mouse(m) => m.kind == MouseEventKind::Down(MouseButton::Right),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::crossterm::event::MouseEvent;
    use std::collections::VecDeque;

    const NONE: KeyModifiers = KeyModifiers::NONE;

    fn press(code: KeyCode, mods: KeyModifiers) -> Event {
        Event::Key(KeyEvent::new(code, mods))
    }
    fn release(code: KeyCode) -> Event {
        Event::Key(KeyEvent::new_with_kind(code, NONE, KeyEventKind::Release))
    }
    fn mouse(kind: MouseEventKind) -> Event {
        Event::Mouse(MouseEvent { kind, column: 0, row: 0, modifiers: NONE })
    }
    /// What the console enters for pasted `text`.
    fn pasted(text: &str) -> Vec<Event> {
        let key = |c| match c {
            '\n' => KeyCode::Enter,
            '\t' => KeyCode::Tab,
            c => KeyCode::Char(c),
        };
        text.chars().flat_map(|c| [press(key(c), NONE), release(key(c))]).collect()
    }
    /// Everything the reader makes of events that are all there at once
    /// (None: a pause), with "clip" on the clipboard. Keys let go are left out.
    fn read(events: impl IntoIterator<Item = Option<Event>>) -> Vec<Event> {
        let mut events: VecDeque<_> = events.into_iter().collect();
        let mut reader = Reader::default();
        let mut out = vec![];
        while !events.is_empty() || reader.held.is_some() {
            let ev = reader.next(Duration::ZERO, |_| Ok(events.pop_front().flatten()), || Some("clip".into())).unwrap();
            out.extend(ev.filter(|e| !is_noise(e)));
        }
        out
    }
    fn at_once(events: Vec<Event>) -> Vec<Event> {
        read(events.into_iter().map(Some))
    }
    fn paste(text: &str) -> Event {
        Event::Paste(text.into())
    }

    #[test]
    fn a_burst_of_keys_is_one_paste() {
        assert_eq!(at_once(pasted("One\ntwo\tthree\n")), [paste("One\ntwo\tthree\n")]);
        assert_eq!(at_once(pasted("y\n")), [paste("y\n")]);
        // The pointer moving over the window doesn't cut it; a key that isn't text ends it.
        let mut events = pasted("ab");
        events.push(mouse(MouseEventKind::Moved));
        events.extend(pasted("\ncd"));
        events.push(press(KeyCode::Char('c'), KeyModifiers::CONTROL));
        events.extend(pasted("ef"));
        assert_eq!(at_once(events), [paste("ab\ncd"), press(KeyCode::Char('c'), KeyModifiers::CONTROL), paste("ef")]);
    }

    #[test]
    fn typed_keys_stay_keys() {
        let keys = [KeyCode::Char('o'), KeyCode::Char('K'), KeyCode::Enter, KeyCode::Tab, KeyCode::Up];
        let typed = keys.iter().flat_map(|&k| [Some(press(k, NONE)), None, Some(release(k)), None]);
        assert_eq!(read(typed), keys.map(|k| press(k, NONE)));
        // A shortcut close behind a letter is still a shortcut.
        let events = vec![press(KeyCode::Char('a'), NONE), press(KeyCode::Backspace, NONE), release(KeyCode::Char('a'))];
        assert_eq!(at_once(events), [press(KeyCode::Char('a'), NONE), press(KeyCode::Backspace, NONE)]);
    }

    #[test]
    fn paste_keys_and_the_right_button_read_the_clipboard() {
        let ctrl = KeyModifiers::CONTROL;
        for ev in [
            press(KeyCode::Char('v'), ctrl),
            press(KeyCode::Char('V'), ctrl | KeyModifiers::SHIFT),
            press(KeyCode::Insert, KeyModifiers::SHIFT),
            mouse(MouseEventKind::Down(MouseButton::Right)),
        ] {
            assert_eq!(at_once(vec![ev]), [paste("clip")]);
        }
        // AltGr+V is text, and the left button is a click.
        for ev in [press(KeyCode::Char('v'), ctrl | KeyModifiers::ALT), press(KeyCode::Insert, NONE), mouse(MouseEventKind::Down(MouseButton::Left))] {
            assert_eq!(at_once(vec![ev.clone()]), [ev]);
        }
    }

    #[test]
    fn alt_codes_are_text_and_other_released_keys_are_not() {
        let (arrow, snow) = (KeyCode::Char('→'), KeyCode::Char('☃'));
        assert_eq!(at_once(vec![release(arrow)]), [press(arrow, NONE)]);
        let mut events = pasted("a ");
        events.extend([release(arrow), release(arrow)]);
        events.extend(pasted(" b"));
        assert_eq!(at_once(events), [paste("a →→ b")]);
        assert_eq!(at_once(vec![press(KeyCode::Char('😀'), NONE), release(arrow)]), [paste("😀→")]);
        // Off this layout but pressed: one character, whatever comes up.
        for up in [vec![release(arrow)], vec![release(snow)]] {
            let mut events = vec![Some(press(arrow, NONE)), None];
            events.extend(up.into_iter().map(Some));
            assert_eq!(read(events), [press(arrow, NONE)]);
        }
        let typed = [press(KeyCode::Char('Ж'), NONE), press(KeyCode::Char('ы'), NONE), release(KeyCode::Char('ж')), release(KeyCode::Char('ы'))];
        assert_eq!(read(typed.clone().into_iter().flat_map(|e| [Some(e), None])), typed[..2]);
    }
}
