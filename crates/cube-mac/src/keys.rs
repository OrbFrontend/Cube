//! Where the characters are on the keyboard that is chosen now. macOS presses a
//! key by its place, but a shortcut goes by the character on it: where a US
//! keyboard has A, a French one has Q, so "cmd+a" quit the app (opensky 75bfbac).
//!
//! Only the main thread may ask macOS for the layout. It does so whenever it
//! waits (`overlay::pump`), and every thread reads what it found last.

use std::ffi::c_void;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use objc2_foundation::MainThreadMarker;

/// The places with characters: a US keyboard's letters, digits and signs.
const PLACES: u16 = 51;

/// What a place types on its own, with Cmd (some layouts change then) and with Shift.
#[derive(Clone, Copy, PartialEq)]
enum With {
    Nothing,
    Cmd,
    Shift,
}

/// The character of each place, with each of `With`.
#[derive(Clone, Debug, PartialEq)]
struct Layout([Vec<Option<char>>; 3]);

impl Layout {
    fn at(&self, place: u16, with: With) -> Option<char> {
        *self.0[with as usize].get(usize::from(place))?
    }

    fn place_of(&self, c: char, usual: u16, with: With) -> Option<u16> {
        std::iter::once(usual).chain(0..PLACES).find(|&p| self.at(p, with) == Some(c))
    }

    /// The place of `c`, and whether it needs Shift. `usual` is where a US
    /// keyboard has it. None: no key has it, and the usual place is another
    /// letter, so another shortcut.
    fn find(&self, c: char, usual: u16, cmd: bool) -> Option<(u16, bool)> {
        let with = if cmd { With::Cmd } else { With::Nothing };
        // "Zoom in" is on the plus key where that is a key of its own.
        let plain = self.place_of(c, usual, with).or_else(|| (c == '=').then(|| self.place_of('+', usual, with)).flatten());
        if let Some(place) = plain {
            return Some((place, false));
        }
        if let Some(place) = self.place_of(c, usual, With::Shift) {
            return Some((place, true));
        }
        // Keyboards without [ and ]: macOS moves Back and Forward to the two
        // keys left of Return where they are these, as to Cmd+Ö and Cmd+Ä.
        let beside = [self.at(41, with), self.at(39, with)];
        const MOVED: [[char; 2]; 8] = [['ö', 'ä'], ['æ', 'ø'], ['ø', 'æ'], ['æ', '´'], ['ò', 'à'], ['é', 'à'], ['ç', '~'], ['ñ', '´']];
        if let Some(place) = match c { '[' => Some(41), ']' => Some(39), _ => None }
            && MOVED.iter().any(|m| beside == m.map(Some))
        {
            return Some((place, false));
        }
        (!self.at(usual, with).is_some_and(|c| c.is_ascii_alphabetic())).then_some((usual, false))
    }
}

/// When it was last asked for, and what it was.
static NOW: Mutex<Option<(Instant, Layout)>> = Mutex::new(None);

/// How old it may be: after a switch, the next shortcut goes by the new one.
const FRESH: Duration = Duration::from_millis(500);

/// Ask macOS for the layout, if this is the main thread and it is time to.
pub(crate) fn refresh() {
    if MainThreadMarker::new().is_none() || NOW.lock().unwrap().as_ref().is_some_and(|(t, _)| t.elapsed() < FRESH) {
        return;
    }
    // Without one, the last stays, else a US one.
    if let Some(l) = current() {
        *NOW.lock().unwrap() = Some((Instant::now(), l));
    }
}

/// The place of `c` and whether it needs Shift, on the keyboard chosen now;
/// `usual` where a US keyboard has it. Err: no key has it.
pub(crate) fn find(c: char, usual: u16, cmd: bool) -> Result<(u16, bool), String> {
    refresh();
    // Every layout has the digits in the same places, some only with Shift.
    // Apps expect them without it.
    if c.is_ascii_digit() {
        return Ok((usual, false));
    }
    match NOW.lock().unwrap().as_ref() {
        Some((_, l)) => l.find(c, usual, cmd).ok_or_else(|| format!("the keyboard layout chosen now has no key for {c:?}")),
        None => Ok((usual, false)),
    }
}

// Not in the objc2 crates Cube has.
#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    static kTISPropertyUnicodeKeyLayoutData: *const c_void;
    fn TISCopyCurrentKeyboardLayoutInputSource() -> *const c_void;
    fn TISGetInputSourceProperty(source: *const c_void, key: *const c_void) -> *const c_void;
    fn CFDataGetBytePtr(data: *const c_void) -> *const u8;
    fn CFRelease(cf: *const c_void);
    fn LMGetKbdType() -> u8;
    fn UCKeyTranslate(layout: *const u8, code: u16, action: u16, modifiers: u32, keyboard: u32, options: u32, dead: *mut u32, max: usize, len: *mut usize, out: *mut u16) -> i32;
}

/// The layout chosen now; with an input method such as Pinyin, the one below it.
/// Only on the main thread.
fn current() -> Option<Layout> {
    /// What a key shows, and accents without waiting for their letter.
    const DISPLAY: u16 = 3;
    const NO_DEAD_KEYS: u32 = 1;
    unsafe {
        let source = TISCopyCurrentKeyboardLayoutInputSource();
        if source.is_null() {
            return None;
        }
        let data = TISGetInputSourceProperty(source, kTISPropertyUnicodeKeyLayoutData);
        let keys = if data.is_null() { std::ptr::null() } else { CFDataGetBytePtr(data) };
        // Cmd and Shift as in an event's modifiers, a byte further down.
        let layout = (!keys.is_null()).then(|| Layout([0, 1, 2].map(|modifiers| (0..PLACES).map(|code| {
            let (mut dead, mut len, mut out) = (0, 0, [0u16; 8]);
            let failed = UCKeyTranslate(keys, code, DISPLAY, modifiers, LMGetKbdType().into(), NO_DEAD_KEYS, &mut dead, out.len(), &mut len, out.as_mut_ptr());
            let mut typed = char::decode_utf16(out[..len.min(out.len())].iter().copied()).map_while(Result::ok);
            let c = typed.next().filter(|_| failed == 0 && typed.next().is_none())?;
            Some(c.to_lowercase().next().unwrap_or(c))
        }).collect())));
        CFRelease(source);
        layout
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As macOS 27 gives them (lab 86), `_` where a place types nothing.
    fn layout(rows: [&str; 3]) -> Layout {
        let row = |r: &str| r.to_lowercase().chars().map(|c| (c != '_').then_some(c)).collect::<Vec<_>>();
        let l = Layout(rows.map(row));
        assert!(l.0.iter().all(|r| r.len() == usize::from(PLACES)));
        l
    }

    fn us() -> Layout {
        layout(["asdfhgzxcv§bqweryt123465=97-80]ou[ip_lj'k;\\,/nm.__`"; 2].into_iter().chain(["ASDFHGZXCV±BQWERYT!@#$^%+(&-*)}OU{IP_LJ\"K:|<?NM>__~"]).collect::<Vec<_>>().try_into().unwrap())
    }

    fn french() -> Layout {
        let plain = "qsdfhgwxcv@bazeryt&é\"'§(-çè)!à$ou^ip_ljùkm`;=n,:__<";
        layout([plain, plain, "QSDFHGWXCV#BAZERYT123465_97°80*OU¨IP_LJ%KM£.+N?/__>"])
    }

    fn german() -> Layout {
        let plain = "asdfhgyxcv^bqwerzt123465´97ß80+ouüip_ljäkö#,-nm.__<";
        layout([plain, plain, "ASDFHGYXCV°BQWERZT!\"§$&%`)/?(=*OUÜIP_LJÄKÖ';_NM:__>"])
    }

    #[test]
    fn a_shortcut_goes_by_the_character_not_the_place() {
        let f = french();
        // Cmd+A was Cmd+Q, Cmd+Z was Cmd+W.
        assert_eq!((f.find('a', 0, true), f.find('q', 12, true)), (Some((12, false)), Some((0, false))));
        assert_eq!((f.find('z', 6, true), f.find('w', 13, true)), (Some((13, false)), Some((6, false))));
        assert_eq!((f.find('/', 44, true), f.find('.', 47, true)), (Some((47, true)), Some((43, true))));
        let g = german();
        assert_eq!((g.find('z', 6, true), g.find('/', 44, true)), (Some((16, false)), Some((26, true))));
        assert_eq!(g.find('=', 24, true), Some((30, false)), "zoom in, on the plus key");
        assert_eq!((g.find('[', 33, true), g.find(']', 30, true)), (Some((41, false)), Some((39, false))), "back and forward");
    }

    #[test]
    fn a_us_keyboard_stays_as_it_is() {
        for (c, usual) in [('a', 0), ('z', 6), ('/', 44), ('=', 24), ('[', 33), ('\'', 39), ('`', 50)] {
            assert_eq!(us().find(c, usual, true), Some((usual, false)), "{c}");
        }
    }

    #[test]
    fn a_layout_can_change_its_letters_with_cmd() {
        // Russian: Latin with Cmd, no Latin letters without.
        let r = layout(["фыварпячсм>ийцукне123465=97-80ъщгхшз_доэлжёб/тью__]", "asdfhgzxcv§bqweryt123465=97-80]ou[ip_lj'k;\\,/nm.__`", "ФЫВАРПЯЧСМ<ИЙЦУКНЕ!\"№%,:+(._;)ЪЩГХШЗ_ДОЭЛЖЁБ?ТЬЮ__["]);
        assert_eq!(r.find('a', 0, true), Some((0, false)));
        assert_eq!(r.find('a', 0, false), Some((0, false)), "the usual place: a game reads that");
        // No key has it, and its place is another letter.
        let mut f = french();
        f.0.iter_mut().for_each(|row| row[12] = None);
        assert_eq!(f.find('a', 0, true), None);
    }
}
