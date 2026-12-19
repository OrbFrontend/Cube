//! Which key, with which modifiers, types a character, read from the keymap
//! the compositor is using (lab note 26).
//!
//! The RemoteDesktop portal can take keysyms, but then the compositor picks
//! the key and presses Shift itself. On KWin that Shift lags one key and then
//! sticks (KDE bugs 486715, 477981), so `HELLO` arrives as `hELLO` and every
//! later `.` as `>`. Keycodes with Cube's own modifiers arrive exact. This is
//! the same idea as the X11 route's keymap and `vinput`'s own keymap.
//!
//! Every Wayland client is sent the keymap on `wl_keyboard.keymap`, so this
//! works the same on any compositor. libxkbcommon is loaded at runtime, like
//! libpipewire; every Wayland desktop has it.
//!
//! The first layout (group) of the keymap is used: a client without a focused
//! window isn't told which group is active, and GNOME has no other way to ask.
//! With a second layout active, text arrives in that layout (`hello` as
//! `руддщ`). The model sees that in the next screenshot and can switch the
//! layout itself; Cube adds nothing for it (lab 27).

use std::collections::HashMap;
use std::ffi::{CString, c_char, c_int, c_void};
use std::os::fd::{AsRawFd, OwnedFd};

use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_keyboard, wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, WEnum};

/// A character's key: evdev keycode, and the modifier keys (evdev) to hold.
#[derive(Debug, Clone, PartialEq)]
pub struct Stroke {
    pub code: i32,
    pub mods: Vec<i32>,
}

/// Character → key, for the current keymap.
pub type Layout = HashMap<char, Stroke>;

/// The current layout, fresh from the compositor (a few ms).
pub fn current() -> Result<Layout, String> {
    let text = wayland_keymap()?;
    from_text(&text)
}

// ---- the keymap text, from Wayland ----------------------------------------------

#[derive(Default)]
struct State {
    keymap: Option<(OwnedFd, u32)>,
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(_: &mut Self, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<wl_seat::WlSeat, ()> for State {
    fn event(_: &mut Self, _: &wl_seat::WlSeat, _: wl_seat::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for State {
    fn event(st: &mut Self, _: &wl_keyboard::WlKeyboard, ev: wl_keyboard::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let wl_keyboard::Event::Keymap { format: WEnum::Value(wl_keyboard::KeymapFormat::XkbV1), fd, size } = ev {
            st.keymap = Some((fd, size));
        }
    }
}

fn wayland_keymap() -> Result<String, String> {
    let err = |e: &dyn std::fmt::Display| format!("can't read the keyboard layout from Wayland: {e}");
    let conn = Connection::connect_to_env().map_err(|e| err(&e))?;
    let (globals, mut queue) = registry_queue_init::<State>(&conn).map_err(|e| err(&e))?;
    let qh = queue.handle();
    let seat: wl_seat::WlSeat = globals.bind(&qh, 1..=7, ()).map_err(|e| err(&e))?;
    let kb = seat.get_keyboard(&qh, ());
    let mut st = State::default();
    for _ in 0..3 {
        if st.keymap.is_some() {
            break;
        }
        queue.roundtrip(&mut st).map_err(|e| err(&e))?;
    }
    if kb.version() >= 3 {
        kb.release();
    }
    let (fd, size) = st.keymap.ok_or_else(|| err(&"no keymap was sent"))?;
    // The keymap fd is shared memory, read-only (MAP_PRIVATE since wl_seat 7).
    let p = unsafe { libc::mmap(std::ptr::null_mut(), size as usize, libc::PROT_READ, libc::MAP_PRIVATE, fd.as_raw_fd(), 0) };
    if p == libc::MAP_FAILED {
        return Err(err(&"mmap failed"));
    }
    let bytes = unsafe { std::slice::from_raw_parts(p as *const u8, size as usize) };
    let text = String::from_utf8_lossy(bytes.split(|b| *b == 0).next().unwrap_or(&[])).into_owned();
    unsafe { libc::munmap(p, size as usize) };
    Ok(text)
}

// ---- libxkbcommon ----------------------------------------------------------------

type P = *mut c_void;

struct Xkb {
    context_new: unsafe extern "C" fn(c_int) -> P,
    context_unref: unsafe extern "C" fn(P),
    keymap_new_from_string: unsafe extern "C" fn(P, *const c_char, c_int, c_int) -> P,
    keymap_unref: unsafe extern "C" fn(P),
    min_keycode: unsafe extern "C" fn(P) -> u32,
    max_keycode: unsafe extern "C" fn(P) -> u32,
    num_levels_for_key: unsafe extern "C" fn(P, u32, u32) -> u32,
    syms_by_level: unsafe extern "C" fn(P, u32, u32, u32, *mut *const u32) -> c_int,
    mods_for_level: unsafe extern "C" fn(P, u32, u32, u32, *mut u32, usize) -> usize,
    keysym_to_utf32: unsafe extern "C" fn(u32) -> u32,
    state_new: unsafe extern "C" fn(P) -> P,
    state_unref: unsafe extern "C" fn(P),
    state_update_key: unsafe extern "C" fn(P, u32, c_int) -> c_int,
    state_serialize_mods: unsafe extern "C" fn(P, c_int) -> u32,
}

fn xkb() -> Result<&'static Xkb, String> {
    static LIB: std::sync::OnceLock<Result<Xkb, String>> = std::sync::OnceLock::new();
    LIB.get_or_init(|| unsafe {
        let h = libc::dlopen(c"libxkbcommon.so.0".as_ptr(), libc::RTLD_NOW);
        if h.is_null() {
            return Err("libxkbcommon.so.0 isn't installed (every Wayland desktop has it)".into());
        }
        fn sym<T>(h: P, name: &str) -> Result<T, String> {
            let c = CString::new(name).expect("no NUL");
            let f = unsafe { libc::dlsym(h, c.as_ptr()) };
            if f.is_null() {
                return Err(format!("libxkbcommon lacks {name} (version 1.0 or newer is needed)"));
            }
            Ok(unsafe { std::mem::transmute_copy(&f) })
        }
        Ok(Xkb {
            context_new: sym(h, "xkb_context_new")?,
            context_unref: sym(h, "xkb_context_unref")?,
            keymap_new_from_string: sym(h, "xkb_keymap_new_from_string")?,
            keymap_unref: sym(h, "xkb_keymap_unref")?,
            min_keycode: sym(h, "xkb_keymap_min_keycode")?,
            max_keycode: sym(h, "xkb_keymap_max_keycode")?,
            num_levels_for_key: sym(h, "xkb_keymap_num_levels_for_key")?,
            syms_by_level: sym(h, "xkb_keymap_key_get_syms_by_level")?,
            mods_for_level: sym(h, "xkb_keymap_key_get_mods_for_level")?,
            keysym_to_utf32: sym(h, "xkb_keysym_to_utf32")?,
            state_new: sym(h, "xkb_state_new")?,
            state_unref: sym(h, "xkb_state_unref")?,
            state_update_key: sym(h, "xkb_state_update_key")?,
            state_serialize_mods: sym(h, "xkb_state_serialize_mods")?,
        })
    })
    .as_ref()
    .map_err(Clone::clone)
}

/// Keysyms of the modifier keys Cube may hold: Shift, and AltGr for the
/// third and fourth levels (`@` on a German layout).
const SHIFT_L: u32 = 0xffe1;
const LEVEL3: u32 = 0xfe03; // ISO_Level3_Shift
/// Keypad keys repeat characters the main keys have.
fn keypad(sym: u32) -> bool {
    (0xff80..=0xffbd).contains(&sym)
}

/// Which key to prefer for a character: one of the main block (evdev 1–88,
/// what every keyboard has; past it are extras such as the keypad's own
/// parentheses), then the fewest modifiers.
fn rank(s: &Stroke) -> (bool, usize, i32) {
    (s.code > 88, s.mods.len(), s.code)
}

/// Build the character table from keymap text.
pub fn from_text(text: &str) -> Result<Layout, String> {
    let x = xkb()?;
    let c = CString::new(text).map_err(|_| "keymap text has a NUL")?;
    unsafe {
        let ctx = (x.context_new)(0);
        if ctx.is_null() {
            return Err("xkb_context_new failed".into());
        }
        let km = (x.keymap_new_from_string)(ctx, c.as_ptr(), 1 /* TEXT_V1 */, 0);
        if km.is_null() {
            (x.context_unref)(ctx);
            return Err("the compositor's keymap didn't parse".into());
        }
        let (lo, hi) = ((x.min_keycode)(km), (x.max_keycode)(km));
        let level0 = |kc: u32| -> Option<u32> {
            let mut p: *const u32 = std::ptr::null();
            ((x.syms_by_level)(km, kc, 0, 0, &mut p) == 1).then(|| *p)
        };
        // Modifier keys: (evdev code, the modifier mask pressing it gives).
        let mut held: Vec<(i32, u32)> = vec![];
        for want in [SHIFT_L, LEVEL3] {
            if let Some(kc) = (lo..=hi).find(|kc| level0(*kc) == Some(want)) {
                let st = (x.state_new)(km);
                if !st.is_null() {
                    (x.state_update_key)(st, kc, 1 /* DOWN */);
                    let mask = (x.state_serialize_mods)(st, 1 /* DEPRESSED */);
                    (x.state_unref)(st);
                    if mask != 0 {
                        held.push((kc as i32 - 8, mask));
                    }
                }
            }
        }
        // The modifier keys that make exactly `mask`, if any.
        let keys_for = |mask: u32| -> Option<Vec<i32>> {
            let mut keys = vec![];
            let mut got = 0;
            for (code, m) in &held {
                if mask & m == *m && got & m == 0 {
                    keys.push(*code);
                    got |= m;
                }
            }
            (got == mask).then_some(keys)
        };
        let mut out = Layout::new();
        // Only X-sized keycodes: XWayland apps can't get higher ones, and those
        // are extra keys no ordinary keyboard has (KEY_DOLLAR is 434).
        for kc in lo..=hi.min(255) {
            for level in 0..(x.num_levels_for_key)(km, kc, 0) {
                let mut p: *const u32 = std::ptr::null();
                if (x.syms_by_level)(km, kc, 0, level, &mut p) != 1 {
                    continue;
                }
                let sym = *p;
                let Some(ch) = char::from_u32((x.keysym_to_utf32)(sym)) else { continue };
                if keypad(sym) || ch.is_control() || ch == '\0' {
                    continue;
                }
                let mut masks = [0u32; 8];
                let n = (x.mods_for_level)(km, kc, 0, level, masks.as_mut_ptr(), masks.len()).min(masks.len());
                let Some(mods) = masks[..n].iter().filter_map(|m| keys_for(*m)).min_by_key(Vec::len) else { continue };
                let stroke = Stroke { code: kc as i32 - 8, mods };
                if out.get(&ch).is_none_or(|old| rank(&stroke) < rank(old)) {
                    out.insert(ch, stroke);
                }
            }
        }
        (x.keymap_unref)(km);
        (x.context_unref)(ctx);
        Ok(out)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A keymap like the compositor sends, built by xkbcommon from rule names.
    pub(crate) fn named(layout: &str) -> String {
        #[repr(C)]
        struct Names {
            rules: *const c_char,
            model: *const c_char,
            layout: *const c_char,
            variant: *const c_char,
            options: *const c_char,
        }
        let Ok(x) = xkb() else { return String::new() };
        unsafe {
            let h = libc::dlopen(c"libxkbcommon.so.0".as_ptr(), libc::RTLD_NOW);
            let from_names: unsafe extern "C" fn(P, *const Names, c_int) -> P = std::mem::transmute(libc::dlsym(h, c"xkb_keymap_new_from_names".as_ptr()));
            let as_string: unsafe extern "C" fn(P, c_int) -> *mut c_char = std::mem::transmute(libc::dlsym(h, c"xkb_keymap_get_as_string".as_ptr()));
            let l = CString::new(layout).unwrap();
            let names = Names { rules: std::ptr::null(), model: std::ptr::null(), layout: l.as_ptr(), variant: std::ptr::null(), options: std::ptr::null() };
            let ctx = (x.context_new)(0);
            let km = from_names(ctx, &names, 0);
            if km.is_null() {
                return String::new();
            }
            let p = as_string(km, 1);
            let s = std::ffi::CStr::from_ptr(p).to_string_lossy().into_owned();
            libc::free(p as P);
            (x.keymap_unref)(km);
            (x.context_unref)(ctx);
            s
        }
    }

    #[test]
    fn us_and_de() {
        let us = named("us");
        if us.is_empty() {
            eprintln!("skipped: no libxkbcommon or xkeyboard-config");
            return;
        }
        let l = from_text(&us).unwrap();
        assert_eq!(l[&'a'], Stroke { code: 30, mods: vec![] });
        assert_eq!(l[&'A'], Stroke { code: 30, mods: vec![42] });
        assert_eq!(l[&'$'], Stroke { code: 5, mods: vec![42] });
        assert_eq!(l[&' '], Stroke { code: 57, mods: vec![] });
        assert_eq!(l[&'1'].code, 2, "the main row, not the keypad");
        assert_eq!(l[&'('], Stroke { code: 10, mods: vec![42] }, "not KEY_KPLEFTPAREN");
        assert!(!l.contains_key(&'—'));
        let de = from_text(&named("de")).unwrap();
        assert_eq!(de[&'z'].code, 21, "German swaps y and z");
        assert_eq!(de[&'@'].code, 16, "AltGr+q");
        assert_eq!(de[&'@'].mods.len(), 1);
        assert_eq!(de[&'ü'], Stroke { code: 26, mods: vec![] });
    }
}
