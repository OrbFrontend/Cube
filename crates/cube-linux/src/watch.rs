//! Knowing when the user is busy.
//!
//! On X11 (`x11::watch`), XInput2 raw events say what happened: a key (and
//! whether it was Esc), a click and where, a move. Cube's own XTest input comes
//! from separate devices, so it is never mistaken for yours.
//!
//! On Wayland only screen readers may watch keys (KWin answers anyone else
//! "Only screen readers are allowed"), and /dev/input needs the `input`
//! group, which would let every process of the user read every keystroke. So
//! Cube uses `ext-idle-notify-v1` (v2, input idle: video players can't fake
//! activity), or on GNOME, which lacks it, Mutter's IdleMonitor over D-Bus.
//! Both say *that* the user is active, not what they pressed or where.
//!
//! Consequences on Wayland, versus macOS and X11:
//! - a click, a key and a mouse move all count as "you're using the computer";
//! - Esc can't be seen: `esc_since` is always false, and the pause shortcut
//!   (GlobalShortcuts portal, `pause_taps`) also sets `cancelled` for task mode;
//! - Cube's own injected input looks like the user's: it is ignored while
//!   `set_borrowing(true)` and for `OWN_SLACK_MS` after (lab note 12 measured it).

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, delegate_noop};
use wayland_protocols::ext::idle_notify::v1::client::{ext_idle_notification_v1, ext_idle_notification_v1::ExtIdleNotificationV1, ext_idle_notifier_v1::ExtIdleNotifierV1};

/// Idle after this long without input.
const IDLE_MS: u32 = 150;
/// Activity this soon after Cube's own input is Cube's.
const OWN_SLACK_MS: u64 = 250;

static CANCELLED: AtomicBool = AtomicBool::new(false);
static BORROWING: AtomicBool = AtomicBool::new(false);
/// Our injected input ends at (unix ms); activity before OWN_UNTIL + slack is ours.
static OWN_UNTIL_MS: AtomicU64 = AtomicU64::new(0);
/// Whose input is going on right now (between "resumed" and "idled"):
/// `NOBODY`'s, the `USER`'s, or, when Cube's own input started it, `CUBE`'s.
static INPUT_NOW: AtomicU8 = AtomicU8::new(NOBODY);
const NOBODY: u8 = 0;
const USER: u8 = 1;
const CUBE: u8 = 2;
/// Unix ms of the user's last input known to have ended.
static LAST_INPUT_MS: AtomicU64 = AtomicU64::new(0);
static PAUSE_TAPS: AtomicU64 = AtomicU64::new(0);
/// X11 only: unix ms of the user's last key, last Esc, and last click (with where).
static LAST_KEY_MS: AtomicU64 = AtomicU64::new(0);
static LAST_ESC_MS: AtomicU64 = AtomicU64::new(0);
static LAST_CLICK: std::sync::Mutex<Option<(u64, f64, f64)>> = std::sync::Mutex::new(None);

/// Unix time in ms.
pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

struct State;

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(_: &mut Self, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}
delegate_noop!(State: ignore wl_seat::WlSeat);
delegate_noop!(State: ignore ExtIdleNotifierV1);
impl Dispatch<ExtIdleNotificationV1, ()> for State {
    fn event(_: &mut Self, _: &ExtIdleNotificationV1, e: ext_idle_notification_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match e {
            ext_idle_notification_v1::Event::Resumed => resumed(),
            ext_idle_notification_v1::Event::Idled => idled(),
            _ => {}
        }
    }
}

/// Input started (after `IDLE_MS` without any).
fn resumed() {
    let t = now();
    let ours = BORROWING.load(Ordering::Relaxed) || t <= OWN_UNTIL_MS.load(Ordering::Relaxed) + OWN_SLACK_MS;
    INPUT_NOW.store(if ours { CUBE } else { USER }, Ordering::Relaxed);
    if !ours {
        LAST_INPUT_MS.store(t, Ordering::Relaxed);
    }
}

/// No input for `IDLE_MS`.
fn idled() {
    if INPUT_NOW.swap(NOBODY, Ordering::Relaxed) == USER {
        LAST_INPUT_MS.store(now().saturating_sub(IDLE_MS as u64), Ordering::Relaxed);
    }
}

/// GNOME has no ext-idle-notify; Mutter reports idle time over D-Bus
/// instead. Polled every 100 ms and fed to the same bookkeeping. Untested
/// (no GNOME on the development box, lab note 15).
fn start_mutter() -> Result<(), String> {
    let idle = || -> Result<u64, String> {
        let conn = crate::bus::session()?;
        crate::bus::call::<_, u64>(conn, "org.gnome.Mutter.IdleMonitor", "/org/gnome/Mutter/IdleMonitor/Core", "org.gnome.Mutter.IdleMonitor", "GetIdletime", &())
    };
    idle()?;
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(std::time::Duration::from_millis(100));
            match idle() {
                Ok(ms) if ms < IDLE_MS as u64 => match INPUT_NOW.load(Ordering::Relaxed) {
                    NOBODY => resumed(),
                    USER => LAST_INPUT_MS.store(now(), Ordering::Relaxed),
                    _ => {}
                },
                Ok(_) => idled(),
                Err(e) => {
                    eprintln!("idle watch (Mutter) stopped: {e}");
                    return;
                }
            }
        }
    });
    Ok(())
}

static STARTED: OnceLock<bool> = OnceLock::new();

/// Start watching on a thread of its own. False if neither XInput2 (X11) nor
/// ext-idle-notify (Wayland) is there: then Cube can't tell when you're busy.
pub fn start() -> bool {
    crate::shortcuts::listen_signal();
    *STARTED.get_or_init(|| {
        if crate::desk::route() == crate::desk::Route::X11 {
            return crate::x11::watch().inspect_err(|e| eprintln!("can't watch input: {e}")).is_ok();
        }
        let ok = start_idle_notify()
            || start_mutter()
                .inspect(|_| eprintln!("idle watch: Mutter's IdleMonitor (no ext-idle-notify here)"))
                .inspect_err(|e| eprintln!("no Mutter IdleMonitor either: {e}"))
                .is_ok();
        if ok {
            crate::shortcuts::start();
        }
        ok
    })
}

/// Follow ext-idle-notify on a thread of its own. True once it listens.
fn start_idle_notify() -> bool {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let run = || -> Result<(), String> {
            let conn = Connection::connect_to_env().map_err(|e| e.to_string())?;
            let (globals, mut queue) = registry_queue_init::<State>(&conn).map_err(|e| e.to_string())?;
            let qh = queue.handle();
            let seat: wl_seat::WlSeat = globals.bind(&qh, 1..=7, ()).map_err(|e| e.to_string())?;
            let notifier: ExtIdleNotifierV1 = globals.bind(&qh, 1..=2, ()).map_err(|e| e.to_string())?;
            let _n = if notifier.version() >= 2 {
                notifier.get_input_idle_notification(IDLE_MS, &seat, &qh, ())
            } else {
                notifier.get_idle_notification(IDLE_MS, &seat, &qh, ())
            };
            let _ = tx.send(true);
            let mut st = State;
            loop {
                queue.blocking_dispatch(&mut st).map_err(|e| e.to_string())?;
            }
        };
        if let Err(e) = run() {
            eprintln!("idle watch stopped: {e}");
            let _ = tx.send(false);
        }
    });
    rx.recv().unwrap_or(false)
}

pub(crate) fn watching() -> bool {
    STARTED.get().copied().unwrap_or(false)
}

/// The pause shortcut was pressed since the run started (task mode: stop).
pub fn cancelled() -> bool {
    CANCELLED.load(Ordering::Relaxed)
}

/// Bracket Cube's own injected input so it doesn't count as the user's.
pub fn set_borrowing(on: bool) {
    BORROWING.store(on, Ordering::Relaxed);
    if !on {
        // Activity in the next moment is still Cube's.
        OWN_UNTIL_MS.store(now(), Ordering::Relaxed);
    }
}

/// The user's last input as unix ms: now while they are active.
fn last_input_ms() -> u64 {
    if INPUT_NOW.load(Ordering::Relaxed) == USER { now() } else { LAST_INPUT_MS.load(Ordering::Relaxed) }
}

/// Seconds since the user last used the mouse or keyboard.
pub(crate) fn idle_secs() -> f64 {
    let last = last_input_ms();
    if last == 0 { f64::INFINITY } else { now().saturating_sub(last) as f64 / 1000.0 }
}

/// Did the user touch mouse/keyboard after `since_ms` (unix millis)?
pub fn user_input_since(since_ms: u64) -> bool {
    last_input_ms() > since_ms
}

fn x11() -> bool {
    crate::desk::route() == crate::desk::Route::X11
}

/// The user's click after `since_ms`, and where. On Wayland the input's kind
/// is unknown: any input counts as a click, at an unknown point (NaN).
pub fn user_click_since(since_ms: u64) -> Option<(f64, f64)> {
    if x11() {
        return LAST_CLICK.lock().unwrap().filter(|(t, _, _)| *t > since_ms).map(|(_, x, y)| (x, y));
    }
    user_input_since(since_ms).then_some((f64::NAN, f64::NAN))
}

/// A key from the user after `since_ms` (X11 only; Wayland can't tell keys from clicks).
pub fn user_key_since(since_ms: u64) -> bool {
    x11() && LAST_KEY_MS.load(Ordering::Relaxed) > since_ms
}

/// Esc after `since_ms` (X11 only: Wayland doesn't show keys). The pause
/// shortcut is reported through `pause_taps` only: reporting it here too
/// would pause and then, through the pause toggle, resume at once.
pub fn esc_since(since_ms: u64) -> bool {
    x11() && LAST_ESC_MS.load(Ordering::Relaxed) > since_ms
}

/// X11: the user moved the pointer or turned the wheel.
pub(crate) fn user_moved() {
    LAST_INPUT_MS.store(now(), Ordering::Relaxed);
}

/// X11: the user pressed a key.
pub(crate) fn user_key(esc: bool) {
    let t = now();
    LAST_INPUT_MS.store(t, Ordering::Relaxed);
    LAST_KEY_MS.store(t, Ordering::Relaxed);
    if esc {
        LAST_ESC_MS.store(t, Ordering::Relaxed);
        CANCELLED.store(true, Ordering::Relaxed);
    }
}

/// X11: the user clicked (at the pointer, if known).
pub(crate) fn user_click(at: Option<(f64, f64)>) {
    let t = now();
    LAST_INPUT_MS.store(t, Ordering::Relaxed);
    let (x, y) = at.unwrap_or((f64::NAN, f64::NAN));
    *LAST_CLICK.lock().unwrap() = Some((t, x, y));
}

/// How many times the pause shortcut has been pressed.
pub fn pause_taps() -> u64 {
    PAUSE_TAPS.load(Ordering::Relaxed)
}

/// The pause shortcut fired.
pub(crate) fn pause_pressed() {
    PAUSE_TAPS.fetch_add(1, Ordering::Relaxed);
    CANCELLED.store(true, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_input_and_user_input() {
        // The bookkeeping the idle events drive (events need a live compositor).
        INPUT_NOW.store(NOBODY, Ordering::Relaxed);
        LAST_INPUT_MS.store(0, Ordering::Relaxed);
        assert_eq!(idle_secs(), f64::INFINITY);
        let t0 = now();
        LAST_INPUT_MS.store(t0 - 2000, Ordering::Relaxed);
        assert!(idle_secs() >= 2.0);
        assert!(!user_input_since(t0 - 1000) && user_input_since(t0 - 3000));
        INPUT_NOW.store(CUBE, Ordering::Relaxed);
        assert!(!user_input_since(t0), "Cube's own activity is not the user's");
        INPUT_NOW.store(USER, Ordering::Relaxed);
        assert!(user_input_since(t0 - 1) && idle_secs() < 0.1, "the user is active right now");
        assert!(user_click_since(t0 - 1).is_some() && !user_key_since(t0 - 1));
        INPUT_NOW.store(NOBODY, Ordering::Relaxed);
    }
}
