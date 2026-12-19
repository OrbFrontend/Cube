//! A desktop pet for Cube. This shell does what has to hold for Cube: the
//! connection (`link`), what Cube says as one view (`view`), and a window
//! that stays out of the way (`window`). The look is the page in `../src`.

// No console window beside the pet in a release build on Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod link;
mod view;
mod window;

use std::sync::Mutex;

use serde_json::{Value, json};
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use view::{Fold, View};

pub struct Pet {
    fold: Mutex<Fold>,
    /// Lines for Cube, for `link` to send.
    out: UnboundedSender<Value>,
}

impl Pet {
    /// Change what is shown: the window lets clicks through or not, and the
    /// page hears of it.
    fn change(app: &AppHandle, f: impl FnOnce(&mut Fold)) {
        let pet = app.state::<Pet>();
        let mut fold = pet.fold.lock().unwrap();
        let before = fold.view.clone();
        f(&mut fold);
        let now = fold.view.clone();
        drop(fold);
        if now != before {
            window::let_through(app, now.click_through);
            let _ = app.emit("view", now);
        }
    }
}

#[tauri::command]
fn view(pet: State<Pet>) -> View {
    pet.fold.lock().unwrap().view.clone()
}

/// A line of Cube's protocol, as it is.
#[tauri::command]
fn send(pet: State<Pet>, message: Value) -> Result<(), String> {
    if !pet.fold.lock().unwrap().connected() {
        return Err("Cube isn't running".into());
    }
    pet.out.send(message).map_err(|e| e.to_string())
}

/// The bubble has been read.
#[tauri::command]
fn dismiss(app: AppHandle) {
    Pet::change(&app, Fold::dismiss);
}

/// Open the typing box. Async: on Windows a window can't be made from a
/// command that holds the main thread.
#[tauri::command]
async fn type_box(app: AppHandle) -> Result<(), String> {
    window::type_box(&app).map_err(|e| e.to_string())
}

/// The typing box is done: with a text for Cube, or without.
#[tauri::command]
fn typed(pet: State<Pet>, window: WebviewWindow, text: Option<String>) -> Result<(), String> {
    let _ = window.close();
    let Some(text) = text.filter(|t| !t.trim().is_empty()) else { return Ok(()) };
    let kind = pet.fold.lock().unwrap().view.typing;
    send(pet, json!({"type": kind, "text": text}))
}

#[tauri::command]
fn quit(app: AppHandle) {
    app.exit(0);
}

fn main() {
    #[cfg(target_os = "linux")]
    window::use_x11();
    let (out, queued) = unbounded_channel();
    tauri::Builder::default()
        .plugin(window::remember_place())
        .manage(Pet { fold: Mutex::default(), out })
        .manage(window::Clicks::default())
        .invoke_handler(tauri::generate_handler![view, send, dismiss, type_box, typed, quit, window::solid, window::grab, window::release])
        .setup(|app| {
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);
            let pet = app.get_webview_window("pet").expect("in tauri.conf.json");
            window::prepare(&pet)?;
            tauri::async_runtime::spawn(link::run(app.handle().clone(), queued));
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("the pet couldn't start");
}
