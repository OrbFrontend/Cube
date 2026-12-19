//! Screen capture straight from wlroots-family compositors (Sway, Hyprland,
//! niri, river, Wayfire, labwc, …) with the `wlr-screencopy` protocol: no
//! portal, no share dialog, no PipeWire (lab note 15, step 5).
//!
//! Their portal backends were the weak spot: xdg-desktop-portal-wlr 0.8.1
//! dies when a stream is resumed soon after a pause, which back-to-back grabs
//! do. A screencopy frame is one request and one answer, so there is no stream
//! to pause. Any client of the session may copy the screen (Hyprland asks
//! only with `ecosystem:enforce_permissions`).
//!
//! One connection per process, kept open. Each grab copies only the region
//! asked for (`capture_output_region`), into shared memory, at the output's
//! pixel scale. The pointer isn't drawn in.

use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_buffer, wl_output, wl_registry, wl_shm, wl_shm_pool};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, delegate_noop};
use wayland_protocols::xdg::xdg_output::zv1::client::{zxdg_output_manager_v1::ZxdgOutputManagerV1, zxdg_output_v1};
use wayland_protocols_wlr::screencopy::v1::client::{zwlr_screencopy_frame_v1::{self, ZwlrScreencopyFrameV1}, zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1};

use crate::ax::Rect;

#[derive(Default)]
struct State {
    logical: Logical,
    frame: FrameState,
}

#[derive(Default)]
struct FrameState {
    /// shm buffer offered: (format, width, height, stride).
    shm: Option<(wl_shm::Format, u32, u32, u32)>,
    /// All buffer offers are in (v3), or the first offer (v1–2).
    offers_done: bool,
    y_invert: bool,
    ready: bool,
    failed: bool,
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(_: &mut Self, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}
delegate_noop!(State: ignore wl_output::WlOutput);
delegate_noop!(State: ignore wl_shm::WlShm);
delegate_noop!(State: ignore wl_shm_pool::WlShmPool);
delegate_noop!(State: ignore wl_buffer::WlBuffer);
delegate_noop!(State: ignore ZxdgOutputManagerV1);
impl Dispatch<zxdg_output_v1::ZxdgOutputV1, ()> for State {
    fn event(st: &mut Self, o: &zxdg_output_v1::ZxdgOutputV1, e: zxdg_output_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        note_logical(&mut st.logical, o, e);
    }
}

/// Logical (x, y, w, h) per xdg_output, by the xdg_output's protocol id.
pub(crate) type Logical = Vec<(u32, (i32, i32, i32, i32))>;

/// Record an xdg_output's logical position or size (also used by `vinput`).
pub(crate) fn note_logical(list: &mut Logical, o: &zxdg_output_v1::ZxdgOutputV1, e: zxdg_output_v1::Event) {
    let id = o.id().protocol_id();
    let i = match list.iter().position(|(k, _)| *k == id) {
        Some(i) => i,
        None => {
            list.push((id, (0, 0, 0, 0)));
            list.len() - 1
        }
    };
    let r = &mut list[i].1;
    match e {
        zxdg_output_v1::Event::LogicalPosition { x, y } => (r.0, r.1) = (x, y),
        zxdg_output_v1::Event::LogicalSize { width, height } => (r.2, r.3) = (width, height),
        _ => {}
    }
}
delegate_noop!(State: ignore ZwlrScreencopyManagerV1);
impl Dispatch<ZwlrScreencopyFrameV1, ()> for State {
    fn event(st: &mut Self, _: &ZwlrScreencopyFrameV1, e: zwlr_screencopy_frame_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        let f = &mut st.frame;
        match e {
            zwlr_screencopy_frame_v1::Event::Buffer { format: WEnum::Value(format), width, height, stride } => {
                // Several shm offers are possible (v3): keep the first one Cube can read.
                if f.shm.is_none() && layout(format).is_some() {
                    f.shm = Some((format, width, height, stride));
                }
            }
            zwlr_screencopy_frame_v1::Event::BufferDone => f.offers_done = true,
            zwlr_screencopy_frame_v1::Event::Flags { flags: WEnum::Value(fl) } => {
                f.y_invert = fl.contains(zwlr_screencopy_frame_v1::Flags::YInvert);
            }
            zwlr_screencopy_frame_v1::Event::Ready { .. } => f.ready = true,
            zwlr_screencopy_frame_v1::Event::Failed => f.failed = true,
            _ => {}
        }
    }
}

/// Where R, G and B sit in a 4-byte pixel, for the formats Cube reads.
/// (wl_shm formats are little-endian: ARGB8888 is B, G, R, A in memory.)
fn layout(f: wl_shm::Format) -> Option<[usize; 3]> {
    use wl_shm::Format::*;
    match f {
        Argb8888 | Xrgb8888 => Some([2, 1, 0]),
        Abgr8888 | Xbgr8888 => Some([0, 1, 2]),
        _ => None,
    }
}

struct Copier {
    conn: Connection,
    queue: EventQueue<State>,
    state: State,
    shm: wl_shm::WlShm,
    manager: ZwlrScreencopyManagerV1,
    /// wl_output and the protocol id of its xdg_output.
    outputs: Vec<(wl_output::WlOutput, u32)>,
}

static COPIER: Mutex<Option<Copier>> = Mutex::new(None);

fn open() -> Result<Copier, String> {
    let conn = Connection::connect_to_env().map_err(|e| format!("Wayland: {e}"))?;
    let (globals, mut queue) = registry_queue_init::<State>(&conn).map_err(|e| format!("Wayland: {e}"))?;
    let qh = queue.handle();
    let manager: ZwlrScreencopyManagerV1 = globals.bind(&qh, 1..=3, ()).map_err(|_| "this compositor has no wlr-screencopy".to_string())?;
    let shm: wl_shm::WlShm = globals.bind(&qh, 1..=1, ()).map_err(|e| format!("no wl_shm: {e}"))?;
    let xm: ZxdgOutputManagerV1 = globals.bind(&qh, 1..=3, ()).map_err(|_| "this compositor has no xdg-output".to_string())?;
    let mut outputs = vec![];
    for g in globals.contents().clone_list().iter().filter(|g| g.interface == "wl_output") {
        let out: wl_output::WlOutput = globals.registry().bind(g.name, g.version.min(4), &qh, ());
        let xo = xm.get_xdg_output(&out, &qh, ());
        outputs.push((out, xo.id().protocol_id()));
    }
    let mut state = State::default();
    queue.roundtrip(&mut state).map_err(|e| format!("Wayland: {e}"))?;
    Ok(Copier { conn, queue, state, shm, manager, outputs })
}

impl Copier {
    /// An output's place, global logical pixels.
    fn logical(&self, xdg_id: u32) -> Option<Rect> {
        let (_, (x, y, w, h)) = *self.state.logical.iter().find(|(k, _)| *k == xdg_id)?;
        (w > 0 && h > 0).then_some(Rect { x: x as f64, y: y as f64, w: w as f64, h: h as f64 })
    }

    fn outputs(&self) -> Vec<Rect> {
        self.outputs.iter().filter_map(|(_, id)| self.logical(*id)).collect()
    }

    /// Copy the region (output-local logical pixels) of `out`: (width, height, RGBA).
    fn copy(&mut self, out: &wl_output::WlOutput, rx: i32, ry: i32, rw: i32, rh: i32) -> Result<(usize, usize, Vec<u8>), String> {
        let qh = self.queue.handle();
        let wl = |e: wayland_client::DispatchError| format!("Wayland: {e}");
        self.state.frame = FrameState::default();
        let frame = self.manager.capture_output_region(0, out, rx, ry, rw, rh, &qh, ());
        let deadline = Instant::now() + Duration::from_secs(2);
        let wait = |c: &mut Copier, done: fn(&FrameState) -> bool| -> Result<(), String> {
            while !done(&c.state.frame) && !c.state.frame.failed {
                if Instant::now() > deadline {
                    return Err("the compositor didn't answer the screen copy".into());
                }
                c.queue.blocking_dispatch(&mut c.state).map_err(wl)?;
            }
            Ok(())
        };
        // v1–2 send no buffer_done: the first shm offer is the only one.
        let v3 = self.manager.version() >= 3;
        let r = (|| {
            wait(self, if v3 { |f| f.offers_done } else { |f| f.shm.is_some() })?;
            if self.state.frame.failed {
                return Err("the compositor refused the screen copy".to_string());
            }
            let (format, w, h, stride) = self.state.frame.shm.ok_or("no shared-memory format Cube can read (only GPU buffers offered)")?;
            let size = stride as usize * h as usize;
            let fd = unsafe { libc::memfd_create(c"cube-screencopy".as_ptr(), libc::MFD_CLOEXEC) };
            if fd < 0 {
                return Err("memfd_create failed".to_string());
            }
            let fd = unsafe { OwnedFd::from_raw_fd(fd) };
            let file = std::fs::File::from(fd.try_clone().map_err(|e| e.to_string())?);
            file.set_len(size as u64).map_err(|e| e.to_string())?;
            let pool = self.shm.create_pool(fd.as_fd(), size as i32, &qh, ());
            let buffer = pool.create_buffer(0, w as i32, h as i32, stride as i32, format, &qh, ());
            frame.copy(&buffer);
            let done = wait(self, |f| f.ready);
            buffer.destroy();
            pool.destroy();
            done?;
            if self.state.frame.failed {
                return Err("the screen copy failed".to_string());
            }
            let map = unsafe { libc::mmap(std::ptr::null_mut(), size, libc::PROT_READ, libc::MAP_SHARED, fd.as_raw_fd(), 0) };
            if map == libc::MAP_FAILED {
                return Err("mmap of the screen copy failed".to_string());
            }
            let src = unsafe { std::slice::from_raw_parts(map as *const u8, size) };
            let rgba = to_rgba(src, w as usize, h as usize, stride as usize, layout(format).expect("chosen readable"), self.state.frame.y_invert);
            unsafe { libc::munmap(map, size) };
            Ok((w as usize, h as usize, rgba))
        })();
        frame.destroy();
        let _ = self.conn.flush();
        r
    }
}

/// 4-byte pixels at `rgb` offsets, rows `stride` apart (bottom-up if `y_invert`), to RGBA.
fn to_rgba(src: &[u8], w: usize, h: usize, stride: usize, rgb: [usize; 3], y_invert: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(w * h * 4);
    for row in 0..h {
        let r = if y_invert { h - 1 - row } else { row };
        for px in src[r * stride..r * stride + w * 4].as_chunks::<4>().0 {
            out.extend_from_slice(&[px[rgb[0]], px[rgb[1]], px[rgb[2]], 255]);
        }
    }
    out
}

/// Run `f` with the connection, opening it on first use; a failure drops it,
/// so the next call reconnects (outputs may have changed).
fn with<T>(f: impl FnOnce(&mut Copier) -> Result<T, String>) -> Result<T, String> {
    with_conn(&COPIER, open, f)
}

/// Run `f` with the Wayland connection in `slot` (also `vinput`'s), opening it
/// on first use; a failure drops it, so the next call reconnects.
pub(crate) fn with_conn<C, T>(slot: &Mutex<Option<C>>, open: fn() -> Result<C, String>, f: impl FnOnce(&mut C) -> Result<T, String>) -> Result<T, String> {
    let mut g = slot.lock().unwrap();
    if g.is_none() {
        *g = Some(open()?);
    }
    let r = f(g.as_mut().expect("opened"));
    if r.is_err() {
        *g = None;
    }
    r
}

/// Can Cube copy the screen directly here? (Decided once; `CUBE_CAPTURE=portal`
/// says no, for testing the portal on these compositors.)
pub(crate) fn available() -> bool {
    static A: OnceLock<bool> = OnceLock::new();
    *A.get_or_init(|| {
        if std::env::var("CUBE_CAPTURE").is_ok_and(|v| v == "portal") || std::env::var_os("WAYLAND_DISPLAY").is_none() {
            return false;
        }
        with(|c| if c.outputs().is_empty() { Err("no outputs".into()) } else { Ok(()) }).is_ok()
    })
}

/// The outputs' places (global logical pixels) on any compositor with
/// xdg-output, screencopy or not: a connection of its own, closed after.
pub(crate) fn output_places() -> Result<Vec<Rect>, String> {
    let conn = Connection::connect_to_env().map_err(|e| format!("Wayland: {e}"))?;
    let (globals, mut queue) = registry_queue_init::<State>(&conn).map_err(|e| format!("Wayland: {e}"))?;
    let qh = queue.handle();
    let xm: ZxdgOutputManagerV1 = globals.bind(&qh, 1..=3, ()).map_err(|_| "this compositor has no xdg-output".to_string())?;
    let ids: Vec<u32> = globals
        .contents()
        .clone_list()
        .iter()
        .filter(|g| g.interface == "wl_output")
        .map(|g| {
            let out: wl_output::WlOutput = globals.registry().bind(g.name, g.version.min(4), &qh, ());
            xm.get_xdg_output(&out, &qh, ()).id().protocol_id()
        })
        .collect();
    let mut state = State::default();
    queue.roundtrip(&mut state).map_err(|e| format!("Wayland: {e}"))?;
    Ok(state.logical.iter().filter(|(id, r)| ids.contains(id) && r.2 > 0 && r.3 > 0).map(|(_, r)| Rect { x: r.0 as f64, y: r.1 as f64, w: r.2 as f64, h: r.3 as f64 }).collect())
}

/// The outputs, global logical pixels.
pub(crate) fn outputs() -> Result<Vec<Rect>, String> {
    with(|c| Ok(c.outputs()))
}

/// Capture the global rect (logical pixels), clipped to the output holding its
/// centre: (width, height, RGBA) at that output's pixel scale.
pub(crate) fn capture(x: f64, y: f64, w: f64, h: f64) -> Result<(usize, usize, Vec<u8>), String> {
    with(|c| {
        let (cx, cy) = (x + w / 2.0, y + h / 2.0);
        let (wl_out, o) = c
            .outputs
            .iter()
            .filter_map(|(out, id)| c.logical(*id).map(|o| (out.clone(), o)))
            .min_by_key(|(_, o)| !o.contains(cx, cy))
            .ok_or("no outputs")?;
        let x0 = (x - o.x).clamp(0.0, o.w).round() as i32;
        let y0 = (y - o.y).clamp(0.0, o.h).round() as i32;
        let x1 = (x + w - o.x).clamp(0.0, o.w).round() as i32;
        let y1 = (y + h - o.y).clamp(0.0, o.h).round() as i32;
        if x1 <= x0 || y1 <= y0 {
            return Err("the region is off screen".into());
        }
        c.copy(&wl_out, x0, y0, x1 - x0, y1 - y0)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_and_flips() {
        // 2×2 XRGB8888 (B, G, R, X in memory), stride 12 (4 bytes padding).
        let src = [1, 2, 3, 0, 4, 5, 6, 0, 9, 9, 9, 9, 7, 8, 9, 0, 10, 11, 12, 0, 9, 9, 9, 9];
        let up = to_rgba(&src, 2, 2, 12, [2, 1, 0], false);
        assert_eq!(up, [3, 2, 1, 255, 6, 5, 4, 255, 9, 8, 7, 255, 12, 11, 10, 255]);
        let down = to_rgba(&src, 2, 2, 12, [2, 1, 0], true);
        assert_eq!(&down[..8], &[9, 8, 7, 255, 12, 11, 10, 255]);
        assert_eq!(layout(wl_shm::Format::Xbgr8888), Some([0, 1, 2]));
        assert_eq!(layout(wl_shm::Format::Rgb565), None);
    }
}
