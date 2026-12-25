//! Lab 65: can Cube list the open windows and bring a chosen one forward?
//!   list            what `screen::windows()` gives today
//!   raise ID        today's path, as `switch_back` does it: raise_window, bring_to_front, raise again
//!   tops            windows from wlr-foreign-toplevel-management
//!   top TITLE       activate the first of those with this exact title
//! Which window really came forward is what windows.py logs, not this.
use std::time::Instant;

use platform::{ax, screen};
use wayland_client::protocol::{wl_registry, wl_seat::WlSeat};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, event_created_child};
use wayland_protocols_wlr::foreign_toplevel::v1::client::{
    zwlr_foreign_toplevel_handle_v1::{self as handle, ZwlrForeignToplevelHandleV1 as Handle},
    zwlr_foreign_toplevel_manager_v1::{self as manager, ZwlrForeignToplevelManagerV1 as Manager},
};

#[derive(Default)]
struct Tops {
    manager: Option<Manager>,
    seat: Option<WlSeat>,
    list: Vec<Top>,
}

struct Top {
    handle: Handle,
    title: String,
    app: String,
    states: Vec<u32>,
}

impl Dispatch<wl_registry::WlRegistry, ()> for Tops {
    fn event(s: &mut Self, reg: &wl_registry::WlRegistry, ev: wl_registry::Event, _: &(), _: &Connection, qh: &QueueHandle<Self>) {
        if let wl_registry::Event::Global { name, interface, version } = ev {
            if interface == Manager::interface().name {
                s.manager = Some(reg.bind(name, version.min(3), qh, ()));
            } else if interface == WlSeat::interface().name && s.seat.is_none() {
                s.seat = Some(reg.bind(name, 1, qh, ()));
            }
        }
    }
}

impl Dispatch<Manager, ()> for Tops {
    fn event(s: &mut Self, _: &Manager, ev: manager::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let manager::Event::Toplevel { toplevel } = ev {
            s.list.push(Top { handle: toplevel, title: String::new(), app: String::new(), states: vec![] });
        }
    }
    event_created_child!(Tops, Manager, [manager::EVT_TOPLEVEL_OPCODE => (Handle, ())]);
}

impl Dispatch<Handle, ()> for Tops {
    fn event(s: &mut Self, h: &Handle, ev: handle::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        let Some(t) = s.list.iter_mut().find(|t| t.handle == *h) else { return };
        match ev {
            handle::Event::Title { title } => t.title = title,
            handle::Event::AppId { app_id } => t.app = app_id,
            handle::Event::State { state } => t.states = state.as_chunks::<4>().0.iter().map(|b| u32::from_ne_bytes(*b)).collect(),
            _ => {}
        }
    }
}

impl Dispatch<WlSeat, ()> for Tops {
    fn event(_: &mut Self, _: &WlSeat, _: <WlSeat as Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

fn tops() -> Result<(Tops, wayland_client::EventQueue<Tops>), String> {
    let conn = Connection::connect_to_env().map_err(|e| e.to_string())?;
    let mut q = conn.new_event_queue();
    conn.display().get_registry(&q.handle(), ());
    let mut s = Tops::default();
    for _ in 0..3 {
        q.roundtrip(&mut s).map_err(|e| e.to_string())?;
    }
    if s.manager.is_none() {
        return Err("no zwlr_foreign_toplevel_manager_v1 here".into());
    }
    Ok((s, q))
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let t = Instant::now();
    let ms = |t: Instant| t.elapsed().as_millis();
    match a.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["list"] => {
            platform::init();
            let front = ax::frontmost_pid().ok();
            let main = front.and_then(|p| screen::pick_window(p, None, ax::main_window_frame(p)));
            let all = screen::windows();
            println!("{} windows, {} ms", all.len(), ms(t));
            for w in all {
                let mark = if main.as_ref().is_some_and(|m| m.id == w.id) { "*" } else { " " };
                println!("{mark} {} pid {} {:.0}x{:.0}@{:.0},{:.0} {:?} {:?}", w.id, w.pid, w.bounds.w, w.bounds.h, w.bounds.x, w.bounds.y, ax::app_name(w.pid), w.title);
            }
        }
        // By title, as ids don't outlive a process here.
        ["raise", title] => {
            platform::init();
            let Some(w) = screen::windows().into_iter().find(|w| w.title.as_deref() == Some(title)) else { return println!("not listed") };
            let t = Instant::now();
            let raised = ax::raise_window(&w).is_ok();
            let front = ax::bring_to_front(w.pid);
            if screen::pick_window(w.pid, None, ax::main_window_frame(w.pid)).is_some_and(|f| f.id != w.id) {
                let _ = ax::raise_window(&w);
            }
            println!("raise_window {raised}, bring_to_front {front}, {} ms", ms(t));
        }
        ["tops"] => match tops() {
            Ok((s, _)) => {
                println!("{} toplevels, {} ms", s.list.len(), ms(t));
                for w in &s.list {
                    // 0 maximized, 1 minimized, 2 activated, 3 fullscreen
                    println!("{} {:?} {:?} {:?}", if w.states.contains(&2) { "*" } else { " " }, w.app, w.title, w.states);
                }
            }
            Err(e) => println!("{e}"),
        },
        ["top", title] => match tops() {
            Ok((mut s, mut q)) => {
                let Some(w) = s.list.iter().find(|w| w.title == title) else { return println!("not listed") };
                w.handle.activate(s.seat.as_ref().expect("a seat"));
                q.roundtrip(&mut s).unwrap();
                println!("activate sent, {} ms", ms(t));
            }
            Err(e) => println!("{e}"),
        },
        _ => eprintln!("list | raise TITLE | tops | top TITLE"),
    }
}
