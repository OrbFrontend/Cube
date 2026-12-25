//! Reading a look before it is final (lab 57). After a change the screen
//! must hold still for a while (`agent::settle`). From the first capture
//! that matches the one before, its text and the app's controls are read
//! while the hold runs. If the look ends up being that picture, they are ready.
//!
//! Text is reused only for the very same picture: the security rules decide
//! on what was read, so what goes out must be what they saw. The controls
//! may also come from a picture that differs by no more than a blinking caret,
//! unless there are rules.

use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use platform::ocr::TextMark;
use platform::screen::{self, Frame};
use platform::ax;

/// Pictures whose text is kept: with a caret blinking, the two states.
const KEPT: usize = 2;
/// A look comes right after its settling pass. After a pause or a hold in
/// between, the controls may have changed behind the same picture.
const FRESH: Duration = Duration::from_secs(2);

pub(crate) type Text = (Result<Vec<TextMark>, String>, Duration);
/// A picture's JPEG and its text.
type Read = Result<(Vec<u8>, Text), String>;
/// The app's controls, and what had the keyboard.
pub(crate) type Walk = (ax::Controls, Option<ax::Focused>, Duration);

/// Load text recognition now, off to the side: ~0.2 s that the first look
/// would wait for. A failure shows at that look.
pub(crate) fn warm() {
    std::thread::spawn(platform::ocr::prepare);
}

/// What was ready for a look, if anything.
#[derive(Default)]
pub(crate) struct Early {
    pub(crate) text: Option<Text>,
    pub(crate) walk: Option<Walk>,
    /// Why the text and the controls weren't, for the timing in saved looks.
    pub(crate) miss: [Option<String>; 2],
}

struct Job<T> {
    of: Frame,
    worker: JoinHandle<T>,
}

impl<T: Send + 'static> Job<T> {
    fn start(of: &Frame, work: impl FnOnce(&Frame) -> T + Send + 'static) -> Self {
        let frame = of.clone();
        Self { of: of.clone(), worker: std::thread::spawn(move || work(&frame)) }
    }
}

/// Work on the pictures of one settling pass. Dropped, it finishes unread.
pub(crate) struct Ahead {
    pid: i32,
    screen: bool,
    /// Security rules apply: nothing is reused for another picture.
    strict: bool,
    reads: Vec<Job<Read>>,
    walk: Option<Job<Walk>>,
    /// When a picture last held.
    at: Instant,
}

impl Ahead {
    pub(crate) fn new(pid: i32, screen: bool, strict: bool) -> Self {
        Self { pid, screen, strict, reads: vec![], walk: None, at: Instant::now() }
    }

    /// `frame` matches the capture before it: it may be the look. One read
    /// and one walk run at a time, so a wrong guess costs the look at most the
    /// rest of one read (OCR takes one picture at a time). A second walk
    /// beside an outdated one slowed the look's own (lab 58).
    pub(crate) fn held(&mut self, frame: &Frame) {
        self.at = Instant::now();
        if !self.reads.iter().any(|r| r.of.same_picture(frame)) && self.reads.iter().all(|r| r.worker.is_finished()) {
            if self.reads.len() == KEPT {
                self.reads.remove(0);
            }
            self.reads.push(Job::start(frame, |f| {
                let jpeg = screen::jpeg(f)?;
                let text = read(f, &jpeg);
                Ok((jpeg, text))
            }));
        }
        if self.walk.as_ref().is_none_or(|w| !walk_holds(&w.of, frame, self.strict) && w.worker.is_finished()) {
            let (pid, screen) = (self.pid, self.screen);
            self.walk = Some(Job::start(frame, move |f| walk(pid, f.bounds, screen)));
        }
    }

    /// The JPEG of `frame` and what was read of it, waiting for work on it
    /// that still runs.
    pub(crate) fn finish(self, pid: i32, screen: bool, frame: &Frame) -> (Option<Vec<u8>>, Early) {
        if (self.pid, self.screen) != (pid, screen) || self.at.elapsed() > FRESH {
            let why = if self.at.elapsed() > FRESH { "too old" } else { "another app or view" };
            return (None, Early { miss: [Some(why.into()), Some(why.into())], ..Default::default() });
        }
        let miss = if crate::config::debug() { self.miss(frame) } else { [None, None] };
        let read = self.reads.into_iter().find(|r| r.of.same_picture(frame)).and_then(|r| r.worker.join().ok()?.ok());
        let walk = self.walk.filter(|w| walk_holds(&w.of, frame, self.strict)).and_then(|w| w.worker.join().ok());
        let (jpeg, text) = read.unzip();
        (jpeg, Early { text, walk, miss })
    }

    /// Why no text read, and no walk, is of `frame`. None: one is.
    fn miss(&self, frame: &Frame) -> [Option<String>; 2] {
        let read = self.reads.iter().any(|r| r.of.same_picture(frame));
        let walked = self.walk.iter().any(|w| walk_holds(&w.of, frame, self.strict));
        [(!read).then(|| far(&self.reads, frame)), (!walked).then(|| far(self.walk.as_slice(), frame))]
    }
}

/// How far the nearest picture worked on is from `frame`, in numbers only.
fn far<T>(jobs: &[Job<T>], frame: &Frame) -> String {
    if jobs.is_empty() {
        return "nothing held still".into();
    }
    match jobs.iter().filter_map(|j| screen::differing(&j.of, frame)).min_by_key(|d| d.0) {
        Some((n, [x, y, w, h])) => format!("{n} px differ in {w}x{h} at {x},{y}"),
        None => "the view moved or changed size".into(),
    }
}

fn walk_holds(of: &Frame, frame: &Frame, strict: bool) -> bool {
    of.same_picture(frame) || !strict && screen::only_caret_differs(of, frame)
}

/// The text in `frame`, given as `jpeg`.
pub(crate) fn read(frame: &Frame, jpeg: &[u8]) -> Text {
    let start = Instant::now();
    let text = platform::ocr::recognize_at_scale(jpeg, frame.enlargement());
    (text, start.elapsed())
}

/// The app's controls in `bounds`, and what has the keyboard. With `screen`,
/// only controls no other app's window covers.
pub(crate) fn walk(pid: i32, bounds: ax::Rect, screen: bool) -> Walk {
    let start = Instant::now();
    let mut controls = ax::controls_in(pid, bounds, 120);
    if screen {
        let wins = screen::windows();
        controls.list.retain(|c| {
            let (cx, cy) = (c.frame.x + c.frame.w / 2.0, c.frame.y + c.frame.h / 2.0);
            wins.iter().find(|w| w.bounds.contains(cx, cy)).is_none_or(|w| w.pid == pid)
        });
    }
    let focus = ax::focused(pid);
    (controls, focus, start.elapsed())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(v: u8) -> Frame {
        Frame::new(64, 64, vec![v; 64 * 64 * 4], ax::Rect { x: 0.0, y: 0.0, w: 64.0, h: 64.0 })
    }

    fn done(of: Frame, name: &'static str) -> Job<Read> {
        Job::start(&of, move |_| Ok((name.as_bytes().to_vec(), (Ok(vec![]), Duration::ZERO))))
    }

    fn ahead(reads: Vec<Job<Read>>, walked: Frame) -> Ahead {
        Ahead { pid: 7, screen: false, strict: false, reads, walk: Some(Job::start(&walked, |_| (ax::Controls::default(), None, Duration::ZERO))), at: Instant::now() }
    }

    #[test]
    fn only_the_same_picture_gives_its_text() {
        let made = || ahead(vec![done(frame(1), "one"), done(frame(2), "two")], frame(2));
        let (jpeg, early) = made().finish(7, false, &frame(2));
        assert_eq!(jpeg.as_deref(), Some(&b"two"[..]));
        assert!(early.text.is_some() && early.walk.is_some());
        // One pixel by one level, far under "still": text could hide there.
        let mut px = vec![2; 64 * 64 * 4];
        px[0] = 3;
        let near = Frame::new(64, 64, px, frame(2).bounds);
        let (jpeg, early) = made().finish(7, false, &near);
        assert!(jpeg.is_none() && early.text.is_none() && early.walk.is_some());
        let strict = Ahead { strict: true, ..made() };
        assert!(strict.finish(7, false, &near).1.walk.is_none(), "with rules, only the same picture");
        // Moved, or another app by now: nothing holds.
        let mut moved = frame(2);
        moved.bounds.x = 5.0;
        let (jpeg, early) = made().finish(7, false, &moved);
        assert!(jpeg.is_none() && early.text.is_none() && early.walk.is_none());
        let (jpeg, early) = made().finish(8, false, &frame(2));
        assert!(jpeg.is_none() && early.text.is_none() && early.walk.is_none());
        // A pause came in between.
        let old = Ahead { at: Instant::now().checked_sub(FRESH * 2).unwrap(), ..made() };
        let (jpeg, early) = old.finish(7, false, &frame(2));
        assert!(jpeg.is_none() && early.text.is_none() && early.walk.is_none());
    }

    #[test]
    fn a_miss_says_how_far_off_it_was() {
        let mut px = vec![1; 64 * 64 * 4];
        px[(3 * 64 + 5) * 4] = 9;
        let near = Frame::new(64, 64, px, frame(1).bounds);
        let made = ahead(vec![done(frame(1), "one"), done(frame(2), "two")], frame(1));
        assert_eq!(made.miss(&near)[0].as_deref(), Some("1 px differ in 1x1 at 5,3"));
        assert_eq!(made.miss(&frame(1)), [None, None]);
        let [text, walk] = made.miss(&frame(2));
        assert_eq!((text, walk.as_deref()), (None, Some("4096 px differ in 64x64 at 0,0")));
        assert_eq!(ahead(vec![], frame(1)).miss(&near)[0].as_deref(), Some("nothing held still"));
    }

    #[test]
    fn a_failed_or_panicked_read_is_read_again() {
        let failed = Job::start(&frame(1), |_| Err("no JPEG".to_string()));
        assert!(ahead(vec![failed], frame(1)).finish(7, false, &frame(1)).1.text.is_none());
        let panicked = Job::start(&frame(1), |_| panic!("expected in this test"));
        assert!(ahead(vec![panicked], frame(1)).finish(7, false, &frame(1)).1.text.is_none());
    }
}
