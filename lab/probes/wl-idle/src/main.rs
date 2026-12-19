//! Probe: ext-idle-notify-v1 on KWin. Prints "idle" after TIMEOUT_MS without input and "active" on any input.
//! Usage: wl-idle [timeout_ms=500] [run_secs=20]
use std::time::{Duration, Instant};
use wayland_client::{Proxy, Connection, Dispatch, QueueHandle, globals::{registry_queue_init, GlobalListContents}, protocol::{wl_registry, wl_seat}};
use wayland_protocols::ext::idle_notify::v1::client::{ext_idle_notifier_v1::ExtIdleNotifierV1, ext_idle_notification_v1::{self, ExtIdleNotificationV1}};

struct State { t0: Instant, events: u32 }

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(_: &mut Self, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<wl_seat::WlSeat, ()> for State {
    fn event(_: &mut Self, _: &wl_seat::WlSeat, _: wl_seat::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<ExtIdleNotifierV1, ()> for State {
    fn event(_: &mut Self, _: &ExtIdleNotifierV1, _: <ExtIdleNotifierV1 as wayland_client::Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<ExtIdleNotificationV1, ()> for State {
    fn event(s: &mut Self, _: &ExtIdleNotificationV1, e: ext_idle_notification_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        s.events += 1;
        let t = s.t0.elapsed().as_secs_f64();
        match e {
            ext_idle_notification_v1::Event::Idled => println!("{t:7.2}s idle"),
            ext_idle_notification_v1::Event::Resumed => println!("{t:7.2}s active (input)"),
            _ => {}
        }
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let timeout: u32 = args.next().and_then(|a| a.parse().ok()).unwrap_or(500);
    let secs: u64 = args.next().and_then(|a| a.parse().ok()).unwrap_or(20);
    let conn = Connection::connect_to_env().expect("no Wayland display");
    let (globals, mut queue) = registry_queue_init::<State>(&conn).unwrap();
    let qh = queue.handle();
    let seat: wl_seat::WlSeat = globals.bind(&qh, 1..=7, ()).expect("no seat");
    let notifier: ExtIdleNotifierV1 = globals.bind(&qh, 1..=2, ()).expect("no ext_idle_notifier_v1");
    // v2 adds get_input_idle_notification, which ignores idle inhibitors (video players): that is what we want.
    let _n = if notifier.version() >= 2 { notifier.get_input_idle_notification(timeout, &seat, &qh, ()) } else { notifier.get_idle_notification(timeout, &seat, &qh, ()) };
    println!("ext_idle_notifier_v1 v{} bound, timeout {timeout} ms, watching {secs}s", notifier.version());
    let mut st = State { t0: Instant::now(), events: 0 };
    let end = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < end {
        queue.dispatch_pending(&mut st).unwrap();
        conn.flush().unwrap();
        if let Some(guard) = conn.prepare_read() {
            let fd = guard.connection_fd();
            let mut p = libc_poll(fd);
            if p > 0 { let _ = guard.read(); } else { drop(guard); }
            p = 0; let _ = p;
        }
    }
    println!("{} events", st.events);
}

fn libc_poll(fd: std::os::fd::BorrowedFd) -> i32 {
    use std::os::fd::AsRawFd;
    #[repr(C)] struct PollFd { fd: i32, events: i16, revents: i16 }
    unsafe extern "C" { fn poll(fds: *mut PollFd, n: u64, timeout: i32) -> i32; }
    let mut p = PollFd { fd: fd.as_raw_fd(), events: 1, revents: 0 };
    unsafe { poll(&mut p, 1, 100) }
}
