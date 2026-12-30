//! The platform contract: everything Cube needs from a platform layer
//! (cube-mac, cube-linux, cube-windows), with exact types. Never called; it
//! only has to compile, so a platform that drifts from the others fails here,
//! on its own OS, before any caller does. A new platform starts by making
//! this file compile.
//!
//! Shared types live in cube-frame and are re-exported by each platform:
//! `Rect`, `WindowInfo`, `Display`, `Frame`, `Change`, `Moving` (screen), `Node`,
//! `WalkOptions`, `Snapshot`, `Control`, `Focused` (ax), `TextMark` (ocr), `Button`,
//! `Route` (input). Roles and actions use macOS AX names everywhere.
//! Coordinates are global points with a top-left origin, the space that
//! input events use (macOS points, Wayland logical pixels, Windows physical
//! pixels with per-monitor DPI awareness).
//!
//! What may vary: `ax::Element` (the platform's element handle), `ax::Error`,
//! `ax::MenuItem`, `ax::ChromeMap` and `overlay::Overlay`, through the
//! methods listed here. A platform that lacks a capability still provides
//! the function and returns the empty answer (None, false, an Err that says
//! why), as cube-linux does for tier 2 and the ghost overlay.
//!
//! Core and the CLI also call a few extras on one OS only. A platform
//! adding one names it in its own block at the end of the contract.
#![allow(dead_code, unused_variables, clippy::all)]

use std::time::Duration;

use crate::{ax, clipboard, input, ocr, overlay, screen, session, watch};

fn contract() {
    // ---- startup -----------------------------------------------------------
    // Once, first thing in main (Windows: per-monitor DPI awareness).
    let _: () = crate::init();

    // ---- ax: the accessibility tree, tier 1 -------------------------------
    let _: bool = ax::is_trusted();
    let _: Result<i32, ax::Error> = ax::frontmost_pid();
    let _: Option<i32> = ax::app_at(0.0, 0.0);
    let _: Option<String> = ax::app_name(0);
    let _: Option<i32> = ax::pid_for_app("");
    // Launch an app by name, or switch to it.
    let _: Result<(), String> = ax::open_app("");
    // (Electron's flag set, Chromium's flag set).
    let _: (bool, bool) = ax::wake_web_accessibility(0);
    let snap: Result<ax::Snapshot, ax::Error> = ax::snapshot(0, &ax::WalkOptions::default());
    let _: Result<ax::Node, ax::Error> = ax::describe(0, "0.1");
    let _: Result<(), ax::Error> = ax::perform(0, "0.1", "AXPress");
    let hit: Option<(ax::Element, ax::Node)> = ax::pressable_at(0, 0.0, 0.0);
    if let Some((el, _)) = &hit {
        let _: Result<(), ax::Error> = ax::press_element(el);
        let _: bool = ax::focus_element(el);
        let _: bool = ax::is_focused(el);
        // Read fresh from the app, after a click.
        let _: Option<ax::ControlState> = ax::state_of(el);
    }
    let _: Option<(ax::Element, ax::Node)> = ax::text_input_at(0, 0.0, 0.0);
    // What has the keyboard in an app; None: the app or desktop can't say.
    let _: Option<ax::Focused> = ax::focused(0);
    // Both with one hit test, for a click; `landed`: an element of the app is there.
    let both: ax::ClickTargets<ax::Element> = ax::click_targets(0, 0.0, 0.0);
    let _: (bool, Option<(ax::Element, ax::Node)>, Option<(ax::Element, ax::Node)>) = (both.landed, both.press, both.field);
    // One walk: the controls, and where the toolbars, tabs and menu bars are.
    let controls: ax::Controls = ax::controls_in(0, ax::Rect { x: 0.0, y: 0.0, w: 1.0, h: 1.0 }, 10);
    let _: &Option<String> = &controls.list[0].parent;
    let _: Option<ax::ControlState> = controls.list[0].state;
    let _: Option<Vec<ax::Rect>> = controls.chrome;
    // Is the point app chrome (toolbar, tabs, menu bar) rather than content?
    let mut chrome: ax::ChromeMap = ax::ChromeMap::new(0);
    let _: Option<bool> = chrome.at(0.0, 0.0);
    let items: Vec<ax::MenuItem> = ax::menu_items(0);
    let item: Option<&ax::MenuItem> = ax::find_menu(&items, "File > Save");
    if let Some(i) = item {
        let _: &String = &i.path;
        let _: bool = i.enabled;
        let _: &Option<String> = &i.cmd_char;
        let _: i64 = i.cmd_mods;
        let _: Result<(), ax::Error> = i.press();
        let _: Result<(), String> = i.press_active(0);
        let _: bool = i.has_shortcut("s", false, false, false);
    }
    // (the path pressed, ms waited for the menu to enable).
    let _: Result<(String, u128), String> = ax::press_menu_active(0, "File > Save");
    let _: bool = ax::activate(0);
    let _: bool = ax::bring_to_front(0);
    let _: Result<(), ax::Error> = ax::set_frontmost(0, true);
    let _: Option<ax::Rect> = ax::main_window_frame(0);
    // Run `f` and give focus back to whoever had it.
    let _: u8 = ax::keep_focus(|| 0u8);
    let _: bool = snap.as_ref().unwrap_err().is_timeout();
    let _: String = format!("{}", snap.unwrap_err());

    // ---- screen: windows, displays, capture --------------------------------
    let wins: Vec<screen::WindowInfo> = screen::windows();
    let _: Option<screen::WindowInfo> = screen::front_window(0);
    let _: Option<screen::WindowInfo> = screen::window(0);
    let _: Option<screen::WindowInfo> = screen::topmost_at(0.0, 0.0);
    let win: Option<screen::WindowInfo> = screen::pick_window(0, Some("title"), None);
    // Raise this window, also over its app's other windows (by id where the OS can).
    let _: Result<(), ax::Error> = ax::raise_window(win.as_ref().unwrap());
    // Whether a real click there reaches the app (macOS: not in a background window).
    let _: bool = ax::takes_click(win.as_ref().unwrap());
    // Whether raising can work here at all (some Wayland desktops refuse it).
    let _: bool = ax::raises_windows();
    // Consent, password and lock-screen windows: never captured or clicked.
    let _: bool = screen::is_protected(0);
    // Display captures can leave windows of the given pids out.
    let _: bool = screen::HIDES_WINDOWS;
    // A window's capture is of the whole display it is on.
    let _: bool = screen::windows_show_display();
    let ds: Vec<screen::Display> = screen::displays();
    let w = win.unwrap();
    let f: Result<screen::Frame, String> = screen::capture(&w, 1440);
    let _: Result<screen::Frame, String> = screen::capture_display(&ds[0], &[0], 1440);
    // Original pixels for zoom, including the backing scale where available.
    let _: Result<screen::Frame, String> = screen::capture_source(&w);
    let _: Result<screen::Frame, String> = screen::display_source(&ds[0], &[0]);
    // A small capture first; the full one only when `look` says so.
    let _: Result<(screen::Frame, Option<screen::Frame>), String> = screen::capture_watch(&w, 160, 1440, |_| true);
    let _: Result<(screen::Frame, Option<screen::Frame>), String> = screen::capture_display_watch(&ds[0], &[], 160, 1440, |_| true);
    let _: fn(&screen::Frame, &screen::Frame, (f64, f64), i64) -> Option<i32> = screen::scroll_shift;
    let _: fn((&screen::Frame, &screen::Frame), (&screen::Frame, &screen::Frame)) -> Option<screen::Moving> = screen::Moving::between;
    let _: fn(&screen::Frame, &screen::Frame, (f64, f64), Option<&screen::Moving>) -> f64 = screen::diff_near_except;
    let _: fn(&screen::Frame, &screen::Frame) -> bool = screen::only_caret_differs;
    let _: fn(&screen::Frame, &screen::Frame, (f64, f64)) -> bool = screen::only_caret_differs_beside;
    let _: fn(&screen::Frame, &screen::Frame, (f64, f64)) -> bool = screen::caret_blinked_at;
    let _: fn(&screen::Frame, &screen::Frame) -> Option<(usize, [usize; 4])> = screen::differing;
    let _: fn(&screen::Frame, &screen::Frame, (f64, f64), i64, Option<&screen::Moving>) -> (f64, f64) = screen::changed_around;
    let _: fn(&screen::Frame, &screen::Frame, Option<&screen::Moving>) -> f64 = screen::changed_share;
    let _: Result<Vec<u8>, String> = screen::jpeg(&f.unwrap());

    // ---- input: tiers 2 and 3 ----------------------------------------------
    // Window the next pid-routed clicks name (macOS; elsewhere a no-op).
    let _: () = input::set_target_window(0);
    let _: (f64, f64) = input::cursor_location();
    // Global clicks and scrolls, drags and hovers leave the real pointer
    // at the target. The caller owns the borrow and restores it with warp.
    let _: Result<(), String> = input::click(input::Route::Pid(0), 0.0, 0.0, input::Button::Left, 1);
    let _: Result<(), String> = input::drag(0.0, 0.0, 1.0, 1.0);
    // Take the pointer there the way a hand would, ahead of one of the above.
    // Err: you used the computer meanwhile, or it can't go there. Where the
    // pointer isn't known, Ok and nothing moved.
    let _: Result<(), String> = input::glide(0.0, 0.0);
    // The same back to where the user had it, when the borrow ends.
    let _: Result<(), String> = input::glide_back(0.0, 0.0);
    // Move the pointer there; returns where it was.
    let _: Result<(f64, f64), String> = input::hover(0.0, 0.0);
    let _: () = input::warp(0.0, 0.0);
    let _: Result<(), String> = input::scroll(input::Route::Global, 0.0, 0.0, -3);
    // Err says why nothing (or not all) was typed.
    let _: Result<(), String> = input::type_text(0, "text");
    // "cmd+shift+s", "ctrl+l", "enter"…, held down `hold` and at least
    // `input::TAP`. A hold ends early on your key or on cancel.
    let _: Result<(), String> = input::key_combo(0, "cmd+s", Duration::ZERO);
    let _: Duration = input::TAP;
    let _: f64 = input::user_idle_secs();
    let _: bool = input::wait_for_user_idle(1.5, 10.0);

    // ---- watch: the user's input, takeover and the pause gesture ----------
    let _: bool = watch::start();
    let t: u64 = watch::now();
    let _: bool = watch::cancelled();
    let _: bool = watch::cancelled_since(t);
    // While set, input is Cube's own (tier 3 borrows the cursor).
    let _: () = watch::set_borrowing(true);
    let _: bool = watch::user_input_since(t);
    let _: Option<(f64, f64)> = watch::user_click_since(t);
    let _: bool = watch::user_key_since(t);
    let _: bool = watch::esc_since(t);
    let _: u64 = watch::pause_taps();

    // ---- ocr ----------------------------------------------------------------
    // Load what recognition needs, ahead of the first look; says what it is.
    let _: fn() -> Result<String, String> = ocr::prepare;
    let _: Result<Vec<ocr::TextMark>, String> = ocr::recognize(&[]);
    let _: Result<Vec<ocr::TextMark>, String> = ocr::recognize_at_scale(&[], 2.0);

    // ---- overlay: the ghost cursor -----------------------------------------
    // Run the UI event loop for `secs` (also the way to sleep on the main thread).
    let _: () = overlay::pump(0.1);
    let ghost: Option<overlay::Overlay> = overlay::Overlay::new();
    if let Some(mut g) = ghost {
        g.show(0.0, 0.0, "label", false);
        g.pulse();
        g.hide();
    }

    // ---- session: lock, secure input, permissions --------------------------
    let _: Option<&'static str> = session::screen_unavailable();
    let _: bool = session::secure_input();
    let _: bool = session::can_record_screen();
    let _: bool = session::can_listen_to_input();
    let _: Option<String> = session::capture_fix();
    // The terminal Cube runs in, when the platform can tell (else the app in front at start).
    let _: Option<i32> = session::terminal_pid();
    // The process that started Cube, unless it is gone or the system itself.
    let _: Option<i32> = session::parent_pid();
    // Post a desktop notification without waiting for it.
    let _: () = session::notify("title", "text");
    // Cube is quitting: end every wait on a desktop dialog, now and later.
    let _: () = session::cancel_waits();
    // Command lines of what shell commands left running after they ended.
    // Stopped once Cube ends, however it ends, unless told to leave them.
    let _: Vec<String> = session::left_running();
    let _: () = session::leave_running();

    // ---- clipboard ----------------------------------------------------------
    // Put text you selected in Cube's terminal on the clipboard; Err says why not.
    let _: fn(&str) -> Result<(), String> = clipboard::set;
    // The image on the clipboard, read only when you paste. Ok(None): it holds none.
    let _: fn() -> Result<Option<screen::Frame>, String> = clipboard::image;
    // An image file you paste the path of: PNG and JPEG at least.
    let _: fn(&[u8]) -> Result<screen::Frame, String> = clipboard::decode;

    // ---- command output -----------------------------------------------------
    // What a shell command prints, in bounded memory, then as text.
    let _: fn(crate::output::Output) -> crate::output::Text = crate::output::Output::into_text;
    // Which files it read and changed. Only Linux can tell (`files::Trace`):
    // elsewhere nothing fills this in.
    let _: Option<crate::files::Touched> = None;

    // ---- sandbox: what a shell command may reach ----------------------------
    // For each privilege, whether commands are held to it here, or why not.
    let _: fn() -> crate::sandbox::Limits = crate::sandbox::limits;
    // A program and its arguments, held to a plan, in a folder. Err: it can't
    // be held to it as asked, so nothing runs. Without a plan: to nothing.
    let _: fn(Option<&crate::sandbox::Plan>, &[std::ffi::OsString], &std::path::Path) -> Result<crate::sandbox::Boxed, String> = crate::sandbox::command;
    let _: fn(crate::sandbox::Boxed) -> std::process::Command = |b| b.command;
    // A path without links or dots, as plans have them, and the same as far as
    // it exists.
    let _: fn(&std::path::Path) -> std::io::Result<std::path::PathBuf> = crate::sandbox::canonical;
    let _: fn(&std::path::Path) -> std::path::PathBuf = crate::sandbox::resolved;

    let _ = (wins, Duration::ZERO);

    // ---- extras used on one OS only ----------------------------------------
    #[cfg(target_os = "macos")]
    {
        // Tells a Cube restarted by an update its terminal's process id.
        let _: &str = session::TERMINAL;
        let _: fn() -> Result<(), String> = crate::left::guard;
        let _: fn(&str) = crate::left::stop;
        // The command's way to the network, which Cube answers.
        let _: fn(crate::sandbox::Door) -> Result<Option<std::net::TcpListener>, String> = crate::sandbox::Door::open;
        // The user's temporary folder, whatever TMPDIR says.
        let _: fn() -> Option<&'static std::path::Path> = crate::sandbox::temp;
        let _: fn(&str) -> Option<std::path::PathBuf> = crate::sandbox::program;
    }
    #[cfg(windows)]
    {
        use std::path::{Path, PathBuf};
        use crate::sandbox::{Place, Plan};
        use crate::shell;

        // A command in a folder, held to a plan; without one, to nothing.
        let _: fn(Option<&Plan>, &str, &Path, Duration, &dyn Fn() -> bool) -> Result<shell::Output, String> = shell::run;
        // What the plan says is at a path, as far as the file's permissions,
        // which decide there, bear it out.
        let _: fn(&Plan, &Path, Place) -> Place = crate::sandbox::settled;
        // The files and folders whose permissions a plan adds entries to, and
        // how to take them off.
        let _: fn(&Plan) -> Vec<&Path> = crate::sandbox::marked;
        let _: fn(&Path, &dyn Fn() -> bool) -> Result<(), String> = crate::sandbox::close;
        // The file at a path without links, if that is the one that opens.
        let _: fn(&Path) -> std::io::Result<std::fs::File> = crate::sandbox::open_there;
        // The same to change it, and a new one there with the folders on the way.
        let _: fn(&Path) -> std::io::Result<std::fs::File> = crate::sandbox::open_to_change;
        let _: fn(&Path) -> std::io::Result<std::fs::File> = crate::sandbox::create_there;
        let _: fn(&Path) -> PathBuf = shell::plain_path;
        let _: fn(&str) -> std::io::Result<String> = session::console_line;
        let _: fn() -> Option<String> = clipboard::text;
        let _: fn(char) -> bool = clipboard::on_keyboard;
        let _: fn() -> Vec<(bool, String, String)> = session::setup;
    }
    #[cfg(target_os = "linux")]
    {
        let _: fn() -> usize = crate::shortcuts::send_pause;
        let _: fn() -> Vec<(bool, String, String)> = session::setup;
        let _: fn() -> Result<String, String> = session::grant_capture;
        let _: fn() -> bool = screen::kwin_capture_allowed;
        // The CPU time of a process and those under it.
        let _: fn(u32) -> Duration = crate::cpu::used;
        let _: fn(&mut std::process::Command, Option<std::sync::Arc<crate::sandbox::Plan>>) -> crate::files::Trace = crate::files::Trace::on;
        let _: fn(crate::files::Trace) -> crate::files::Watch = crate::files::Trace::start;
        let _: fn(crate::files::Watch) -> Result<crate::files::Touched, String> = crate::files::Watch::finish;
        // Whether a folder can keep a command's changes elsewhere.
        let _: fn() -> bool = crate::sandbox::layers;
        // The services that listen on a path under these folders.
        let _: fn(&[&std::path::Path]) -> Vec<std::path::PathBuf> = crate::sandbox::sockets;
        let _: fn(&str) -> Option<std::path::PathBuf> = crate::sandbox::program;
        // The command's way to the network, which Cube answers.
        let _: fn(crate::sandbox::Door) -> Result<Option<std::net::TcpListener>, String> = crate::sandbox::Door::open;
    }
}
