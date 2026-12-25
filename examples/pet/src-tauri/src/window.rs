//! A window that stays out of the way: it never takes focus, stays on top,
//! and only its solid parts take clicks, none of them while Cube is clicking.
//! Most of that is in `tauri.conf.json`; here is what isn't a setting.

use std::sync::Mutex;
use std::time::Duration;

use serde::Deserialize;
use tauri::plugin::TauriPlugin;
use tauri::{AppHandle, Manager, PhysicalPosition, State, WebviewUrl, WebviewWindow, WebviewWindowBuilder, Wry};
use tauri_plugin_window_state::{AppHandleExt, StateFlags};

/// A part of the page that takes clicks, in the page's pixels.
#[derive(Clone, Copy, Debug, Deserialize)]
pub struct Part {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

#[derive(Default)]
pub struct Clicks(Mutex<Now>);

#[derive(Default)]
struct Now {
    solid: Vec<Part>,
    /// Cube is clicking: nothing takes clicks.
    through: bool,
    /// Dragged: where in the window the pointer holds it.
    held: Option<(f64, f64)>,
    /// What the window was last told, so it's only told of changes.
    #[cfg(not(target_os = "linux"))]
    passing: Option<bool>,
}

/// Where it was left, next time.
pub fn remember_place() -> TauriPlugin<Wry> {
    tauri_plugin_window_state::Builder::default().with_state_flags(StateFlags::POSITION).with_denylist(&["ask"]).build()
}

/// Native Wayland has no "on top", no position and no "don't focus" for an
/// app's window; through XWayland it has all three. Before any thread starts.
#[cfg(target_os = "linux")]
pub fn use_x11() {
    if std::env::var_os("GDK_BACKEND").is_none() {
        unsafe { std::env::set_var("GDK_BACKEND", "x11") };
    }
}

/// Before the window first shows.
pub fn prepare(pet: &WebviewWindow) -> tauri::Result<()> {
    #[cfg(target_os = "linux")]
    {
        use gtk::prelude::*;
        // Set any later, or as another type, and KWin gives it focus.
        let w = pet.gtk_window()?;
        w.set_focus_on_map(false);
        w.set_accept_focus(false);
        w.set_type_hint(gtk::gdk::WindowTypeHint::Dock);
        keep_size(&w);
        refuse_focus(&w);
    }
    // The first time, the bottom right corner; then where it was left.
    let left = pet.app_handle().path().app_config_dir()?.join(tauri_plugin_window_state::DEFAULT_FILENAME);
    if !left.exists()
        && let Some(m) = pet.primary_monitor()?
    {
        // Inner, not outer: before the first show, tao on Linux reports an
        // outer size of 0×0. Without decorations they are the same.
        let (area, size) = (m.work_area(), pet.inner_size()?);
        pet.set_position(PhysicalPosition::new(
            area.position.x + area.size.width as i32 - size.width as i32,
            area.position.y + area.size.height as i32 - size.height as i32,
        ))?;
    }
    let pet = pet.clone();
    std::thread::spawn(move || follow_pointer(&pet));
    Ok(())
}

pub fn show(app: &AppHandle) {
    if let Some(pet) = app.get_webview_window("pet") {
        let _ = pet.show();
        apply(&pet);
    }
}

/// While Cube is clicking, every click goes to what is below.
pub fn let_through(app: &AppHandle, through: bool) {
    let clicks = app.state::<Clicks>();
    let mut now = clicks.0.lock().unwrap();
    now.through = through;
    if through {
        // The page may never hear the pointer let go.
        now.held = None;
    }
    drop(now);
    if let Some(pet) = app.get_webview_window("pet") {
        apply(&pet);
    }
}

/// The page's parts that take clicks; the rest lets them through.
#[tauri::command]
pub fn solid(window: WebviewWindow, clicks: State<Clicks>, parts: Vec<Part>) {
    clicks.0.lock().unwrap().solid = parts;
    apply(&window);
}

/// The pointer took hold of the pet at (x, y), in the page's pixels: it
/// follows until `release`.
#[tauri::command]
pub fn grab(window: WebviewWindow, clicks: State<Clicks>, x: f64, y: f64) {
    let scale = window.scale_factor().unwrap_or(1.0);
    clicks.0.lock().unwrap().held = Some((x * scale, y * scale));
}

/// Let go: the pet stays there, also after a logout, which ends it without
/// the clean exit that saves the place otherwise.
#[tauri::command]
pub fn release(app: AppHandle, clicks: State<Clicks>) {
    clicks.0.lock().unwrap().held = None;
    let _ = app.save_window_state(StateFlags::POSITION);
}

/// Where the pointer is matters for two things: dragging, and, where a window
/// can't be given a shape for clicks, whether it is on a solid part.
fn follow_pointer(pet: &WebviewWindow) {
    loop {
        let held = pet.state::<Clicks>().0.lock().unwrap().held;
        std::thread::sleep(Duration::from_millis(if held.is_some() { 10 } else { 40 }));
        if let Some((dx, dy)) = held {
            if let Ok(p) = pet.cursor_position() {
                let _ = pet.set_position(PhysicalPosition::new((p.x - dx).round() as i32, (p.y - dy).round() as i32));
            }
        } else if cfg!(not(target_os = "linux")) {
            apply(pet);
        }
    }
}

/// Windows and macOS: the whole window takes clicks or none of it does, so it
/// takes them only while the pointer is on a solid part.
#[cfg(not(target_os = "linux"))]
fn apply(pet: &WebviewWindow) {
    // Asked before taking the lock: the main thread answers, and it may be
    // waiting for the lock in a command.
    let (Ok(p), Ok(w), Ok(scale)) = (pet.cursor_position(), pet.inner_position(), pet.scale_factor()) else { return };
    let (x, y) = ((p.x - w.x as f64) / scale, (p.y - w.y as f64) / scale);
    let clicks = pet.state::<Clicks>();
    let mut now = clicks.0.lock().unwrap();
    let on_solid = now.solid.iter().any(|s| (s.x..s.x + s.w).contains(&x) && (s.y..s.y + s.h).contains(&y));
    let pass = now.through || !(on_solid || now.held.is_some());
    if now.passing != Some(pass) && pet.set_ignore_cursor_events(pass).is_ok() {
        now.passing = Some(pass);
    }
}

/// Linux: the window's input shape. Not `set_ignore_cursor_events`, which
/// would make the whole window take clicks again when turned off.
#[cfg(target_os = "linux")]
fn apply(pet: &WebviewWindow) {
    let window = pet.clone();
    let _ = pet.run_on_main_thread(move || {
        use gtk::cairo::{RectangleInt, Region};
        use gtk::prelude::*;
        let clicks = window.state::<Clicks>();
        let now = clicks.0.lock().unwrap();
        let region = Region::create();
        // GTK counts in the page's pixels too.
        for s in now.solid.iter().filter(|_| !now.through) {
            let _ = region.union_rectangle(&RectangleInt::new(s.x as i32, s.y as i32, s.w.ceil() as i32, s.h.ceil() as i32));
        }
        if let Some(w) = window.gtk_window().ok().and_then(|w| w.window()) {
            w.input_shape_combine_region(&region, 0, 0);
        }
    });
}

/// GTK lists `WM_TAKE_FOCUS` among the window's protocols even when it accepts
/// no focus, and KWin on Wayland goes by that: a click made the pet the active
/// window, and Cube held until you clicked another (lab 67). GTK's list
/// without it.
#[cfg(target_os = "linux")]
fn refuse_focus(window: &gtk::ApplicationWindow) {
    use gtk::gdk::{Atom, ChangeData, PropMode, property_change};
    use gtk::prelude::*;
    window.realize();
    let Some(w) = window.window() else { return };
    // GDK turns its own atoms into X11's for a property of this type.
    let kept = ["WM_DELETE_WINDOW", "_NET_WM_PING", "_NET_WM_SYNC_REQUEST"].map(|p| Atom::intern(p).value() as _);
    property_change(&w, &Atom::intern("WM_PROTOCOLS"), &Atom::intern("ATOM"), 32, PropMode::Replace, ChangeData::ULongs(&kept));
}

/// GTK makes a window that can't be resized at least 200×200: a smaller one
/// asks for its size too. Before the window first shows.
#[cfg(target_os = "linux")]
fn keep_size(window: &gtk::ApplicationWindow) {
    use gtk::prelude::*;
    let (width, height) = window.default_size();
    window.set_size_request(width, height);
}

/// The typing box's size, in the page's pixels.
const BOX: (f64, f64) = (300.0, 46.0);

/// The typing box: a window of its own that takes focus, above the pet. Cube
/// holds while it has focus, so it doesn't act while you write.
pub fn type_box(app: &AppHandle) -> tauri::Result<()> {
    if let Some(open) = app.get_webview_window("ask") {
        return open.set_focus();
    }
    let Some(pet) = app.get_webview_window("pet") else { return Ok(()) };
    let (scale, at) = (pet.scale_factor()?, pet.outer_position()?);
    let top = pet.current_monitor()?.map_or(0, |m| m.work_area().position.y);
    let above = at.y - ((BOX.1 + 8.0) * scale) as i32;
    let ask = WebviewWindowBuilder::new(app, "ask", WebviewUrl::App("ask.html".into()))
        .title("Tell Cube")
        .inner_size(BOX.0, BOX.1)
        .resizable(false)
        .decorations(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .visible(false)
        .build()?;
    #[cfg(target_os = "linux")]
    keep_size(&ask.gtk_window()?);
    ask.set_position(PhysicalPosition::new(at.x, above.max(top)))?;
    ask.show()?;
    ask.set_focus()
}
