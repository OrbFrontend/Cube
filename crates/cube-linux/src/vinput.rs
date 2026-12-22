//! Mouse and keyboard on wlroots-family compositors (Hyprland, Sway, niri, …),
//! whose portals have no RemoteDesktop: the `wlr-virtual-pointer` and
//! `virtual-keyboard` Wayland protocols (lab note 15). No consent dialog:
//! these compositors let any client of the session create virtual devices.
//!
//! The virtual keyboard carries its own XKB keymap: a US keyboard, with any
//! other character on AltGr of the typing keys, added when first needed. So
//! typing doesn't depend on your layout, and an input method can't rewrite it.
//! Only keys people type with are used: Hyprland matches binds by keycode on
//! your layout, so a character on a spare keycode pressed media and brightness
//! keys, and Chromium on Wayland ignores most high keycodes (lab 60).
//!
//! Absolute pointer positions are relative to the output layout's bounding
//! box, which comes from `xdg-output` (logical pixels).

use std::io::Write;
use std::os::fd::{AsFd, FromRawFd, OwnedFd};
use std::sync::Mutex;
use std::time::Instant;

use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_output, wl_pointer, wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, WEnum, delegate_noop};
use wayland_protocols::xdg::xdg_output::zv1::client::{zxdg_output_manager_v1::ZxdgOutputManagerV1, zxdg_output_v1};
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::{zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1, zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1};
use wayland_protocols_wlr::virtual_pointer::v1::client::{zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1, zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1};

#[derive(Default)]
struct State {
    outputs: crate::wlcopy::Logical,
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(_: &mut Self, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}
delegate_noop!(State: ignore wl_seat::WlSeat);
delegate_noop!(State: ignore wl_output::WlOutput);
delegate_noop!(State: ignore ZxdgOutputManagerV1);
impl Dispatch<zxdg_output_v1::ZxdgOutputV1, ()> for State {
    fn event(st: &mut Self, o: &zxdg_output_v1::ZxdgOutputV1, e: zxdg_output_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        crate::wlcopy::note_logical(&mut st.outputs, o, e);
    }
}
delegate_noop!(State: ignore ZwlrVirtualPointerManagerV1);
delegate_noop!(State: ignore ZwlrVirtualPointerV1);
delegate_noop!(State: ignore ZwpVirtualKeyboardManagerV1);
delegate_noop!(State: ignore ZwpVirtualKeyboardV1);

// ---- the keymap ----------------------------------------------------------------

/// Named keys: (evdev code, keysym). Their XKB keycode is evdev + 8.
const NAMED: &[(i32, u32)] = &[
    (1, 0xff1b),   // Escape
    (14, 0xff08),  // BackSpace
    (15, 0xff09),  // Tab
    (28, 0xff0d),  // Return
    (29, 0xffe3),  // Control_L
    (42, 0xffe1),  // Shift_L
    (56, 0xffe9),  // Alt_L
    (57, 0x0020),  // space
    (125, 0xffeb), // Super_L
    (100, 0xfe03), // ISO_Level3_Shift (AltGr)
    (102, 0xff50), // Home
    (103, 0xff52), // Up
    (104, 0xff55), // Prior
    (105, 0xff51), // Left
    (106, 0xff53), // Right
    (107, 0xff57), // End
    (108, 0xff54), // Down
    (109, 0xff56), // Next
    (110, 0xff63), // Insert
    (111, 0xffff), // Delete
    (59, 0xffbe), (60, 0xffbf), (61, 0xffc0), (62, 0xffc1), (63, 0xffc2), (64, 0xffc3), // F1–F6
    (65, 0xffc4), (66, 0xffc5), (67, 0xffc6), (68, 0xffc7), (87, 0xffc8), (88, 0xffc9), // F7–F12
];

/// Modifier keys (evdev) and their bit in the XKB modifier mask.
const MODS: [(i32, u32, &str); 5] = [(100, 128, "Mod5"), (42, 1, "Shift"), (29, 4, "Control"), (56, 8, "Mod1"), (125, 64, "Mod4")];

/// The typing keys (first evdev code, unshifted, shifted), as on a US keyboard.
const ROWS: [(i32, &str, &str); 5] = [
    (2, "1234567890-=", "!@#$%^&*()_+"),
    (16, "qwertyuiop[]", "QWERTYUIOP{}"),
    (30, "asdfghjkl;'`", "ASDFGHJKL:\"~"),
    (43, "\\", "|"),
    (44, "zxcvbnm,./", "ZXCVBNM<>?"),
];

/// (evdev, unshifted, shifted) for every typing key.
fn typing_keys() -> impl Iterator<Item = (i32, u32, u32)> {
    ROWS.iter().flat_map(|(first, lo, up)| lo.chars().zip(up.chars()).enumerate().map(move |(i, (l, u))| (first + i as i32, l as u32, u as u32)))
}

/// Characters a US keyboard lacks fit on AltGr and AltGr+Shift of the typing keys.
const ROOM: usize = 47 * 2;

/// Where a character is: (evdev, Shift, AltGr).
fn place(chars: &[u32], sym: u32) -> Option<(i32, bool, bool)> {
    if sym == 0x20 {
        return Some((57, false, false));
    }
    typing_keys().find_map(|(c, l, u)| if l == sym { Some((c, false, false)) } else if u == sym { Some((c, true, false)) } else { None }).or_else(|| {
        let i = chars.iter().position(|s| *s == sym)?;
        Some((typing_keys().nth(i / 2)?.0, i % 2 == 1, true))
    })
}

/// The keymap text: named keys, modifier keys, then one key per character.
/// Keysyms are written as numbers, which xkbcommon resolves like names.
fn keymap_text(chars: &[u32]) -> String {
    let mut codes = String::new();
    let mut syms = String::new();
    let mut key = |code: u32, sym: u32| {
        codes += &format!("<K{code}> = {code};\n");
        syms += &format!("key <K{code}> {{[ 0x{sym:x} ]}};\n");
    };
    for (evdev, sym) in NAMED {
        key(*evdev as u32 + 8, *sym);
    }
    for (i, (evdev, lo, up)) in typing_keys().enumerate() {
        let code = evdev + 8;
        let extra = |n: usize| chars.get(i * 2 + n).map_or("NoSymbol".into(), |s| format!("0x{s:x}"));
        codes += &format!("<K{code}> = {code};\n");
        syms += &format!("key <K{code}> {{ type = \"FOUR_LEVEL\", [ 0x{lo:x}, 0x{up:x}, {}, {} ] }};\n", extra(0), extra(1));
    }
    let mods: String = MODS.iter().map(|(evdev, _, name)| format!("modifier_map {name} {{ <K{}> }};\n", evdev + 8)).collect();
    format!(
        "xkb_keymap {{\nxkb_keycodes \"cube\" {{\nminimum = 8;\nmaximum = 255;\n{codes}}};\n\
         xkb_types \"cube\" {{ include \"complete\" }};\nxkb_compatibility \"cube\" {{ include \"complete\" }};\n\
         xkb_symbols \"cube\" {{\n{syms}{mods}}};\n}};\n"
    )
}

// ---- devices -------------------------------------------------------------------

struct Devices {
    conn: Connection,
    queue: EventQueue<State>,
    state: State,
    pointer: ZwlrVirtualPointerV1,
    keyboard: Option<ZwpVirtualKeyboardV1>,
    /// Characters with a key in the current keymap, in keycode order.
    chars: Vec<u32>,
    /// Modifier mask now held down.
    mods: u32,
    t0: Instant,
}

static DEVICES: Mutex<Option<Devices>> = Mutex::new(None);

fn open() -> Result<Devices, String> {
    let conn = Connection::connect_to_env().map_err(|e| format!("Wayland: {e}"))?;
    let (globals, mut queue) = registry_queue_init::<State>(&conn).map_err(|e| format!("Wayland: {e}"))?;
    let qh = queue.handle();
    let seat: wl_seat::WlSeat = globals.bind(&qh, 1..=7, ()).map_err(|e| format!("no seat: {e}"))?;
    let pm: ZwlrVirtualPointerManagerV1 = globals.bind(&qh, 1..=2, ()).map_err(|_| "this compositor has no wlr-virtual-pointer".to_string())?;
    let pointer = pm.create_virtual_pointer(Some(&seat), &qh, ());
    let keyboard = globals.bind::<ZwpVirtualKeyboardManagerV1, _, _>(&qh, 1..=1, ()).ok().map(|km| km.create_virtual_keyboard(&seat, &qh, ()));
    let mut state = State::default();
    if let Ok(xm) = globals.bind::<ZxdgOutputManagerV1, _, _>(&qh, 1..=3, ()) {
        for g in globals.contents().clone_list().iter().filter(|g| g.interface == "wl_output") {
            let out: wl_output::WlOutput = globals.registry().bind(g.name, g.version.min(4), &qh, ());
            xm.get_xdg_output(&out, &qh, ());
        }
    }
    queue.roundtrip(&mut state).map_err(|e| format!("Wayland: {e}"))?;
    let mut d = Devices { conn, queue, state, pointer, keyboard, chars: vec![], mods: 0, t0: Instant::now() };
    d.upload_keymap()?;
    Ok(d)
}

impl Devices {
    fn time(&self) -> u32 {
        self.t0.elapsed().as_millis() as u32
    }

    fn upload_keymap(&mut self) -> Result<(), String> {
        let Some(kb) = &self.keyboard else { return Ok(()) };
        let mut text = keymap_text(&self.chars).into_bytes();
        text.push(0);
        let fd = unsafe { libc::memfd_create(c"cube-keymap".as_ptr(), libc::MFD_CLOEXEC) };
        if fd < 0 {
            return Err("memfd_create failed".into());
        }
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        std::fs::File::from(fd.try_clone().map_err(|e| e.to_string())?).write_all(&text).map_err(|e| e.to_string())?;
        kb.keymap(1 /* XKB_V1 */, fd.as_fd(), text.len() as u32);
        // A new keymap resets the compositor's keyboard state: re-hold the modifiers.
        if self.mods != 0 {
            kb.modifiers(self.mods, 0, 0, 0);
        }
        self.queue.roundtrip(&mut self.state).map_err(|e| format!("Wayland: {e}"))?;
        Ok(())
    }

    fn flush(&mut self) -> Result<(), String> {
        self.conn.flush().map_err(|e| format!("Wayland: {e}"))
    }

    /// The output layout's bounding box (logical pixels).
    fn layout(&self) -> Option<(i32, i32, i32, i32)> {
        let rs: Vec<_> = self.state.outputs.iter().map(|(_, r)| *r).filter(|r| r.2 > 0 && r.3 > 0).collect();
        let x0 = rs.iter().map(|r| r.0).min()?;
        let y0 = rs.iter().map(|r| r.1).min()?;
        let x1 = rs.iter().map(|r| r.0 + r.2).max()?;
        let y1 = rs.iter().map(|r| r.1 + r.3).max()?;
        Some((x0, y0, x1 - x0, y1 - y0))
    }

    fn key(&mut self, code: u32, down: bool) -> Result<(), String> {
        let t = self.time();
        let kb = self.keyboard.as_ref().ok_or("this compositor has no virtual-keyboard protocol")?;
        kb.key(t, code - 8, down as u32);
        self.flush()
    }

    /// Give the characters without a key one, in one keymap change. When they
    /// don't all fit, the ones not in `syms` give theirs up.
    fn add_chars(&mut self, syms: &[i32]) -> Result<(), String> {
        let Some(chars) = with_room(&self.chars, syms) else { return Ok(()) };
        self.chars = chars;
        self.upload_keymap()
    }
}

/// The characters to have on AltGr so that `syms` can be typed; None when they
/// can already. At most `ROOM` characters of `syms` fit (see `parts`).
fn with_room(chars: &[u32], syms: &[i32]) -> Option<Vec<u32>> {
    let add = |mut to: Vec<u32>| {
        for s in syms.iter().map(|s| *s as u32) {
            if place(&to, s).is_none() {
                to.push(s);
            }
        }
        to
    };
    let mut all = add(chars.to_vec());
    if all.len() > ROOM {
        all = add(vec![]);
        all.truncate(ROOM);
    }
    (all != chars).then_some(all)
}

/// Cut a text into parts whose characters all fit in one keymap, so the
/// keymap never changes while a part is typed.
pub(crate) fn parts(text: &str, keysym: impl Fn(char) -> i32) -> Vec<&str> {
    let (mut out, mut from, mut extra) = (vec![], 0, vec![]);
    for (i, c) in text.char_indices().filter(|(_, c)| !c.is_control()) {
        let s = keysym(c) as u32;
        if place(&extra, s).is_some() {
            continue;
        }
        if extra.len() == ROOM {
            out.push(&text[from..i]);
            from = i;
            extra.clear();
        }
        extra.push(s);
    }
    out.push(&text[from..]);
    out
}

/// Run `f` with the devices, connecting on first use; a failure drops them,
/// so the next call reconnects.
fn with<T>(f: impl FnOnce(&mut Devices) -> Result<T, String>) -> Result<T, String> {
    crate::wlcopy::with_conn(&DEVICES, open, f)
}

/// Does the compositor offer a virtual pointer (and so, probably, a keyboard)?
pub(crate) fn available() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some() && with(|_| Ok(())).is_ok()
}

/// Move the pointer to a global point (logical pixels).
pub(crate) fn motion(x: f64, y: f64) -> Result<(), String> {
    with(|d| {
        let (lx, ly, lw, lh) = d.layout().ok_or("no outputs known")?;
        let px = (x - lx as f64).clamp(0.0, lw as f64 - 1.0) as u32;
        let py = (y - ly as f64).clamp(0.0, lh as f64 - 1.0) as u32;
        let t = d.time();
        d.pointer.motion_absolute(t, px, py, lw as u32, lh as u32);
        d.pointer.frame();
        d.flush()
    })
}

/// Press or release a pointer button (evdev code: BTN_LEFT 0x110, BTN_RIGHT 0x111).
pub(crate) fn button(code: u32, down: bool) -> Result<(), String> {
    with(|d| {
        let t = d.time();
        let state = if down { wl_pointer::ButtonState::Pressed } else { wl_pointer::ButtonState::Released };
        d.pointer.button(t, code, state);
        d.pointer.frame();
        d.flush()
    })
}

/// One wheel click; `down` scrolls content down. Sent as a wheel, not pixels:
/// a finger swipe gets scaled by each toolkit (lab 29: 5× in GTK, 6.3× in Firefox).
pub(crate) fn wheel_click(down: bool) -> Result<(), String> {
    let n = if down { 1 } else { -1 };
    with(|d| {
        let t = d.time();
        d.pointer.axis_source(WEnum::Value(wl_pointer::AxisSource::Wheel).into_result().expect("value"));
        d.pointer.axis_discrete(t, wl_pointer::Axis::VerticalScroll, 15.0 * n as f64, n);
        d.pointer.frame();
        d.flush()
    })
}

/// Press or release a named key or modifier (evdev code).
pub(crate) fn key_code(evdev: i32, down: bool) -> Result<(), String> {
    with(|d| {
        if !NAMED.iter().any(|(c, _)| *c == evdev) && !typing_keys().any(|(c, ..)| c == evdev) {
            return Err(format!("no key for evdev code {evdev}"));
        }
        d.key(evdev as u32 + 8, down)?;
        if let Some((_, bit, _)) = MODS.iter().find(|(c, _, _)| *c == evdev) {
            d.mods = if down { d.mods | bit } else { d.mods & !bit };
            let m = d.mods;
            d.keyboard.as_ref().expect("checked by key").modifiers(m, 0, 0, 0);
            d.flush()?;
        }
        Ok(())
    })
}

/// Give these characters keys now, in one keymap change. A keymap change
/// while a modifier is held loses the modifier in the app (seen with Sway and
/// foot), so combos load their key before pressing modifiers.
pub(crate) fn preload(syms: &[i32]) -> Result<(), String> {
    with(|d| d.add_chars(syms))
}

/// The key and modifiers (evdev) for a character, adding it to the keymap first if needed.
pub(crate) fn stroke(sym: i32) -> Result<(i32, Vec<i32>), String> {
    with(|d| {
        d.add_chars(&[sym])?;
        let (code, shift, altgr) = place(&d.chars, sym as u32).expect("just added");
        Ok((code, [(shift, 42), (altgr, 100)].into_iter().filter(|m| m.0).map(|m| m.1).collect()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keymap_has_named_keys_mods_and_chars() {
        let k = keymap_text(&[0x1001ec7, 0x10020ac, 0x1004f60]);
        assert!(k.contains("<K36> = 36;") && k.contains("key <K36> {[ 0xff0d ]};"), "Return at evdev 28 + 8");
        assert!(k.contains("[ 0x31, 0x21, 0x1001ec7, 0x10020ac ]"), "1 ! and two characters on AltGr");
        assert!(k.contains("[ 0x32, 0x40, 0x1004f60, NoSymbol ]"));
        assert!(k.contains("modifier_map Control { <K37> };") && k.contains("modifier_map Mod4 { <K133> };") && k.contains("modifier_map Mod5 { <K108> };"));
        assert_eq!(k.matches('{').count(), k.matches('}').count());
        let mut codes: Vec<&str> = k.lines().filter(|l| l.starts_with("<K")).collect();
        let n = codes.len();
        codes.sort_unstable();
        codes.dedup();
        assert_eq!(codes.len(), n, "a keycode defined twice");
    }

    #[test]
    fn characters_sit_on_typing_keys_only() {
        assert!((0x20..=0x7e).all(|c| place(&[], c).is_some()), "all of ASCII without a keymap change");
        assert_eq!(place(&[], 'c' as u32), Some((46, false, false)));
        assert_eq!(place(&[], '!' as u32), Some((2, true, false)));
        assert_eq!(place(&[], ' ' as u32), Some((57, false, false)));
        let extra: Vec<u32> = (0..ROOM as u32).map(|i| 0x1004e00 + i).collect();
        let places: std::collections::HashSet<_> = extra.iter().map(|&s| place(&extra, s).expect("fits")).collect();
        assert_eq!(places.len(), ROOM, "each has its own place");
        assert!(places.iter().all(|&(c, _, altgr)| altgr && c <= 53));
        assert_eq!(place(&extra, 0x1005000), None);
    }

    #[test]
    fn a_full_keymap_keeps_what_the_text_needs() {
        assert_eq!(with_room(&[], &['a' as i32, '!' as i32]), None);
        assert_eq!(with_room(&[0xe9], &[0xe9]), None);
        assert_eq!(with_room(&[0xe9], &[0xdf, 0xe9, 0xdf]), Some(vec![0xe9, 0xdf]));
        let full: Vec<u32> = (0..ROOM as u32).map(|i| 0x1004e00 + i).collect();
        assert_eq!(with_room(&full, &[full[5] as i32, 0xdf]), Some(vec![full[5], 0xdf]));
    }

    #[test]
    fn long_texts_are_cut_where_the_keymap_is_full() {
        let sym = |c: char| if (c as u32) < 0x100 { c as i32 } else { (0x0100_0000 | c as u32) as i32 };
        assert_eq!(parts("plain\ntext", sym), ["plain\ntext"]);
        assert_eq!(parts("", sym), [""]);
        let long: String = (0..200u32).map(|i| char::from_u32(0x4e00 + i).unwrap()).flat_map(|c| [c, 'a']).collect();
        let cut = parts(&long, sym);
        assert_eq!(cut.concat(), long);
        assert_eq!(cut.iter().map(|p| p.chars().count()).collect::<Vec<_>>(), [2 * ROOM, 2 * ROOM, 400 - 4 * ROOM]);
    }
}
