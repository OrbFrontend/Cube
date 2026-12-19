//! Lab 27 (#6, #7): a keyboard reader for Xvfb that plays its own EWMH window
//! manager (so `cube type --pid` finds it focused) and reads keys like an Xlib
//! app: a MappingNotify refetches the mapping *as the server has it when the
//! event is handled*, as XRefreshKeyboardMapping does. `reader DELAY_MS`
//! sleeps that long before handling each event (a busy app), and after 2 s
//! without keys (6 s if none came) prints what it read, with the modifiers seen.
use std::time::Duration;
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{self, AtomEnum, ConnectionExt as _, CreateWindowAux, EventMask, PropMode};
use x11rb::protocol::Event;
use x11rb::wrapper::ConnectionExt as _;

fn main() {
    let delay: u64 = std::env::args().nth(1).and_then(|a| a.parse().ok()).unwrap_or(0);
    let (c, screen) = x11rb::connect(None).expect("connect");
    let root = c.setup().roots[screen].root;
    let atom = |n: &str| c.intern_atom(false, n.as_bytes()).unwrap().reply().unwrap().atom;
    let w = c.generate_id().unwrap();
    c.create_window(0, w, root, 0, 0, 400, 300, 0, xproto::WindowClass::INPUT_OUTPUT, 0,
        &CreateWindowAux::new().event_mask(EventMask::KEY_PRESS | EventMask::KEY_RELEASE)).unwrap();
    c.change_property32(PropMode::REPLACE, w, atom("_NET_WM_PID"), AtomEnum::CARDINAL, &[std::process::id()]).unwrap();
    for (name, value) in [("_NET_SUPPORTING_WM_CHECK", w), ("_NET_CLIENT_LIST", w), ("_NET_CLIENT_LIST_STACKING", w), ("_NET_ACTIVE_WINDOW", w)] {
        let ty = if name == "_NET_ACTIVE_WINDOW" || name.starts_with("_NET_CLIENT") || name == "_NET_SUPPORTING_WM_CHECK" { AtomEnum::WINDOW } else { AtomEnum::CARDINAL };
        c.change_property32(PropMode::REPLACE, root, atom(name), ty, &[value]).unwrap();
    }
    c.change_property32(PropMode::REPLACE, w, atom("_NET_SUPPORTING_WM_CHECK"), AtomEnum::WINDOW, &[w]).unwrap();
    c.map_window(w).unwrap();
    c.sync().unwrap();
    c.set_input_focus(xproto::InputFocus::POINTER_ROOT, w, x11rb::CURRENT_TIME).unwrap();
    c.sync().unwrap();
    let (min, max) = (c.setup().min_keycode, c.setup().max_keycode);
    let fetch = || {
        let r = c.get_keyboard_mapping(min, max - min + 1).unwrap().reply().unwrap();
        (r.keysyms_per_keycode as usize, r.keysyms)
    };
    let mut map = fetch();
    println!("ready {}", std::process::id());
    let mut out = String::new();
    let mut mods = String::new();
    let mut last = std::time::Instant::now();
    let mut seen = false;
    loop {
        let Some(ev) = c.poll_for_event().unwrap() else {
            if (seen && last.elapsed() > Duration::from_secs(2)) || (!seen && last.elapsed() > Duration::from_secs(6)) {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
            continue;
        };
        std::thread::sleep(Duration::from_millis(delay));
        match ev {
            Event::MappingNotify(_) => map = fetch(),
            Event::KeyPress(k) => {
                seen = true;
                last = std::time::Instant::now();
                let (per, syms) = &map;
                let i = (k.detail - min) as usize * per;
                let shift = u16::from(k.state) & 1 != 0;
                let sym = if shift && syms[i + 1] != 0 { syms[i + 1] } else { syms[i] };
                let ch = match sym {
                    0 => '∅',
                    0xff0d => '⏎',
                    s if s & 0xff00_0000 == 0x0100_0000 => char::from_u32(s & 0xff_ffff).unwrap_or('?'),
                    s if s < 0x100 => char::from_u32(s).unwrap_or('?'),
                    0x20ac => '€',
                    0xffe1 | 0xffe2 | 0xffe3 | 0xffe4 => continue,
                    _ => '?',
                };
                out.push(ch);
                let m = u16::from(k.state) & !1;
                if m != 0 {
                    mods.push_str(&format!("{ch}:{m:#x} "));
                }
            }
            _ => {}
        }
    }
    println!("read {out:?}");
    if !mods.is_empty() {
        println!("modifiers {mods}");
    }
}
