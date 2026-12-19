//! X11 backend probe (pure-Rust x11rb, no libX11): EWMH window list with pids and
//! geometry, active window, pointer, root capture cost, XTest motion, XScreenSaver
//! idle time, and XInput2 raw events (what macOS's event tap gives: keys included).
use std::time::{Duration, Instant};
use x11rb::connection::Connection;
use x11rb::protocol::xinput::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{self, AtomEnum, ConnectionExt as _, ImageFormat};
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::protocol::screensaver::ConnectionExt as _;
use x11rb::protocol::Event;
use x11rb::wrapper::ConnectionExt as _;

fn atom(c: &impl Connection, n: &str) -> u32 { c.intern_atom(false, n.as_bytes()).unwrap().reply().unwrap().atom }

fn main() {
    let (c, screen) = x11rb::connect(None).expect("connect");
    let root = c.setup().roots[screen].root;
    let (rw, rh) = (c.setup().roots[screen].width_in_pixels, c.setup().roots[screen].height_in_pixels);
    println!("display {:?} root {rw}x{rh} vendor {}", std::env::var("DISPLAY"), String::from_utf8_lossy(&c.setup().vendor));
    let stacking = atom(&c, "_NET_CLIENT_LIST_STACKING");
    let pid_a = atom(&c, "_NET_WM_PID");
    let name_a = atom(&c, "_NET_WM_NAME");
    let utf8 = atom(&c, "UTF8_STRING");
    let active_a = atom(&c, "_NET_ACTIVE_WINDOW");
    let wm = c.get_property(false, root, atom(&c, "_NET_SUPPORTING_WM_CHECK"), AtomEnum::WINDOW, 0, 1).unwrap().reply().unwrap();
    println!("EWMH WM present: {}", wm.value32().and_then(|mut v| v.next()).is_some());

    let t = Instant::now();
    let list: Vec<u32> = c.get_property(false, root, stacking, AtomEnum::WINDOW, 0, 1024).unwrap().reply().unwrap().value32().map(|v| v.collect()).unwrap_or_default();
    for w in list.iter().rev() {
        let pid = c.get_property(false, *w, pid_a, AtomEnum::CARDINAL, 0, 1).unwrap().reply().ok().and_then(|r| r.value32().and_then(|mut v| v.next()));
        let name = c.get_property(false, *w, name_a, utf8, 0, 256).unwrap().reply().map(|r| String::from_utf8_lossy(&r.value).into_owned()).unwrap_or_default();
        let g = c.get_geometry(*w).unwrap().reply().unwrap();
        let p = c.translate_coordinates(*w, root, 0, 0).unwrap().reply().unwrap();
        println!("  window {w:#x} pid {pid:?} {name:?} at ({}, {}) {}x{}", p.dst_x, p.dst_y, g.width, g.height);
    }
    let active = c.get_property(false, root, active_a, AtomEnum::WINDOW, 0, 1).unwrap().reply().unwrap().value32().and_then(|mut v| v.next());
    println!("window list in {:?}; active {active:?}", t.elapsed());

    // Capture: root GetImage, full size.
    for _ in 0..2 {
        let t = Instant::now();
        let img = c.get_image(ImageFormat::Z_PIXMAP, root, 0, 0, rw, rh, !0).unwrap().reply().unwrap();
        println!("GetImage root {}x{} depth {} {} bytes in {:?}", rw, rh, img.depth, img.data.len(), t.elapsed());
    }

    // XTest motion, then read it back.
    c.xtest_fake_input(xproto::MOTION_NOTIFY_EVENT, 0, 0, root, 123, 45, 0).unwrap();
    c.sync().unwrap();
    let q = c.query_pointer(root).unwrap().reply().unwrap();
    println!("XTest motion -> pointer now ({}, {})", q.root_x, q.root_y);

    match c.screensaver_query_info(root).unwrap().reply() {
        Ok(i) => println!("XScreenSaver idle {} ms", i.ms_since_user_input),
        Err(e) => println!("XScreenSaver: {e}"),
    }

    // XI2 raw events on the root: keys and buttons from every device, without grabbing.
    let v = c.xinput_xi_query_version(2, 2).unwrap().reply().unwrap();
    println!("XInput {}.{}", v.major_version, v.minor_version);
    let mask = xinput::XIEventMask::RAW_KEY_PRESS | xinput::XIEventMask::RAW_BUTTON_PRESS | xinput::XIEventMask::RAW_MOTION;
    c.xinput_xi_select_events(root, &[xinput::EventMask { deviceid: 1 /* AllMaster */, mask: vec![mask] }]).unwrap();
    c.flush().unwrap();
    // Generate a key and a click with XTest and see them arrive as raw events.
    c.xtest_fake_input(xproto::KEY_PRESS_EVENT, 9 /* Escape */, 0, root, 0, 0, 0).unwrap();
    c.xtest_fake_input(xproto::KEY_RELEASE_EVENT, 9, 0, root, 0, 0, 0).unwrap();
    c.xtest_fake_input(xproto::BUTTON_PRESS_EVENT, 1, 0, root, 0, 0, 0).unwrap();
    c.xtest_fake_input(xproto::BUTTON_RELEASE_EVENT, 1, 0, root, 0, 0, 0).unwrap();
    c.flush().unwrap();
    let end = Instant::now() + Duration::from_millis(500);
    while Instant::now() < end {
        match c.poll_for_event().unwrap() {
            Some(Event::XinputRawKeyPress(e)) => println!("raw key press detail {} (9 = Escape) source {}", e.detail, e.sourceid),
            Some(Event::XinputRawButtonPress(e)) => println!("raw button press {} source {}", e.detail, e.sourceid),
            Some(Event::XinputRawMotion(_)) => {}
            Some(_) => {}
            None => std::thread::sleep(Duration::from_millis(10)),
        }
    }
}
