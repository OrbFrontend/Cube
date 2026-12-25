//! The open windows on compositors with `wlr-foreign-toplevel-management`
//! (Sway, labwc, niri, …): titles, app ids, which one is active, and a way to
//! activate one. It gives no pids and no positions. With it Cube can list and
//! raise windows on the generic route, also those of apps without
//! accessibility (lab note 65).
//!
//! One connection stays open on a thread of its own, so that a window keeps
//! its number however its title changes.

use std::sync::{Mutex, OnceLock};

use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_registry, wl_seat::WlSeat};
use wayland_client::{Connection, Dispatch, QueueHandle, delegate_noop, event_created_child};
use wayland_protocols_wlr::foreign_toplevel::v1::client::{
    zwlr_foreign_toplevel_handle_v1::{self as handle, ZwlrForeignToplevelHandleV1 as Handle},
    zwlr_foreign_toplevel_manager_v1::{self as manager, ZwlrForeignToplevelManagerV1 as Manager},
};

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Top {
    /// Counts up from 1; never reused.
    pub serial: i32,
    pub title: String,
    pub app: String,
    pub active: bool,
    pub minimized: bool,
}

struct Entry {
    handle: Handle,
    /// As of the last `done`; None before the first.
    shown: Option<Top>,
    next: Top,
}

/// What the thread keeps up to date; None once the connection is gone.
struct Open {
    conn: Connection,
    seat: WlSeat,
    list: Vec<Entry>,
}

static OPEN: Mutex<Option<Open>> = Mutex::new(None);

struct State {
    serial: i32,
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(_: &mut Self, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}
delegate_noop!(State: ignore WlSeat);

impl Dispatch<Manager, ()> for State {
    fn event(s: &mut Self, _: &Manager, e: manager::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        let manager::Event::Toplevel { toplevel } = e else { return };
        s.serial += 1;
        if let Some(o) = OPEN.lock().unwrap().as_mut() {
            o.list.push(Entry { handle: toplevel, shown: None, next: Top { serial: s.serial, ..Default::default() } });
        }
    }
    event_created_child!(State, Manager, [manager::EVT_TOPLEVEL_OPCODE => (Handle, ())]);
}

impl Dispatch<Handle, ()> for State {
    fn event(_: &mut Self, h: &Handle, e: handle::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        let mut open = OPEN.lock().unwrap();
        let Some(list) = open.as_mut().map(|o| &mut o.list) else { return };
        let Some(i) = list.iter().position(|w| w.handle == *h) else { return };
        let w = &mut list[i];
        match e {
            handle::Event::Title { title } => w.next.title = title,
            handle::Event::AppId { app_id } => w.next.app = app_id,
            handle::Event::State { state } => {
                let has = |s: handle::State| state.as_chunks::<4>().0.iter().any(|b| u32::from_ne_bytes(*b) == s as u32);
                (w.next.active, w.next.minimized) = (has(handle::State::Activated), has(handle::State::Minimized));
            }
            handle::Event::Done => w.shown = Some(w.next.clone()),
            handle::Event::Closed => {
                list.remove(i).handle.destroy();
            }
            _ => {}
        }
    }
}

/// Follow the windows on a thread of its own. False where the compositor
/// doesn't offer them.
fn start() -> bool {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let run = || -> Result<(), String> {
            let conn = Connection::connect_to_env().map_err(|e| e.to_string())?;
            let (globals, mut queue) = registry_queue_init::<State>(&conn).map_err(|e| e.to_string())?;
            let qh = queue.handle();
            let seat: WlSeat = globals.bind(&qh, 1..=1, ()).map_err(|e| e.to_string())?;
            // Before the manager: it answers with the windows.
            *OPEN.lock().unwrap() = Some(Open { conn: conn.clone(), seat, list: vec![] });
            let _manager: Manager = globals.bind(&qh, 1..=3, ()).map_err(|e| e.to_string())?;
            let mut st = State { serial: 0 };
            // The windows, then what each is.
            for _ in 0..2 {
                queue.roundtrip(&mut st).map_err(|e| e.to_string())?;
            }
            let _ = tx.send(true);
            loop {
                queue.blocking_dispatch(&mut st).map_err(|e| e.to_string())?;
            }
        };
        if run().is_err() {
            *OPEN.lock().unwrap() = None;
            let _ = tx.send(false);
        }
    });
    rx.recv().unwrap_or(false)
}

/// The open windows, minimized ones included, in no particular order. None
/// where the compositor doesn't tell.
pub(crate) fn list() -> Option<Vec<Top>> {
    static STARTED: OnceLock<bool> = OnceLock::new();
    if !*STARTED.get_or_init(start) {
        return None;
    }
    Some(OPEN.lock().unwrap().as_ref()?.list.iter().filter_map(|w| w.shown.clone()).collect())
}

/// Bring this window to the front, switching workspace if needed. True once
/// the compositor says it is the active one.
pub(crate) fn activate(serial: i32) -> bool {
    let sent = OPEN.lock().unwrap().as_ref().is_some_and(|o| {
        let Some(w) = o.list.iter().find(|w| w.next.serial == serial) else { return false };
        w.handle.activate(&o.seat);
        o.conn.flush().is_ok()
    });
    let active = || list().is_some_and(|l| l.iter().any(|w| w.serial == serial && w.active));
    sent && cube_frame::wait_until(std::time::Duration::from_millis(500), std::time::Duration::from_millis(5), active)
}
