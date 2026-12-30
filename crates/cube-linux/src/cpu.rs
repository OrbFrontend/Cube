//! The CPU time a command's processes use, to tell one that works from one
//! that waits (lab 93).

use std::fs;
use std::time::Duration;

/// Processes looked at, at most: some end and others start meanwhile.
const MOST: usize = 5_000;

/// What `pid`, those under it and those they have waited for used so far. It
/// can drop: what one used that nobody waited for goes with it.
pub fn used(pid: u32) -> Duration {
    // SAFETY: a plain call.
    let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1) as f64;
    let (mut todo, mut ticks, mut seen) = (vec![pid], 0, 0);
    while let Some(pid) = todo.pop().filter(|_| seen < MOST) {
        seen += 1;
        ticks += ticks_of(&fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default()).unwrap_or(0);
        // Each thread has the children it started itself.
        for thread in fs::read_dir(format!("/proc/{pid}/task")).into_iter().flatten().flatten() {
            let children = fs::read_to_string(thread.path().join("children")).unwrap_or_default();
            todo.extend(children.split_whitespace().filter_map(|p| p.parse::<u32>().ok()));
        }
    }
    Duration::from_secs_f64(ticks as f64 / hz)
}

/// utime, stime, cutime and cstime of a `/proc/PID/stat`. The name before them
/// can have spaces and brackets.
fn ticks_of(stat: &str) -> Option<u64> {
    let (_, fields) = stat.rsplit_once(')')?;
    let ticks: Vec<u64> = fields.split_whitespace().skip(11).take(4).filter_map(|t| t.parse().ok()).collect();
    (ticks.len() == 4).then(|| ticks.iter().sum())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_in_the_way_changes_nothing() {
        let rest = "S 1 2 3 4 5 6 7 8 9 10 100 20 3 4 20 0 1 0";
        assert_eq!(ticks_of(&format!("7 (sh) {rest}")), Some(127));
        assert_eq!(ticks_of(&format!("7 (a) 1 (b c) {rest}")), Some(127));
        assert_eq!(ticks_of(""), None);
    }
}
