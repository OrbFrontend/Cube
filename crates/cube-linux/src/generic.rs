//! The generic Wayland desktop route (GNOME, Hyprland, Sway, COSMIC, …): only
//! cross-desktop standards (lab note 15).
//!
//! - The app in front: the AT-SPI window whose state is ACTIVE. An app without
//!   accessibility shows up as `UNKNOWN_PID` ("the app in front").
//! - Where windows are: unknown (Wayland doesn't say). Every window gets the
//!   bounds of the monitor the pointer was last on: Cube sees and points at
//!   the whole screen, as you see it ("screen mode").
//! - Capture and the pointer: the screen-sharing portal (`cast`).
//! - Activating another app's window: only where the compositor lists its
//!   windows (`toplevel`: Sway, labwc, niri, …); GNOME has no way. Its list
//!   then replaces accessibility's, which adds the pids it doesn't give.

use crate::cast;
use crate::desk::{Desk, UNKNOWN_PID, Win};
use crate::toplevel::{self, Top};

/// A window as this route knows it: everything but where it is.
#[derive(Debug, Clone, PartialEq)]
struct Open {
    key: String,
    pid: i32,
    app: String,
    title: String,
    active: bool,
}

/// The open windows, the active one first (front to back is unknown beyond
/// that). There is always a first: "screen" when none is known to be active.
fn open() -> Vec<Open> {
    let frames: Vec<Open> = crate::ax::top_frames().iter().map(|f| Open { key: f.key(), pid: f.pid, app: f.app.clone(), title: f.title.clone(), active: f.active }).collect();
    active_first(match toplevel::list() {
        Some(tops) => paired(tops, &frames),
        None => frames,
    })
}

fn active_first(mut windows: Vec<Open>) -> Vec<Open> {
    match windows.iter().position(|w| w.active) {
        Some(i) => windows[..=i].rotate_right(1),
        None => windows.insert(0, Open { key: "screen".into(), pid: UNKNOWN_PID, app: String::new(), title: String::new(), active: true }),
    }
    windows
}

/// The compositor's windows, minimized ones left out as on the other routes,
/// with the pid of the accessible window that has the same title. The active
/// one may have changed its title since: then it is the accessible window
/// that is active. Each accessible window is used once.
fn paired(tops: Vec<Top>, frames: &[Open]) -> Vec<Open> {
    let mut left: Vec<&Open> = frames.iter().collect();
    let mut take = |fits: &dyn Fn(&Open) -> bool| left.iter().position(|f| fits(f)).map(|i| left.remove(i).pid);
    let mut tops: Vec<Top> = tops.into_iter().filter(|t| !t.minimized).collect();
    tops.sort_by_key(|t| !t.active);
    tops.into_iter()
        .map(|t| {
            let same = |f: &Open| !t.title.is_empty() && f.title == t.title;
            let pid = take(&|f| same(f) && f.active == t.active).or_else(|| take(&same)).or_else(|| if t.active { take(&|f| f.active) } else { None });
            Open { key: format!("top:{}", t.serial), pid: pid.unwrap_or(UNKNOWN_PID), app: t.app, title: t.title, active: t.active }
        })
        .collect()
}

pub(crate) fn desk() -> Result<Desk, String> {
    let (cx, cy) = cast::last_cursor().unwrap_or((0.0, 0.0));
    let m = cast::monitor_at(cx, cy)?;
    let win = |o: Open| Win {
        key: o.key,
        pid: o.pid,
        class: o.app,
        desktop: String::new(),
        caption: o.title,
        x: m.x,
        y: m.y,
        w: m.w,
        h: m.h,
        active: o.active,
        exact: false,
        boxes: vec![],
    };
    let windows: Vec<Win> = open().into_iter().map(win).collect();
    Ok(Desk { cursor: cast::last_cursor(), active_pid: windows.first().map(|w| w.pid), windows })
}

/// The active window's pid and key.
pub(crate) fn active_window() -> (i32, String) {
    let w = open().swap_remove(0);
    (w.pid, w.key)
}

/// Bring `pid`'s window (the one with this `key`) to the front. Where the
/// compositor doesn't list its windows there is no way on Wayland: true only
/// if it is in front already.
pub(crate) fn activate(pid: i32, key: Option<&str>) -> bool {
    crate::desk::invalidate();
    let Some(w) = open().into_iter().find(|w| key.map_or(w.pid == pid, |k| w.key == k)) else { return false };
    w.active || w.key.strip_prefix("top:").and_then(|n| n.parse().ok()).is_some_and(toplevel::activate)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn top(serial: i32, title: &str, active: bool) -> Top {
        Top { serial, title: title.into(), app: "app".into(), active, minimized: false }
    }
    fn frame(pid: i32, title: &str, active: bool) -> Open {
        Open { key: format!("atspi:{pid}{title}"), pid, app: "a".into(), title: title.into(), active }
    }
    fn pids(tops: Vec<Top>, frames: &[Open]) -> Vec<(String, i32)> {
        active_first(paired(tops, frames)).into_iter().map(|w| (w.key, w.pid)).collect()
    }

    #[test]
    fn compositor_windows_get_the_pid_of_the_same_title() {
        let frames = [frame(10, "Inbox", false), frame(20, "Notes", true), frame(10, "Draft", false)];
        let got = pids(vec![top(1, "Draft", false), top(2, "game", false), top(3, "Notes", true)], &frames);
        assert_eq!(got, [("top:3".into(), 20), ("top:1".into(), 10), ("top:2".into(), UNKNOWN_PID)]);
    }

    #[test]
    fn a_new_title_on_the_active_window_still_finds_its_app() {
        let frames = [frame(20, "Notes", true), frame(10, "Inbox", false)];
        assert_eq!(pids(vec![top(1, "Notes *", true), top(2, "Inbox", false)], &frames), [("top:1".into(), 20), ("top:2".into(), 10)]);
        // Another window's title doesn't lend its app: this one is unknown.
        assert_eq!(pids(vec![top(1, "game", false)], &frames), [("screen".into(), UNKNOWN_PID), ("top:1".into(), UNKNOWN_PID)]);
    }

    #[test]
    fn focus_that_accessibility_has_not_noticed_goes_by_title() {
        let frames = [frame(20, "Notes", true), frame(10, "Inbox", false)];
        assert_eq!(pids(vec![top(1, "Notes", false), top(2, "Inbox", true)], &frames), [("top:2".into(), 10), ("top:1".into(), 20)]);
    }

    #[test]
    fn minimized_windows_are_left_out_and_order_is_kept() {
        let min = Top { minimized: true, ..top(4, "Hidden", false) };
        let got = pids(vec![top(1, "a", false), min, top(2, "b", false), top(3, "c", true)], &[]);
        assert_eq!(got.iter().map(|g| g.0.as_str()).collect::<Vec<_>>(), ["top:3", "top:1", "top:2"]);
    }
}
