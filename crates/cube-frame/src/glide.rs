//! The way a hand takes the pointer somewhere: a fast first move that lands
//! a little short, a slower correction that starts before it ends, a slight
//! bow and a tremor that grows with speed (lab 85). Platforms bring the
//! events; the path and its clock are here.

use std::hash::{BuildHasher, Hasher};
use std::thread::sleep;
use std::time::{Duration, Instant};

use crate::Display;

type Point = (f64, f64);

/// Between two points: 125 a second, what a plain USB mouse reports.
const TICK_MS: f64 = 8.0;
/// Nearer than this, the pointer is there.
const THERE: f64 = 3.0;
/// The longest a way takes, whatever the distance.
const LONGEST_MS: f64 = 1200.0;

/// Why a glide ended early, for the model. Nothing was pressed.
pub const TAKEN: &str = "the user used the mouse or keyboard while the pointer was on its way, so nothing was done there";

/// Take the pointer from `from` to `to`. `step` posts one motion, from where
/// the last one went. Points off every display are left out: each desktop
/// puts those somewhere else. Ends with an Err once `stop` is true.
pub fn run(from: Point, to: Point, displays: &[Display], stop: impl Fn() -> bool, step: impl FnMut(Point, Point) -> Result<(), String>) -> Result<(), String> {
    // NaN: the desktop doesn't say where the pointer is, so there is no way to draw.
    if !(from.0 - to.0).hypot(from.1 - to.1).is_finite() {
        return Ok(());
    }
    let mut way = path(from, to, &mut Rng(std::hash::RandomState::new().build_hasher().finish()));
    way.retain(|&(_, p)| p == to || displays.is_empty() || displays.iter().any(|d| d.bounds.contains(p.0, p.1)));
    play(from, &way, stop, step)
}

/// Each point leaves at its own time from the start, so slow events (a D-Bus
/// call each on some desktops) don't add up. One that is already late for
/// the next is left out, never the last.
fn play(from: Point, way: &[(Duration, Point)], stop: impl Fn() -> bool, mut step: impl FnMut(Point, Point) -> Result<(), String>) -> Result<(), String> {
    let start = Instant::now();
    let mut at = from;
    for (i, &(due, to)) in way.iter().enumerate() {
        if way.get(i + 1).is_some_and(|next| start.elapsed() >= next.0) {
            continue;
        }
        sleep(due.saturating_sub(start.elapsed()));
        if stop() {
            return Err(TAKEN.into());
        }
        step(at, to)?;
        at = to;
    }
    Ok(())
}

/// Where the pointer is and when, up to exactly `to`. Empty if it is there.
fn path(from: Point, to: Point, rng: &mut Rng) -> Vec<(Duration, Point)> {
    let (dx, dy) = (to.0 - from.0, to.1 - from.1);
    let dist = dx.hypot(dy);
    if dist < THERE {
        return vec![];
    }
    let (ux, uy) = (dx / dist, dy / dist);
    // Fitts's law for a target of 40 px, fitted to recorded movements, and
    // how much people differ from it (lab 85).
    let total = ((309.0 + 112.0 * (dist / 40.0 + 1.0).log2()) * rng.gauss(0.0, 0.25).exp()).min(LONGEST_MS);
    // Never past the target: what is behind it would see the pointer.
    let along = dist * rng.gauss(0.95, 0.04).min(1.0);
    let across = dist * rng.gauss(0.0, 0.03);
    let bow = dist * rng.gauss(0.0, 0.05);
    let first = total * rng.between(0.5, 0.7);
    let fix = first * rng.between(0.7, 0.95);

    let mut out: Vec<(Duration, Point)> = vec![];
    let (mut tremor, mut last) = (0.0, (0.0, 0.0));
    let mut t = TICK_MS;
    while t < total {
        let (p1, p2) = (min_jerk(t / first), min_jerk((t - fix) / (total - fix)));
        let s = along * p1 + (dist - along) * p2;
        let side = across * (p1 - p2) + bow * (std::f64::consts::PI * p1).sin();
        tremor = 0.8 * tremor + rng.gauss(0.0, 0.02) * (s - last.0).hypot(side - last.1);
        last = (s, side);
        let w = side + tremor * (1.0 - p2);
        // Whole pixels, and nothing while it stays on one, as from a mouse.
        let p = ((from.0 + ux * s - uy * w).round(), (from.1 + uy * s + ux * w).round());
        if out.last().map_or(from, |l| l.1) != p {
            out.push((Duration::from_secs_f64(t / 1000.0), p));
        }
        t += TICK_MS;
    }
    out.push((Duration::from_secs_f64(total / 1000.0), to));
    out
}

/// How far a smooth movement is at `u` of its time, both 0 to 1: no speed at
/// either end (Flash and Hogan's minimum jerk).
fn min_jerk(u: f64) -> f64 {
    let u = u.clamp(0.0, 1.0);
    u * u * u * (10.0 - 15.0 * u + 6.0 * u * u)
}

/// SplitMix64: plenty for a wobble.
struct Rng(u64);

impl Rng {
    /// 0 to 1.
    fn unit(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let z = (self.0 ^ (self.0 >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        let z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) >> 11) as f64 / (1u64 << 53) as f64
    }

    fn between(&mut self, a: f64, b: f64) -> f64 {
        a + (b - a) * self.unit()
    }

    /// Normal, but never more than two deviations off: no wild detours.
    fn gauss(&mut self, mean: f64, dev: f64) -> f64 {
        let r = (-2.0 * (1.0 - self.unit()).ln()).sqrt();
        mean + dev * (r * (std::f64::consts::TAU * self.unit()).cos()).clamp(-2.0, 2.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Rect;
    use std::cell::RefCell;

    const FROM: Point = (250.0, 650.0);
    const TO: Point = (1050.5, 250.25);

    fn length(p: Point) -> f64 {
        p.0.hypot(p.1)
    }

    #[test]
    fn a_path_is_a_hands() {
        for seed in 0..500 {
            let way = path(FROM, TO, &mut Rng(seed));
            let dist = length((TO.0 - FROM.0, TO.1 - FROM.1));
            assert_eq!(way.last().unwrap().1, TO, "exactly there, also between pixels");
            assert!(way.windows(2).all(|w| w[0].0 < w[1].0 && w[0].1 != w[1].1));
            let total = way.last().unwrap().0;
            assert!((400..=1200).contains(&total.as_millis()), "{total:?}");
            let (ux, uy) = ((TO.0 - FROM.0) / dist, (TO.1 - FROM.1) / dist);
            let mut before = FROM;
            let (mut fastest, mut peak) = (0.0, Duration::ZERO);
            for &(t, p) in &way {
                let d = (p.0 - FROM.0, p.1 - FROM.1);
                let (s, w) = (d.0 * ux + d.1 * uy, d.1 * ux - d.0 * uy);
                assert!((-3.0..=dist + 3.0).contains(&s), "never past the target: {s}");
                assert!(w.abs() < 0.2 * dist, "no detours: {w}");
                let v = length((p.0 - before.0, p.1 - before.1));
                if v > fastest {
                    (fastest, peak) = (v, t);
                }
                before = p;
            }
            assert!(peak < total / 2, "fastest early, then it aims");
            assert!(fastest < 0.1 * dist, "no jumps: {fastest}");
        }
    }

    #[test]
    fn no_way_where_there_is_none() {
        assert!(path(TO, (TO.0 + 1.0, TO.1 - 1.0), &mut Rng(1)).is_empty());
        let never = |_, _| -> Result<(), String> { panic!("moved") };
        assert_eq!(run((f64::NAN, f64::NAN), TO, &[], || false, never), Ok(()));
        assert_eq!(run(TO, TO, &[], || false, never), Ok(()));
    }

    #[test]
    fn it_stays_on_the_displays() {
        // Two displays side by side, the right one lower: the corner between is no place.
        let display = |id, x, y| Display { id, bounds: Rect { x, y, w: 100.0, h: 100.0 }, main: id == 1, label: String::new() };
        let ds = [display(1, 0.0, 0.0), display(2, 100.0, 80.0)];
        let went = RefCell::new(vec![]);
        run((10.0, 10.0), (190.0, 170.0), &ds, || false, |from, to| {
            assert_eq!(from, went.borrow().last().copied().unwrap_or((10.0, 10.0)));
            went.borrow_mut().push(to);
            Ok(())
        }).unwrap();
        let went = went.into_inner();
        assert_eq!(went.last(), Some(&(190.0, 170.0)));
        assert!(went.len() > 5 && went.iter().all(|p| ds.iter().any(|d| d.bounds.contains(p.0, p.1))));
    }

    #[test]
    fn slow_events_dont_add_up_and_you_can_stop_it() {
        let ms = Duration::from_millis;
        let way: Vec<_> = (1..=30u32).map(|i| (ms(8 * i as u64), (i as f64, 0.0))).collect();
        let went = RefCell::new(vec![]);
        let start = Instant::now();
        play((0.0, 0.0), &way, || false, |_, to| {
            sleep(ms(30));
            went.borrow_mut().push(to.0);
            Ok(())
        }).unwrap();
        // 30 events of 30 ms would take 900 ms, the way is 240.
        assert!(start.elapsed() < ms(900), "{:?}", start.elapsed());
        assert!(went.borrow().len() < 20 && went.borrow().last() == Some(&30.0));

        let sent = RefCell::new(0);
        let r = play((0.0, 0.0), &way, || *sent.borrow() == 3, |_, _| {
            *sent.borrow_mut() += 1;
            Ok(())
        });
        assert_eq!((r, sent.into_inner()), (Err(TAKEN.into()), 3));
    }
}
