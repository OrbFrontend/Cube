//! Lab 43 probe. Opens one small transparent pet window and prints what the
//! toolkit believes about it, once a second, so it can be compared with what
//! the compositor says (KWin script / `cube windows`).
//!
//! Knobs (env): PET_FOCUSABLE=0, PET_CLICKTHROUGH=1 (toggles every 4 s),
//! PET_TOP=0 (no always-on-top). Run once natively and once with
//! GDK_BACKEND=x11 (XWayland).
use std::time::Duration;
use tauri::{Manager, PhysicalPosition, WebviewUrl, WebviewWindowBuilder, WindowEvent};

fn flag(name: &str, default: bool) -> bool {
    std::env::var(name).map_or(default, |v| v == "1")
}

#[tauri::command]
fn clicked(x: f64, y: f64) {
    println!("page click at {x:.0},{y:.0}");
}

/// PET_HINT=normal|utility|dock|notification|tooltip|splash sets the GTK type
/// hint; PET_NOMAP=1 sets focus-on-map off (EWMH _NET_WM_USER_TIME 0) and
/// accept-focus off, before the window is first shown.
#[cfg(target_os = "linux")]
fn gtk_tweaks(w: &tauri::WebviewWindow) {
    use gtk::prelude::*;
    let g = w.gtk_window().expect("gtk window");
    if let Ok(h) = std::env::var("PET_HINT") {
        let hint = match h.as_str() {
            "utility" => gtk::gdk::WindowTypeHint::Utility,
            "dock" => gtk::gdk::WindowTypeHint::Dock,
            "notification" => gtk::gdk::WindowTypeHint::Notification,
            "tooltip" => gtk::gdk::WindowTypeHint::Tooltip,
            "splash" => gtk::gdk::WindowTypeHint::Splashscreen,
            _ => gtk::gdk::WindowTypeHint::Normal,
        };
        g.set_type_hint(hint);
    }
    if flag("PET_SHAPE", false) {
        // Clicks land only on the cube's body (40,40 80x80 in the page); the
        // transparent rest of the window lets them through.
        let rect = gtk::cairo::RectangleInt::new(40, 40, 80, 80);
        let region = gtk::cairo::Region::create_rectangle(&rect);
        g.connect_realize(move |g| {
            if let Some(win) = g.window() {
                win.input_shape_combine_region(&region, 0, 0);
                println!("gtk: input shape set to the body");
            }
        });
    }
    if flag("PET_NOMAP", false) {
        g.set_focus_on_map(false);
        g.set_accept_focus(false);
    }
    println!("gtk: realized={} hint={:?} focus_on_map={} accept_focus={}", g.is_realized(), g.type_hint(), g.gets_focus_on_map(), g.accepts_focus());
}

fn main() {
    println!(
        "backend: GDK_BACKEND={:?} WAYLAND_DISPLAY={:?}",
        std::env::var("GDK_BACKEND").ok(),
        std::env::var("WAYLAND_DISPLAY").ok()
    );
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![clicked])
        .setup(|app| {
            let builder = WebviewWindowBuilder::new(app, "pet", WebviewUrl::App("index.html".into()))
                .title("pet probe")
                .inner_size(std::env::var("PET_SIZE").ok().and_then(|v| v.parse().ok()).unwrap_or(160.0), std::env::var("PET_SIZE").ok().and_then(|v| v.parse().ok()).unwrap_or(160.0))
                .decorations(false)
                .transparent(true)
                .shadow(false)
                .resizable(false)
                .skip_taskbar(true)
                .always_on_top(flag("PET_TOP", true))
                .visible_on_all_workspaces(true)
                .focused(false)
                .focusable(flag("PET_FOCUSABLE", true))
                .visible(false);
            let w = builder.build()?;
            gtk_tweaks(&w);
            w.show()?;
            if let Ok(Some(m)) = w.current_monitor() {
                let (size, pos) = (m.size(), m.position());
                let want = PhysicalPosition::new(pos.x + size.width as i32 - 220, pos.y + size.height as i32 - 260);
                println!("monitor {}x{} at {},{} scale {}; asking for {},{}", size.width, size.height, pos.x, pos.y, m.scale_factor(), want.x, want.y);
                if let Err(e) = w.set_position(want) {
                    println!("set_position: {e}");
                }
            }
            let handle = app.handle().clone();
            std::thread::spawn(move || {
                let through = flag("PET_CLICKTHROUGH", false);
                for tick in 0u32.. {
                    std::thread::sleep(Duration::from_secs(1));
                    let Some(w) = handle.get_webview_window("pet") else { return };
                    if through && tick % 4 == 0 {
                        let on = (tick / 4) % 2 == 1;
                        println!("click-through -> {on}: {:?}", w.set_ignore_cursor_events(on));
                        let _ = w.eval(format!("document.body.dataset.through = '{on}'"));
                    }
                    println!(
                        "t={tick} focused={:?} pos={:?} top={:?} visible={:?}",
                        w.is_focused().ok(),
                        w.outer_position().ok().map(|p| (p.x, p.y)),
                        w.is_always_on_top().ok(),
                        w.is_visible().ok()
                    );
                }
            });
            Ok(())
        })
        .on_window_event(|_, e| match e {
            WindowEvent::Focused(f) => println!("event: focused={f}"),
            WindowEvent::Moved(p) => println!("event: moved to {},{}", p.x, p.y),
            _ => {}
        })
        .run(tauri::generate_context!())
        .expect("tauri");
}
