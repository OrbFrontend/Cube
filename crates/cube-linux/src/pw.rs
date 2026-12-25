//! A PipeWire video consumer for the ScreenCast portal's streams, with
//! libpipewire loaded at runtime (`dlopen`): no headers, bindgen or clang at
//! build time, and any desktop that offers screen sharing has the library.
//! The SPA pods it needs (a format offer, buffer types, cursor metadata) are
//! built by hand; their layout is stable ABI (lab note 15).
//!
//! A stream stays connected but inactive between grabs: a paused stream costs
//! nothing, and resuming it delivers a frame in 5–7 ms on KWin.
//!
//! Except with the wlroots-family portals (`Remote::connect(_, true)`):
//! xdg-desktop-portal-wlr 0.8.1 dies ("session already has a frame object")
//! when a paused stream resumes before the frame it had asked the compositor
//! for came in, and that frame only comes when something on screen changes,
//! so no wait makes a resume safe. xdg-desktop-portal-hyprland 1.3 sends no
//! frame after a resume at all. Their streams run all the time instead, and
//! every frame is copied: both send frames only when the screen changes, so
//! a still screen costs nothing, and the last frame is the screen as it is
//! (lab note 15). The first frame also waits for a change on screen.
//!
//! GNOME draws the whole screen for a stream that resumes, but with several
//! monitors it can hold that frame back for seconds, or send only the
//! pointer's place. Pausing and resuming again gets it (opensky 9cc6c00).

#![allow(clippy::missing_safety_doc)]

use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::os::fd::{IntoRawFd, OwnedFd};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

type P = *mut c_void;

struct Lib {
    init: unsafe extern "C" fn(*mut c_int, *mut *mut *mut c_char),
    tl_new: unsafe extern "C" fn(*const c_char, P) -> P,
    tl_get_loop: unsafe extern "C" fn(P) -> P,
    tl_start: unsafe extern "C" fn(P) -> c_int,
    tl_lock: unsafe extern "C" fn(P),
    tl_unlock: unsafe extern "C" fn(P),
    context_new: unsafe extern "C" fn(P, P, usize) -> P,
    connect_fd: unsafe extern "C" fn(P, c_int, P, usize) -> P,
    props_new_string: unsafe extern "C" fn(*const c_char) -> P,
    stream_new: unsafe extern "C" fn(P, *const c_char, P) -> P,
    add_listener: unsafe extern "C" fn(P, *mut SpaHook, *const StreamEvents, P),
    stream_connect: unsafe extern "C" fn(P, u32, u32, u32, *const *const u8, u32) -> c_int,
    dequeue: unsafe extern "C" fn(P) -> *mut PwBuffer,
    queue: unsafe extern "C" fn(P, *mut PwBuffer) -> c_int,
    update_params: unsafe extern "C" fn(P, *const *const u8, u32) -> c_int,
    set_active: unsafe extern "C" fn(P, bool) -> c_int,
}

// The handles are only used under the thread loop's lock or from its thread.
unsafe impl Send for Lib {}
unsafe impl Sync for Lib {}

fn lib() -> Result<&'static Lib, String> {
    static LIB: OnceLock<Result<Lib, String>> = OnceLock::new();
    LIB.get_or_init(|| unsafe {
        let h = libc::dlopen(c"libpipewire-0.3.so.0".as_ptr(), libc::RTLD_NOW);
        if h.is_null() {
            return Err("libpipewire-0.3.so.0 isn't installed (it comes with PipeWire, which screen sharing needs)".into());
        }
        fn sym<T>(h: P, name: &str) -> Result<T, String> {
            let c = CString::new(name).expect("no NUL");
            let f = unsafe { libc::dlsym(h, c.as_ptr()) };
            if f.is_null() {
                return Err(format!("libpipewire lacks {name}"));
            }
            Ok(unsafe { std::mem::transmute_copy(&f) })
        }
        let lib = Lib {
            init: sym(h, "pw_init")?,
            tl_new: sym(h, "pw_thread_loop_new")?,
            tl_get_loop: sym(h, "pw_thread_loop_get_loop")?,
            tl_start: sym(h, "pw_thread_loop_start")?,
            tl_lock: sym(h, "pw_thread_loop_lock")?,
            tl_unlock: sym(h, "pw_thread_loop_unlock")?,
            context_new: sym(h, "pw_context_new")?,
            connect_fd: sym(h, "pw_context_connect_fd")?,
            props_new_string: sym(h, "pw_properties_new_string")?,
            stream_new: sym(h, "pw_stream_new")?,
            add_listener: sym(h, "pw_stream_add_listener")?,
            stream_connect: sym(h, "pw_stream_connect")?,
            dequeue: sym(h, "pw_stream_dequeue_buffer")?,
            queue: sym(h, "pw_stream_queue_buffer")?,
            update_params: sym(h, "pw_stream_update_params")?,
            set_active: sym(h, "pw_stream_set_active")?,
        };
        (lib.init)(std::ptr::null_mut(), std::ptr::null_mut());
        Ok(lib)
    })
    .as_ref()
    .map_err(Clone::clone)
}

// ---- C structs (pipewire/stream.h, spa/buffer/*.h, spa/utils/hook.h) ----------

#[repr(C)]
struct SpaHook([usize; 6]);

#[repr(C)]
struct StreamEvents {
    version: u32,
    destroy: Option<unsafe extern "C" fn(P)>,
    state_changed: Option<unsafe extern "C" fn(P, c_int, c_int, *const c_char)>,
    control_info: Option<unsafe extern "C" fn(P, u32, P)>,
    io_changed: Option<unsafe extern "C" fn(P, u32, P, u32)>,
    param_changed: Option<unsafe extern "C" fn(P, u32, *const u8)>,
    add_buffer: Option<unsafe extern "C" fn(P, P)>,
    remove_buffer: Option<unsafe extern "C" fn(P, P)>,
    process: Option<unsafe extern "C" fn(P)>,
    drained: Option<unsafe extern "C" fn(P)>,
    command: Option<unsafe extern "C" fn(P, P)>,
    trigger_done: Option<unsafe extern "C" fn(P)>,
}

#[repr(C)]
struct PwBuffer {
    buffer: *mut SpaBuffer,
}
#[repr(C)]
struct SpaBuffer {
    n_metas: u32,
    n_datas: u32,
    metas: *mut SpaMeta,
    datas: *mut SpaData,
}
#[repr(C)]
struct SpaMeta {
    kind: u32,
    size: u32,
    data: P,
}
#[repr(C)]
struct SpaData {
    kind: u32,
    flags: u32,
    fd: i64,
    mapoffset: u32,
    maxsize: u32,
    data: P,
    chunk: *mut SpaChunk,
}
#[repr(C)]
struct SpaChunk {
    offset: u32,
    size: u32,
    stride: i32,
    flags: i32,
}

// ---- SPA pods: u32 words, each value's body padded to 8 bytes -----------------

const T_ID: u32 = 3;
const T_INT: u32 = 4;
const T_RECT: u32 = 10;
const T_FRAC: u32 = 11;
const T_OBJECT: u32 = 15;
const T_CHOICE: u32 = 19;
const CHOICE_RANGE: u32 = 1;
const CHOICE_ENUM: u32 = 3;
const CHOICE_FLAGS: u32 = 4;

const OBJ_FORMAT: u32 = 0x40003;
const OBJ_BUFFERS: u32 = 0x40004;
const OBJ_META: u32 = 0x40005;
const PARAM_ENUM_FORMAT: u32 = 3;
const PARAM_FORMAT: u32 = 4;
const PARAM_BUFFERS: u32 = 5;
const PARAM_META: u32 = 6;
const KEY_VIDEO_FORMAT: u32 = 0x20001;
const KEY_VIDEO_SIZE: u32 = 0x20003;

/// SPA_VIDEO_FORMAT_* values Cube accepts: 4 bytes per pixel, or packed 3
/// (xdg-desktop-portal-wlr offers only `RGB` in shared memory when the
/// compositor's screencopy is 24-bit, lab note 15).
const RGBX: u32 = 7;
const BGRX: u32 = 8;
const RGBA: u32 = 11;
const BGRA: u32 = 12;
const RGB: u32 = 15;
const BGR: u32 = 16;

/// Bytes per pixel, and where red and blue are in a pixel.
fn layout(format: u32) -> (usize, usize, usize) {
    match format {
        BGRX | BGRA => (4, 2, 0),
        RGB => (3, 0, 2),
        BGR => (3, 2, 0),
        _ => (4, 0, 2),
    }
}
const META_CURSOR: u32 = 5;
const CHUNK_CORRUPTED: i32 = 1;
/// A place outside every frame: the pointer isn't on this stream's monitor.
const ELSEWHERE: (i32, i32) = (-1, -1);
/// How long GNOME gets to send a frame before the stream is resumed again.
const AGAIN: Duration = Duration::from_millis(150);

/// Whose streams these are, where they differ.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Source {
    Gnome,
    /// Streams that can't be paused: they run all the time (see the module comment).
    Unpausable,
    Other,
}

/// Where a frame says the pointer is. ID 0 is no news on KWin, which keeps
/// what was known (None); GNOME sends it while the pointer is on another monitor.
fn pointer_in(id: u32, at: (i32, i32), source: Source) -> Option<(i32, i32)> {
    match id {
        0 => (source == Source::Gnome).then_some(ELSEWHERE),
        _ => Some(at),
    }
}
const DATA_MEMPTR: u32 = 1;
const DATA_MEMFD: u32 = 2;
const DATA_FLAG_READABLE: u32 = 1;

#[derive(Default)]
struct Pod(Vec<u32>);

impl Pod {
    fn pad(&mut self) {
        if self.0.len() % 2 == 1 {
            self.0.push(0);
        }
    }
    fn value(&mut self, ty: u32, words: &[u32]) {
        self.0.extend([4 * words.len() as u32, ty]);
        self.0.extend(words);
        self.pad();
    }
    fn choice(&mut self, kind: u32, child_ty: u32, child_words: usize, values: &[u32]) {
        self.0.extend([16 + 4 * values.len() as u32, T_CHOICE, kind, 0, 4 * child_words as u32, child_ty]);
        self.0.extend(values);
        self.pad();
    }
    fn prop(&mut self, key: u32) {
        self.0.extend([key, 0]);
    }
    fn object(obj_ty: u32, id: u32, body: impl FnOnce(&mut Pod)) -> Vec<u8> {
        let mut p = Pod(vec![0, T_OBJECT, obj_ty, id]);
        body(&mut p);
        p.0[0] = 4 * (p.0.len() as u32 - 2);
        p.0.iter().flat_map(|w| w.to_le_bytes()).collect()
    }
}

/// Raw video, 4-byte formats only, any size; no DMA-BUF modifiers, so the
/// compositor sends shared memory Cube can read directly.
fn enum_format() -> Vec<u8> {
    Pod::object(OBJ_FORMAT, PARAM_ENUM_FORMAT, |p| {
        p.prop(1);
        p.value(T_ID, &[2]); // mediaType: video
        p.prop(2);
        p.value(T_ID, &[1]); // mediaSubtype: raw
        p.prop(KEY_VIDEO_FORMAT);
        p.choice(CHOICE_ENUM, T_ID, 1, &[BGRX, BGRX, BGRA, RGBX, RGBA, RGB, BGR]);
        p.prop(KEY_VIDEO_SIZE);
        p.choice(CHOICE_RANGE, T_RECT, 2, &[1920, 1080, 1, 1, 16384, 16384]);
        p.prop(0x20004);
        p.value(T_FRAC, &[0, 1]); // framerate: variable
        // No maxFramerate: the stream is paused between grabs anyway, and
        // xdg-desktop-portal-wlr's default offer is an empty range (1/1..0/1)
        // that no stated range intersects (lab note 15).
    })
}

fn buffers_param() -> Vec<u8> {
    Pod::object(OBJ_BUFFERS, PARAM_BUFFERS, |p| {
        p.prop(6); // dataType
        p.choice(CHOICE_FLAGS, T_INT, 1, &[(1 << DATA_MEMPTR) | (1 << DATA_MEMFD)]);
    })
}

/// Cursor metadata. The size must be a range: a fixed size isn't negotiated.
fn cursor_meta_param() -> Vec<u8> {
    let size = |n: u32| 28 + 20 + n * n * 4; // spa_meta_cursor + spa_meta_bitmap + n×n RGBA
    Pod::object(OBJ_META, PARAM_META, |p| {
        p.prop(1);
        p.value(T_ID, &[META_CURSOR]);
        p.prop(2);
        p.choice(CHOICE_RANGE, T_INT, 1, &[size(64), size(1), size(512)]);
    })
}

/// (format, width, height) of a negotiated Format object.
fn parse_format(pod: &[u8]) -> Option<(u32, usize, usize)> {
    let w = |off: usize| pod.get(off..off + 4).map(|b| u32::from_le_bytes(b.try_into().expect("4 bytes")));
    if w(4)? != T_OBJECT {
        return None;
    }
    let end = (8 + w(0)? as usize).min(pod.len());
    let (mut off, mut fmt, mut size) = (16usize, None, None);
    while off + 16 <= end {
        let (key, vsize, vty) = (w(off)?, w(off + 8)? as usize, w(off + 12)?);
        let (mut body, mut ty) = (off + 16, vty);
        if vty == T_CHOICE {
            ty = w(body + 12)?;
            body += 16;
        }
        if key == KEY_VIDEO_FORMAT && ty == T_ID {
            fmt = w(body);
        }
        if key == KEY_VIDEO_SIZE && ty == T_RECT {
            size = Some((w(body)? as usize, w(body + 4)? as usize));
        }
        off += 16 + vsize.div_ceil(8) * 8;
    }
    let (fw, fh) = size?;
    Some((fmt?, fw, fh))
}

// ---- frames -------------------------------------------------------------------

/// One frame as the compositor sent it (4 bytes per pixel, rows `stride` apart).
pub(crate) struct Image {
    pub width: usize,
    pub height: usize,
    pub stride: usize,
    pub format: u32,
    pub data: Vec<u8>,
}

impl Image {
    pub fn contains(&self, x: i32, y: i32) -> bool {
        (x as usize) < self.width && (y as usize) < self.height
    }

    /// RGBA pixels of the part (x, y, w, h), in this image's pixels, clamped to it.
    pub fn rgba(&self, x: usize, y: usize, w: usize, h: usize) -> (usize, usize, Vec<u8>) {
        let x = x.min(self.width.saturating_sub(1));
        let y = y.min(self.height.saturating_sub(1));
        let w = w.min(self.width - x).max(1);
        let h = h.min(self.height - y).max(1);
        let (bpp, r, b) = layout(self.format);
        let mut out = Vec::with_capacity(w * h * 4);
        for row in y..y + h {
            let start = row * self.stride + x * bpp;
            let Some(line) = self.data.get(start..start + w * bpp) else { break };
            for px in line.chunks_exact(bpp) {
                out.extend_from_slice(&[px[r], px[1], px[b], 255]);
            }
        }
        out.resize(w * h * 4, 0);
        (w, h, out)
    }
}

/// A frame and the pointer (stream pixels) as of that frame.
pub(crate) type Grab = (Arc<Image>, Option<(i32, i32)>);

#[derive(Default)]
struct Shared {
    /// A grab is waiting: copy the next frame.
    want: bool,
    /// Frames copied so far.
    seq: u64,
    last: Option<Arc<Image>>,
    /// Pointer position in stream pixels, from the cursor metadata.
    cursor: Option<(i32, i32)>,
    format: Option<(u32, usize, usize)>,
    error: Option<String>,
}

impl Shared {
    /// The last frame, or why there is none.
    fn grab(&self) -> Result<Grab, String> {
        match (&self.error, &self.last) {
            (Some(e), _) => Err(format!("screen-sharing stream: {e}")),
            (None, Some(img)) => Ok((Arc::clone(img), self.cursor)),
            (None, None) => Err("the screen-sharing stream sent no frame".into()),
        }
    }
}

struct StreamState {
    stream: P,
    source: Source,
    shared: Mutex<Shared>,
    cond: Condvar,
}

unsafe extern "C" fn on_state(data: P, _old: c_int, new: c_int, err: *const c_char) {
    let st = unsafe { &*(data as *const StreamState) };
    if new <= 0 {
        let msg = if err.is_null() { "the stream stopped".to_string() } else { unsafe { CStr::from_ptr(err) }.to_string_lossy().into_owned() };
        st.shared.lock().unwrap().error = Some(msg);
        st.cond.notify_all();
    }
}

unsafe extern "C" fn on_param(data: P, id: u32, pod: *const u8) {
    if id != PARAM_FORMAT || pod.is_null() {
        return;
    }
    let st = unsafe { &*(data as *const StreamState) };
    let size = unsafe { (pod as *const u32).read_unaligned() } as usize + 8;
    let bytes = unsafe { std::slice::from_raw_parts(pod, size) };
    {
        let mut s = st.shared.lock().unwrap();
        let format = parse_format(bytes);
        if s.format != format {
            s.cursor = None; // old coordinates belong to the old frame
            crate::cast::forget_cursor();
            s.format = format;
        }
    }
    let (b, m) = (buffers_param(), cursor_meta_param());
    let params = [b.as_ptr(), m.as_ptr()];
    if let Ok(l) = lib() {
        unsafe { (l.update_params)(st.stream, params.as_ptr(), 2) };
    }
}

unsafe extern "C" fn on_process(data: P) {
    let st = unsafe { &*(data as *const StreamState) };
    let Ok(l) = lib() else { return };
    let b = unsafe { (l.dequeue)(st.stream) };
    if b.is_null() {
        return;
    }
    let sb = unsafe { &*(*b).buffer };
    let mut s = st.shared.lock().unwrap();
    for i in 0..sb.n_metas as usize {
        let m = unsafe { &*sb.metas.add(i) };
        if m.kind == META_CURSOR && !m.data.is_null() && m.size >= 16 {
            let c = m.data as *const i32;
            let (id, at) = unsafe { (*c as u32, (*c.add(2), *c.add(3))) };
            s.cursor = pointer_in(id, at, st.source).or(s.cursor);
        }
    }
    if (s.want || st.source == Source::Unpausable) && sb.n_datas > 0 && !sb.datas.is_null() {
        let d = unsafe { &*sb.datas };
        if let (Some((format, w, h)), false) = (s.format, d.chunk.is_null()) {
            let chunk = unsafe { &*d.chunk };
            let bpp = layout(format).0;
            let stride = if chunk.stride > 0 { chunk.stride as usize } else { w * bpp };
            let off = chunk.offset as usize;
            let len = (chunk.size as usize).min((d.maxsize as usize).saturating_sub(off));
            // GNOME marks an update without a picture as corrupted.
            if chunk.flags & CHUNK_CORRUPTED == 0
                && len >= stride * h.saturating_sub(1) + w * bpp
                && let Some(data) = copy_data(d, off, len)
            {
                s.last = Some(Arc::new(Image { width: w, height: h, stride, format, data }));
                s.want = false;
                s.seq += 1;
            }
        }
    }
    drop(s);
    st.cond.notify_all();
    unsafe { (l.queue)(st.stream, b) };
}

/// The bytes `off..off + len` of a buffer's data. PipeWire maps a buffer only
/// as its producer flags it: xdg-desktop-portal-wlr's shared memory comes
/// mappable but not readable, i.e. mapped with no access (lab note 15). Such
/// memfds are mapped here, read-only, for the copy.
fn copy_data(d: &SpaData, off: usize, len: usize) -> Option<Vec<u8>> {
    if d.flags & DATA_FLAG_READABLE != 0 && !d.data.is_null() {
        let src = unsafe { std::slice::from_raw_parts((d.data as *const u8).add(off), len) };
        return Some(src.to_vec());
    }
    if d.kind != DATA_MEMFD || d.fd < 0 {
        return None;
    }
    let total = d.mapoffset as usize + off + len;
    let map = unsafe { libc::mmap(std::ptr::null_mut(), total, libc::PROT_READ, libc::MAP_SHARED, d.fd as i32, 0) };
    if map == libc::MAP_FAILED {
        return None;
    }
    let src = unsafe { std::slice::from_raw_parts((map as *const u8).add(d.mapoffset as usize + off), len) };
    let out = src.to_vec();
    unsafe { libc::munmap(map, total) };
    Some(out)
}

static EVENTS: StreamEvents = StreamEvents {
    version: 2,
    destroy: None,
    state_changed: Some(on_state),
    control_info: None,
    io_changed: None,
    param_changed: Some(on_param),
    add_buffer: None,
    remove_buffer: None,
    process: Some(on_process),
    drained: None,
    command: None,
    trigger_done: None,
};

/// A connection to the PipeWire remote the portal handed over, with one
/// (inactive) stream per node used so far.
pub(crate) struct Remote {
    tl: P,
    core: P,
    source: Source,
    streams: Mutex<HashMap<u32, &'static StreamState>>,
}

unsafe impl Send for Remote {}
unsafe impl Sync for Remote {}

impl Remote {
    /// Connect over the portal's fd (from `ScreenCast.OpenPipeWireRemote`).
    pub fn connect(fd: OwnedFd, source: Source) -> Result<Remote, String> {
        let l = lib()?;
        unsafe {
            let tl = (l.tl_new)(c"cube-screencast".as_ptr(), std::ptr::null_mut());
            if tl.is_null() {
                return Err("pw_thread_loop_new failed".into());
            }
            let ctx = (l.context_new)((l.tl_get_loop)(tl), std::ptr::null_mut(), 0);
            if ctx.is_null() {
                return Err("pw_context_new failed".into());
            }
            if (l.tl_start)(tl) < 0 {
                return Err("pw_thread_loop_start failed".into());
            }
            (l.tl_lock)(tl);
            let core = (l.connect_fd)(ctx, fd.into_raw_fd(), std::ptr::null_mut(), 0);
            (l.tl_unlock)(tl);
            if core.is_null() {
                return Err("couldn't connect to PipeWire with the portal's fd".into());
            }
            // The loop, context and core live as long as the process (one per portal session).
            Ok(Remote { tl, core, source, streams: Mutex::new(HashMap::new()) })
        }
    }

    fn stream(&self, node: u32) -> Result<&'static StreamState, String> {
        if let Some(s) = self.streams.lock().unwrap().get(&node) {
            return Ok(s);
        }
        let l = lib()?;
        let st: &'static StreamState = Box::leak(Box::new(StreamState { stream: std::ptr::null_mut(), source: self.source, shared: Mutex::default(), cond: Condvar::new() }));
        let props = CString::new("media.type=Video media.category=Capture node.dont-reconnect=true").expect("no NUL");
        unsafe {
            (l.tl_lock)(self.tl);
            let stream = (l.stream_new)(self.core, c"cube".as_ptr(), (l.props_new_string)(props.as_ptr()));
            if stream.is_null() {
                (l.tl_unlock)(self.tl);
                return Err("pw_stream_new failed".into());
            }
            // Written once, before any callback can run (they need the lock we hold).
            (*(st as *const StreamState as *mut StreamState)).stream = stream;
            let hook = Box::leak(Box::new(SpaHook([0; 6])));
            (l.add_listener)(stream, hook, &EVENTS, st as *const StreamState as P);
            let f = enum_format();
            let params = [f.as_ptr()];
            // SPA_DIRECTION_INPUT is 0; the node id as target sets node.target.
            // Flags: AUTOCONNECT | INACTIVE (unless always running) | MAP_BUFFERS.
            let inactive = if self.source == Source::Unpausable { 0 } else { 2 };
            let r = (l.stream_connect)(stream, 0, node, 1 | inactive | 4, params.as_ptr(), 1);
            (l.tl_unlock)(self.tl);
            if r < 0 {
                return Err(format!("pw_stream_connect: {r}"));
            }
        }
        self.streams.lock().unwrap().insert(node, st);
        Ok(st)
    }

    fn set_active(&self, st: &StreamState, on: bool) {
        if let Ok(l) = lib() {
            unsafe {
                (l.tl_lock)(self.tl);
                (l.set_active)(st.stream, on);
                (l.tl_unlock)(self.tl);
            }
        }
    }

    /// The next frame of `node`: resume the stream, take one frame, pause it.
    /// A compositor that only sends frames on damage may send none for a still
    /// screen: then the last frame is still current and is returned.
    pub fn grab(&self, node: u32) -> Result<Grab, String> {
        let st = self.stream(node)?;
        if self.source == Source::Unpausable {
            return Self::latest(st);
        }
        let (before, wait) = {
            let mut s = st.shared.lock().unwrap();
            if let Some(e) = &s.error {
                return Err(format!("screen-sharing stream: {e}"));
            }
            s.want = true;
            // The first frame can take a while.
            (s.seq, if s.last.is_none() { Duration::from_secs(3) } else { Duration::from_millis(400) })
        };
        let deadline = Instant::now() + wait;
        let mut s = loop {
            self.set_active(st, true);
            let left = deadline.saturating_duration_since(Instant::now());
            let turn = if self.source == Source::Gnome { left.min(AGAIN) } else { left };
            // `set_active` needs PipeWire's lock, which `on_process` holds
            // while it waits for this one.
            let s = st.cond.wait_timeout_while(st.shared.lock().unwrap(), turn, |s| s.seq == before && s.error.is_none()).unwrap().0;
            if s.seq != before || s.error.is_some() || left <= turn {
                break s;
            }
            drop(s);
            self.set_active(st, false);
        };
        s.want = false;
        let out = s.grab();
        drop(s);
        self.set_active(st, false);
        out
    }

    /// The newest frame of a running stream (waits for the first one).
    fn latest(st: &StreamState) -> Result<Grab, String> {
        st.cond.wait_timeout_while(st.shared.lock().unwrap(), Duration::from_secs(3), |s| s.last.is_none() && s.error.is_none()).unwrap().0.grab()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(b: &[u8]) -> Vec<u32> {
        b.chunks(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect()
    }

    #[test]
    fn pods_are_well_formed() {
        for pod in [enum_format(), buffers_param(), cursor_meta_param()] {
            let w = words(&pod);
            assert_eq!(w[1], T_OBJECT);
            assert_eq!(w[0] as usize + 8, pod.len(), "size covers the body");
            assert_eq!(pod.len() % 8, 0, "8-byte padded");
        }
        // mediaType video, then the format choice: Enum of Ids with BGRx first.
        let w = words(&enum_format());
        assert_eq!(&w[4..10], &[1, 0, 4, T_ID, 2, 0]);
        let fmt = w.iter().position(|&x| x == KEY_VIDEO_FORMAT).unwrap();
        assert_eq!(&w[fmt + 2..fmt + 8], &[16 + 7 * 4, T_CHOICE, CHOICE_ENUM, 0, 4, T_ID]);
    }

    #[test]
    fn format_parses_back() {
        // A fixated format as a producer would send it: plain values.
        let pod = Pod::object(OBJ_FORMAT, PARAM_FORMAT, |p| {
            p.prop(1);
            p.value(T_ID, &[2]);
            p.prop(KEY_VIDEO_FORMAT);
            p.value(T_ID, &[BGRA]);
            p.prop(KEY_VIDEO_SIZE);
            p.value(T_RECT, &[2560, 1440]);
        });
        assert_eq!(parse_format(&pod), Some((BGRA, 2560, 1440)));
        // And with a choice wrapper (first value counts).
        assert_eq!(parse_format(&enum_format()), Some((BGRX, 1920, 1080)));
    }

    #[test]
    fn cursor_must_be_in_the_frame() {
        let img = Image { width: 3, height: 2, stride: 12, format: BGRX, data: vec![] };
        assert!(img.contains(0, 0) && img.contains(2, 1));
        for (x, y) in [(-1, 0), (0, -1), (3, 1), (2, 2)] {
            assert!(!img.contains(x, y));
        }
    }

    #[test]
    fn only_gnome_says_the_pointer_is_elsewhere() {
        for source in [Source::Gnome, Source::Unpausable, Source::Other] {
            assert_eq!(pointer_in(1, (5, 6), source), Some((5, 6)));
        }
        assert_eq!(pointer_in(0, (5, 6), Source::Other), None);
        let img = Image { width: 9, height: 9, stride: 36, format: BGRX, data: vec![] };
        let (x, y) = pointer_in(0, (5, 6), Source::Gnome).unwrap();
        assert!(!img.contains(x, y));
    }

    #[test]
    fn crops_and_swizzles() {
        // 2×2 BGRx, stride 12 (padding after each row).
        let mut data = vec![0u8; 24];
        data[0..4].copy_from_slice(&[1, 2, 3, 0]);
        data[4..8].copy_from_slice(&[4, 5, 6, 0]);
        data[12..16].copy_from_slice(&[7, 8, 9, 0]);
        data[16..20].copy_from_slice(&[10, 11, 12, 0]);
        let img = Image { width: 2, height: 2, stride: 12, format: BGRX, data };
        assert_eq!(img.rgba(0, 0, 2, 2).2, vec![3, 2, 1, 255, 6, 5, 4, 255, 9, 8, 7, 255, 12, 11, 10, 255]);
        assert_eq!(img.rgba(1, 1, 5, 5), (1, 1, vec![12, 11, 10, 255]), "clamped to the image");
        // 2×1 packed RGB, stride 8.
        let img = Image { width: 2, height: 1, stride: 8, format: RGB, data: vec![1, 2, 3, 4, 5, 6, 0, 0] };
        assert_eq!(img.rgba(0, 0, 2, 1).2, vec![1, 2, 3, 255, 4, 5, 6, 255]);
        assert_eq!(img.rgba(1, 0, 1, 1).2, vec![4, 5, 6, 255]);
    }
}
