//! Local dates and times. What is saved keeps milliseconds since 1970;
//! the model and the TUI read them as text.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Now, in ms since 1970.
pub fn now_ms() -> u64 {
    ms_of(SystemTime::now())
}

pub(crate) fn ms_of(t: SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64
}

/// `at`, past or future, in ms since 1970.
pub(crate) fn ms_at(at: Instant) -> u64 {
    let (now, ms) = (Instant::now(), |d: Duration| d.as_millis() as u64);
    if at > now { now_ms() + ms(at - now) } else { now_ms().saturating_sub(ms(now - at)) }
}

/// Local wall-clock time of `ms`, HH:MM:SS.
pub fn time(ms: u64) -> String {
    let [.., h, m, s] = local(ms);
    format!("{h:02}:{m:02}:{s:02}")
}

/// Local date of `ms`, YYYY-MM-DD.
pub fn date(ms: u64) -> String {
    let [y, m, d, ..] = local(ms);
    format!("{y:04}-{m:02}-{d:02}")
}

/// `ms` as YYYY-MM-DD HH:MM.
pub fn stamp(ms: u64) -> String {
    format!("{} {}", date(ms), &time(ms)[..5])
}

/// The time of `ms`, with its date unless that is today.
pub(crate) fn time_or_date(ms: u64) -> String {
    if date(ms) == date(now_ms()) { time(ms) } else { format!("{} {}", date(ms), time(ms)) }
}

/// Year, month, day, hour, minute and second in the local time zone.
#[cfg(unix)]
fn local(ms: u64) -> [i32; 6] {
    let t = (ms / 1000) as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&t, &mut tm) };
    [tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min, tm.tm_sec]
}

#[cfg(windows)]
fn local(ms: u64) -> [i32; 6] {
    #[repr(C)]
    #[derive(Default)]
    struct SystemTime {
        year: u16,
        month: u16,
        weekday: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        ms: u16,
    }
    #[repr(C)]
    struct FileTime {
        low: u32,
        high: u32,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn FileTimeToSystemTime(t: *const FileTime, out: *mut SystemTime) -> i32;
        fn SystemTimeToTzSpecificLocalTime(zone: *const std::ffi::c_void, utc: *const SystemTime, out: *mut SystemTime) -> i32;
    }
    // A file time counts 100 ns from 1601.
    let ticks = (ms + 11_644_473_600_000) * 10_000;
    let file = FileTime { low: ticks as u32, high: (ticks >> 32) as u32 };
    let (mut utc, mut t) = (SystemTime::default(), SystemTime::default());
    unsafe {
        FileTimeToSystemTime(&file, &mut utc);
        SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut t);
    }
    [t.year, t.month, t.day, t.hour, t.minute, t.second].map(i32::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_and_dates_are_local() {
        // Noon UTC is the same day from UTC-12 to UTC+11.
        let noon = 1_766_664_000_000;
        assert!(date(noon).starts_with("2025-12-2"), "{}", date(noon));
        assert!(time(noon).ends_with(":00") && time(noon).len() == 8);
        assert_eq!(stamp(noon), format!("{} {}", date(noon), &time(noon)[..5]));
        assert_eq!(time_or_date(noon), format!("{} {}", date(noon), time(noon)));
        let now = now_ms();
        assert!([time(now), time(now + 1000)].contains(&time_or_date(now)) || date(now) != date(now_ms()));
        assert!(ms_at(Instant::now()).abs_diff(now_ms()) < 1000);
        assert!(ms_at(Instant::now() + Duration::from_secs(60)).abs_diff(now + 60_000) < 1000);
    }
}
