//! Consume a portal ScreenCast PipeWire node with libpipewire loaded by dlopen:
//! no headers, no bindgen, no clang at build time. SPA pods are built by hand.
//! Usage: pwgrab <fd> <node>   (fd from ScreenCast.OpenPipeWireRemote, inherited)
//! Measures: connect→first frame, pause (set_active false) / resume→frame latency,
//! CPU while paused vs streaming, and cursor metadata (SPA_META_Cursor).
#![allow(non_camel_case_types, clippy::missing_safety_doc)]
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

type P = *mut c_void;

struct Pw {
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

unsafe fn sym<T>(lib: P, name: &str) -> T {
    let c = CString::new(name).unwrap();
    let f = unsafe { libc::dlsym(lib, c.as_ptr()) };
    assert!(!f.is_null(), "missing {name}");
    unsafe { std::mem::transmute_copy(&f) }
}

fn load() -> Pw {
    let lib = unsafe { libc::dlopen(c"libpipewire-0.3.so.0".as_ptr(), libc::RTLD_NOW) };
    assert!(!lib.is_null(), "dlopen libpipewire-0.3.so.0 failed");
    unsafe {
        Pw {
            init: sym(lib, "pw_init"),
            tl_new: sym(lib, "pw_thread_loop_new"),
            tl_get_loop: sym(lib, "pw_thread_loop_get_loop"),
            tl_start: sym(lib, "pw_thread_loop_start"),
            tl_lock: sym(lib, "pw_thread_loop_lock"),
            tl_unlock: sym(lib, "pw_thread_loop_unlock"),
            context_new: sym(lib, "pw_context_new"),
            connect_fd: sym(lib, "pw_context_connect_fd"),
            props_new_string: sym(lib, "pw_properties_new_string"),
            stream_new: sym(lib, "pw_stream_new"),
            add_listener: sym(lib, "pw_stream_add_listener"),
            stream_connect: sym(lib, "pw_stream_connect"),
            dequeue: sym(lib, "pw_stream_dequeue_buffer"),
            queue: sym(lib, "pw_stream_queue_buffer"),
            update_params: sym(lib, "pw_stream_update_params"),
            set_active: sym(lib, "pw_stream_set_active"),
        }
    }
}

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
struct PwBuffer { buffer: *mut SpaBuffer }
#[repr(C)]
struct SpaBuffer { n_metas: u32, n_datas: u32, metas: *mut SpaMeta, datas: *mut SpaData }
#[repr(C)]
struct SpaMeta { kind: u32, size: u32, data: P }
#[repr(C)]
struct SpaData { kind: u32, flags: u32, fd: i64, mapoffset: u32, maxsize: u32, data: P, chunk: *mut SpaChunk }
#[repr(C)]
struct SpaChunk { offset: u32, size: u32, stride: i32, flags: i32 }

// ---- SPA pod building (all little-endian u32 words, 8-byte padded bodies) ----
const T_ID: u32 = 3; const T_INT: u32 = 4; const T_RECT: u32 = 10; const T_FRAC: u32 = 11;
const T_OBJECT: u32 = 15; const T_CHOICE: u32 = 19;
const CHOICE_RANGE: u32 = 1; const CHOICE_ENUM: u32 = 3; const CHOICE_FLAGS: u32 = 4;

#[derive(Default)]
struct Pod(Vec<u32>);
impl Pod {
    fn pad(&mut self) { if self.0.len() % 2 == 1 { self.0.push(0); } }
    fn value(&mut self, ty: u32, words: &[u32]) { self.0.push(4 * words.len() as u32); self.0.push(ty); self.0.extend(words); self.pad(); }
    fn choice(&mut self, kind: u32, child_ty: u32, child_words: usize, values: &[u32]) {
        self.0.push(8 + 8 + 4 * values.len() as u32); self.0.push(T_CHOICE);
        self.0.extend([kind, 0, 4 * child_words as u32, child_ty]); self.0.extend(values); self.pad();
    }
    fn prop(&mut self, key: u32) { self.0.extend([key, 0]); }
    fn object(obj_ty: u32, id: u32, body: impl FnOnce(&mut Pod)) -> Vec<u8> {
        let mut p = Pod(vec![0, T_OBJECT, obj_ty, id]);
        body(&mut p);
        p.0[0] = 4 * (p.0.len() as u32 - 2);
        p.0.iter().flat_map(|w| w.to_le_bytes()).collect()
    }
}

const FORMAT_OBJ: u32 = 0x40003; const BUFFERS_OBJ: u32 = 0x40004; const META_OBJ: u32 = 0x40005;
const PARAM_ENUMFORMAT: u32 = 3; const PARAM_FORMAT: u32 = 4; const PARAM_BUFFERS: u32 = 5; const PARAM_META: u32 = 6;
const VF_RGBX: u32 = 7; const VF_BGRX: u32 = 8; const VF_RGBA: u32 = 11; const VF_BGRA: u32 = 12;
const META_CURSOR: u32 = 5;

fn enum_format(max_fps: u32) -> Vec<u8> {
    Pod::object(FORMAT_OBJ, PARAM_ENUMFORMAT, |p| {
        p.prop(1); p.value(T_ID, &[2]); // mediaType video
        p.prop(2); p.value(T_ID, &[1]); // mediaSubtype raw
        p.prop(0x20001); p.choice(CHOICE_ENUM, T_ID, 1, &[VF_BGRX, VF_BGRX, VF_BGRA, VF_RGBX, VF_RGBA]);
        p.prop(0x20003); p.choice(CHOICE_RANGE, T_RECT, 2, &[1920, 1080, 1, 1, 16384, 16384]);
        p.prop(0x20004); p.value(T_FRAC, &[0, 1]);
        p.prop(0x20005); p.choice(CHOICE_RANGE, T_FRAC, 2, &[max_fps, 1, 0, 1, max_fps, 1]);
    })
}
fn buffers_param() -> Vec<u8> {
    Pod::object(BUFFERS_OBJ, PARAM_BUFFERS, |p| { p.prop(6); p.choice(CHOICE_FLAGS, T_INT, 1, &[(1 << 1) | (1 << 2)]); })
}
fn cursor_meta_param() -> Vec<u8> {
    Pod::object(META_OBJ, PARAM_META, |p| { p.prop(1); p.value(T_ID, &[META_CURSOR]); let sz = |n: u32| 28 + 20 + n * n * 4; p.prop(2); p.choice(CHOICE_RANGE, T_INT, 1, &[sz(64), sz(1), sz(1024)]); })
}

/// Read (format, width, height) from a negotiated Format object.
unsafe fn parse_format(pod: *const u8) -> Option<(u32, u32, u32)> {
    let w = |off: usize| unsafe { (pod.add(off) as *const u32).read_unaligned() };
    let size = w(0) as usize; if w(4) != T_OBJECT { return None; }
    let (mut off, end) = (16usize, 8 + size);
    let (mut fmt, mut wh) = (0, (0, 0));
    while off + 16 <= end {
        let (key, vsize, vty) = (w(off), w(off + 8) as usize, w(off + 12));
        let mut body = off + 16;
        let mut ty = vty;
        if vty == T_CHOICE { ty = w(body + 12); body += 16; }
        if key == 0x20001 && ty == T_ID { fmt = w(body); }
        if key == 0x20003 && ty == T_RECT { wh = (w(body), w(body + 4)); }
        off += 16 + ((vsize + 7) & !7);
    }
    Some((fmt, wh.0, wh.1))
}

struct Shared { frames: u64, last: Option<(Instant, u32, u32, u32, usize, u32)>, cursor: Option<(i32, i32)>, fmt: (u32, u32, u32), copy_us: u128 }
static SHARED: Mutex<Shared> = Mutex::new(Shared { frames: 0, last: None, cursor: None, fmt: (0, 0, 0), copy_us: 0 });
static COND: Condvar = Condvar::new();
static mut PW: Option<Pw> = None;
static mut STREAM: P = std::ptr::null_mut();
fn pw() -> &'static Pw { unsafe { (*std::ptr::addr_of!(PW)).as_ref().unwrap() } }

unsafe extern "C" fn on_state(_: P, old: c_int, new: c_int, err: *const c_char) {
    let e = if err.is_null() { String::new() } else { unsafe { CStr::from_ptr(err) }.to_string_lossy().into_owned() };
    eprintln!("state {old} -> {new} {e}");
}
unsafe extern "C" fn on_param(_: P, id: u32, pod: *const u8) {
    if id != PARAM_FORMAT || pod.is_null() { return; }
    let f = unsafe { parse_format(pod) };
    eprintln!("negotiated format {f:?}");
    if let Some(f) = f { SHARED.lock().unwrap().fmt = f; }
    let (b, m) = (buffers_param(), cursor_meta_param());
    let params = [b.as_ptr(), m.as_ptr()];
    unsafe { (pw().update_params)(STREAM, params.as_ptr(), 2) };
}
unsafe extern "C" fn on_process(_: P) {
    let b = unsafe { (pw().dequeue)(STREAM) };
    if b.is_null() { return; }
    let t = Instant::now();
    let sb = unsafe { &*(*b).buffer };
    let mut cursor = None;
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| { let kinds: Vec<(u32, u32)> = (0..sb.n_metas as usize).map(|i| unsafe { let m = &*sb.metas.add(i); (m.kind, m.size) }).collect(); eprintln!("metas (type, size): {kinds:?}"); });
    for i in 0..sb.n_metas as usize {
        let m = unsafe { &*sb.metas.add(i) };
        if m.kind == META_CURSOR && !m.data.is_null() {
            let c = m.data as *const i32;
            let id = unsafe { *c };
            static SEEN: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            if SEEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 3 { eprintln!("cursor meta id {id} pos ({}, {})", unsafe { *c.add(2) }, unsafe { *c.add(3) }); }
            if id != 0 { cursor = Some(unsafe { (*c.add(2), *c.add(3)) }); }
        }
    }
    let d = unsafe { &*sb.datas };
    let chunk = unsafe { &*d.chunk };
    let mut sum = 0u32;
    if !d.data.is_null() && chunk.size > 0 {
        // Touch every 64th byte, as a downscale would, to price the memory read.
        let bytes = unsafe { std::slice::from_raw_parts((d.data as *const u8).add(chunk.offset as usize), chunk.size as usize) };
        sum = bytes.iter().step_by(64).map(|&x| x as u32).sum();
    }
    let mut s = SHARED.lock().unwrap();
    s.frames += 1;
    s.copy_us += t.elapsed().as_micros();
    if cursor.is_some() { s.cursor = cursor; }
    s.last = Some((Instant::now(), d.kind, chunk.size, chunk.stride as u32, d.data as usize, sum));
    drop(s);
    COND.notify_all();
    unsafe { (pw().queue)(STREAM, b) };
}

fn cpu_self() -> f64 {
    let s = std::fs::read_to_string("/proc/self/stat").unwrap();
    let f: Vec<&str> = s.rsplit(')').next().unwrap().split_whitespace().collect();
    (f[11].parse::<f64>().unwrap() + f[12].parse::<f64>().unwrap()) / 100.0
}
fn cpu_of(name: &str) -> f64 {
    std::fs::read_dir("/proc").unwrap().flatten().filter_map(|e| {
        let p = e.path();
        (std::fs::read_to_string(p.join("comm")).ok()?.trim() == name).then(|| {
            let s = std::fs::read_to_string(p.join("stat")).unwrap();
            let f: Vec<&str> = s.rsplit(')').next().unwrap().split_whitespace().collect();
            (f[11].parse::<f64>().unwrap() + f[12].parse::<f64>().unwrap()) / 100.0
        })
    }).sum()
}

fn wait_frame(after: u64, timeout: Duration) -> Option<Duration> {
    let t = Instant::now();
    let mut s = SHARED.lock().unwrap();
    while s.frames <= after {
        let left = timeout.checked_sub(t.elapsed())?;
        s = COND.wait_timeout(s, left).unwrap().0;
    }
    Some(t.elapsed())
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let (fd, node): (c_int, u32) = (args[1].parse().unwrap(), args[2].parse().unwrap());
    let fps: u32 = args.get(3).and_then(|a| a.parse().ok()).unwrap_or(5);
    unsafe { PW = Some(load()) };
    let pw = pw();
    let t0 = Instant::now();
    unsafe {
        (pw.init)(std::ptr::null_mut(), std::ptr::null_mut());
        let tl = (pw.tl_new)(c"cube-pw".as_ptr(), std::ptr::null_mut());
        let ctx = (pw.context_new)((pw.tl_get_loop)(tl), std::ptr::null_mut(), 0);
        (pw.tl_start)(tl);
        (pw.tl_lock)(tl);
        let core = (pw.connect_fd)(ctx, fd, std::ptr::null_mut(), 0);
        assert!(!core.is_null(), "connect_fd failed");
        let pstr = CString::new(format!("media.type=Video media.category=Capture")).unwrap();
        let props = (pw.props_new_string)(pstr.as_ptr());
        STREAM = (pw.stream_new)(core, c"cube".as_ptr(), props);
        let hook = Box::leak(Box::new(SpaHook([0; 6])));
        let ev = Box::leak(Box::new(StreamEvents {
            version: 2, destroy: None, state_changed: Some(on_state), control_info: None, io_changed: None,
            param_changed: Some(on_param), add_buffer: None, remove_buffer: None, process: Some(on_process),
            drained: None, command: None, trigger_done: None,
        }));
        (pw.add_listener)(STREAM, hook, ev, std::ptr::null_mut());
        let f = enum_format(fps);
        let params = [f.as_ptr()];
        let r = (pw.stream_connect)(STREAM, 0 /* SPA_DIRECTION_INPUT */, node /* sets node.target */, 1 | 4 /* AUTOCONNECT | MAP_BUFFERS */, params.as_ptr(), 1);
        (pw.tl_unlock)(tl);
        assert!(r >= 0, "stream_connect {r}");
        let first = wait_frame(0, Duration::from_secs(5));
        println!("connect -> first frame {:?} (total {:?})", first.map(|_| t0.elapsed()), t0.elapsed());
        let s = SHARED.lock().unwrap();
        println!("format {:?} last buffer (kind, size, stride) {:?} cursor {:?}", s.fmt, s.last.map(|l| (l.1, l.2, l.3)), s.cursor);
        drop(s);

        let secs = 10.0;
        let (a, k) = (cpu_self(), cpu_of("kwin_wayland"));
        let n0 = SHARED.lock().unwrap().frames;
        std::thread::sleep(Duration::from_secs_f64(secs));
        let s = SHARED.lock().unwrap();
        println!("streaming at max {fps} fps for {secs}s: {} frames, read cost {} us/frame; CPU us {:.1}% kwin {:.1}%; cursor {:?}",
            s.frames - n0, s.copy_us / s.frames.max(1) as u128, (cpu_self() - a) / secs * 100.0, (cpu_of("kwin_wayland") - k) / secs * 100.0, s.cursor);
        drop(s);

        // Paused between grabs, one grab per 0.7 s.
        (pw.tl_lock)(tl); (pw.set_active)(STREAM, false); (pw.tl_unlock)(tl);
        std::thread::sleep(Duration::from_millis(500));
        let (a, k) = (cpu_self(), cpu_of("kwin_wayland"));
        let n_paused = SHARED.lock().unwrap().frames;
        std::thread::sleep(Duration::from_secs_f64(secs));
        let leak = SHARED.lock().unwrap().frames - n_paused;
        println!("paused {secs}s: {leak} frames arrived; CPU us {:.1}% kwin {:.1}%", (cpu_self() - a) / secs * 100.0, (cpu_of("kwin_wayland") - k) / secs * 100.0);
        let (a, k) = (cpu_self(), cpu_of("kwin_wayland"));
        let mut lat = vec![];
        let end = Instant::now() + Duration::from_secs_f64(secs);
        while Instant::now() < end {
            let n = SHARED.lock().unwrap().frames;
            (pw.tl_lock)(tl); (pw.set_active)(STREAM, true); (pw.tl_unlock)(tl);
            lat.push(wait_frame(n, Duration::from_secs(2)).map(|d| d.as_millis() as i64).unwrap_or(-1));
            (pw.tl_lock)(tl); (pw.set_active)(STREAM, false); (pw.tl_unlock)(tl);
            std::thread::sleep(Duration::from_millis(700));
        }
        lat.sort();
        println!("resume-per-grab {secs}s: {} grabs, latency ms {lat:?}; CPU us {:.1}% kwin {:.1}%; cursor {:?}",
            lat.len(), (cpu_self() - a) / secs * 100.0, (cpu_of("kwin_wayland") - k) / secs * 100.0, SHARED.lock().unwrap().cursor);
    }
}
