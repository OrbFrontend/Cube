//! The generic Wayland desktop route (GNOME, Hyprland, Sway, COSMIC, …): only
//! cross-desktop standards (lab note 15).
//!
//! - The app in front: the AT-SPI window whose state is ACTIVE. An app without
//!   accessibility shows up as `UNKNOWN_PID` ("the app in front").
//! - Where windows are: unknown (Wayland doesn't say). Every window gets the
//!   bounds of the monitor the pointer was last on: Cube sees and points at
//!   the whole screen, as you see it ("screen mode").
//! - Capture and the pointer: the screen-sharing portal (`cast`).
//! - Activating another app's window: no standard way.

use crate::cast;
use crate::desk::{Desk, UNKNOWN_PID, Win};

pub(crate) fn desk() -> Result<Desk, String> {
    let (cx, cy) = cast::last_cursor().unwrap_or((0.0, 0.0));
    let m = cast::monitor_at(cx, cy)?;
    let frames = crate::ax::top_frames();
    let win = |key: String, pid: i32, class: String, caption: String, active: bool| Win {
        key,
        pid,
        class,
        desktop: String::new(),
        caption,
        x: m.x,
        y: m.y,
        w: m.w,
        h: m.h,
        active,
        exact: false,
        boxes: vec![],
    };
    // The active window first (front to back is unknown beyond that).
    let active = frames.iter().find(|f| f.active);
    let mut windows = vec![match active {
        Some(f) => win(f.key(), f.pid, f.app.clone(), f.title.clone(), true),
        None => win("screen".into(), UNKNOWN_PID, String::new(), String::new(), true),
    }];
    windows.extend(frames.iter().filter(|f| !f.active).map(|f| win(f.key(), f.pid, f.app.clone(), f.title.clone(), false)));
    Ok(Desk { windows, cursor: cast::last_cursor(), active_pid: Some(active.map_or(UNKNOWN_PID, |f| f.pid)) })
}

/// No standard way to raise another app's window on Wayland: true only if
/// `pid` is in front already.
pub(crate) fn activate(pid: i32) -> bool {
    crate::desk::invalidate();
    desk().ok().and_then(|d| d.active_pid) == Some(pid)
}
