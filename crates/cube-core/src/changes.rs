//! Whether anything was changed since a look, for `Engine::rewind`: a
//! conversation that goes back over words alone needn't hear of it.
//!
//! An edit and an act on screen are known. So is a shell command that was seen
//! to change a file (`platform::files`, on Linux only), or that could reach
//! what no look at files tells of: the network, an app. Of any other its plan
//! says where it could write, and only a rewind looks there for what is newer.

use std::collections::BTreeSet;
use std::fs::Metadata;
use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use platform::files::Touched;
use platform::sandbox::{Net, Plan, Point, Rest};
use serde::{Deserialize, Deserializer, Serialize};

use crate::files::{home, is_cache};

/// The longest a rewind looks for changes. Past it, there may be some.
const LOOK_FOR: Duration = Duration::from_secs(2);

/// What a call changed, or all that an agent did.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum Effect {
    #[default]
    Nothing,
    /// Cube can't tell. If it changed something, that is in `at`, and no older
    /// than `from`, in ms since 1970.
    Within { from: u64, at: BTreeSet<String> },
    /// Something, or it could have been anywhere.
    Changed,
}

impl Effect {
    pub(crate) fn add(&mut self, other: Self) {
        match (&mut *self, other) {
            (Self::Changed, _) | (_, Self::Nothing) => {}
            (Self::Within { from, at }, Self::Within { from: other, at: more }) => {
                *from = other.min(*from);
                at.extend(more);
            }
            (_, other) => *self = other,
        }
    }

    /// Of a command held to `plan` that began at `from` and wasn't seen to
    /// change a file. `connected`: it used the way out that Cube has for it.
    /// `temporary`: whether a path is the session's own.
    pub(crate) fn held_to(plan: Option<&Plan>, connected: bool, from: u64, temporary: &dyn Fn(&Path) -> bool) -> Self {
        // An app can do for it what it can't do itself, and nothing says what
        // it sent.
        let Some(plan) = plan.filter(|p| !p.desktop && p.rest != Rest::Write && p.net != Net::On && !connected) else { return Self::Changed };
        let home = home();
        let mut at = BTreeSet::new();
        for point in plan.points.values() {
            let Point::Real { at: open, write: true } = point else { continue };
            if temporary(open) {
                continue;
            }
            match open.to_str() {
                Some(p) if !home.as_ref().is_some_and(|h| h.starts_with(open)) => at.insert(p.to_string()),
                // All of home takes too long.
                _ => return Self::Changed,
            };
        }
        if at.is_empty() { Self::Nothing } else { Self::Within { from, at } }
    }

    /// One on disk. A build from source kept it another way for a while: then
    /// there is no telling.
    pub(crate) fn read<'de, D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        Ok(serde_json::from_value(serde_json::Value::deserialize(from)?).unwrap_or(Self::Changed))
    }
}

/// Whether a command changed one of these files. `temporary`: whether a path
/// is the session's own.
pub(crate) fn changed(t: &Touched, temporary: &dyn Fn(&Path) -> bool) -> bool {
    let home = home();
    let mut paths = t.changed.iter().map(|(p, _)| p).chain(&t.created).chain(&t.deleted);
    paths.any(|p| !temporary(p) && counts(p, home.as_deref()))
}

/// What was changed in a conversation, by the look whose turn tells the model,
/// and what else it was told that a rewind may have to take back.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Changes {
    /// The last such look, by its id. 0: none.
    last: u64,
    /// The last whose turn has a command that Cube can't tell of, and where
    /// all of those could write.
    unsure: u64,
    within: BTreeSet<String>,
    /// Those that began before the look that tells of them, as one that went on
    /// in the background: when, and that look. A look between the two doesn't
    /// tell what they had done by then.
    late: Vec<(u64, u64)>,
    /// The first look whose turn says that something is still to come: a wake,
    /// or the result of a command or an agent. 0: none.
    waits: u64,
    /// The last whose turn says that the next command starts in another folder.
    moved: u64,
}

impl Changes {
    /// In place of an id: the next look tells it.
    pub(crate) const NEXT: u64 = u64::MAX;

    /// Of a session from before this was kept.
    pub(crate) fn unknown() -> Self {
        Self { last: Self::NEXT, ..Self::default() }
    }

    pub(crate) fn add(&mut self, effect: Effect, look: u64) {
        match effect {
            Effect::Nothing => {}
            Effect::Within { from, at } => {
                self.unsure = self.unsure.max(look);
                self.within.extend(at);
                if from < look {
                    // Without those it covers.
                    self.late.retain(|(began, told)| *began < from || *told > look);
                    self.late.push((from, look));
                }
            }
            Effect::Changed => self.last = self.last.max(look),
        }
    }

    /// The turn of this look says that something is still to come.
    pub(crate) fn waits_in(&mut self, look: u64) {
        if self.waits == 0 {
            self.waits = look;
        }
    }

    /// The turn of this look says that commands start in another folder.
    pub(crate) fn moved_in(&mut self, look: u64) {
        self.moved = self.moved.max(look);
    }

    /// The model reads this look.
    pub(crate) fn told_in(&mut self, look: u64) {
        for at in [&mut self.last, &mut self.unsure, &mut self.moved].into_iter().chain(self.late.iter_mut().map(|(_, told)| told)) {
            if *at == Self::NEXT {
                *at = look;
            }
        }
    }

    /// Whether something may have changed that the conversation before `look`
    /// doesn't tell.
    pub(crate) fn since(&self, look: u64) -> bool {
        let from = self.late.iter().filter(|(_, told)| *told >= look).map(|(began, _)| *began).fold(look, u64::min);
        self.last >= look || self.unsure >= look && newer(&self.within, from)
    }

    /// Whether the conversation before `look` says that something is to come.
    pub(crate) fn waits_before(&self, look: u64) -> bool {
        (1..look).contains(&self.waits)
    }

    /// Whether it names another folder than the one commands start in now.
    pub(crate) fn moved_since(&self, look: u64) -> bool {
        self.moved >= look
    }

    /// The conversation goes on from before `look`.
    pub(crate) fn rewound(&mut self, look: u64) {
        if self.waits >= look {
            self.waits = 0;
        }
    }
}

/// Whether a change of this file matters: not to a cache. Git's index does, as
/// it has what is staged: commands that only read leave it alone
/// (`Access::environment`).
fn counts(path: &Path, home: Option<&Path>) -> bool {
    !path.ends_with(".DS_Store") && !is_cache(path, home)
}

/// Whether anything in these folders changed since `since`, in ms since 1970,
/// or may have. Whoever did it: the model may count on how it was.
fn newer(within: &BTreeSet<String>, since: u64) -> bool {
    let (tx, rx) = mpsc::channel();
    let (within, until) = (within.clone(), Instant::now() + LOOK_FOR);
    // On a thread of its own: a disk that doesn't answer holds only that one.
    let looks = std::thread::Builder::new().name("changes".into()).spawn(move || tx.send(scan(&within, since, until)));
    looks.is_err() || rx.recv_timeout(until.saturating_duration_since(Instant::now())).unwrap_or(true)
}

/// `newer`, given up at `until`. What can't be read may have changed, too.
fn scan(within: &BTreeSet<String>, since: u64, until: Instant) -> bool {
    let home = home();
    // Check files as they come. Only folders need to be kept for later.
    let mut next = vec![];
    let visit = |path: &Path, meta: Metadata, next: &mut Vec<std::path::PathBuf>| {
        if !counts(path, home.as_deref()) {
            return false;
        }
        // A folder's time tells what was deleted from it.
        if changed_at(&meta) >= since {
            return true;
        }
        if meta.is_dir() && !path.ends_with("node_modules") {
            next.push(path.to_path_buf());
        }
        false
    };
    for root in within.iter().map(Path::new) {
        if Instant::now() >= until {
            return true;
        }
        // The folder it was in is listed later, or was.
        if root.ancestors().skip(1).filter_map(Path::to_str).any(|p| within.contains(p)) {
            continue;
        }
        let Ok(meta) = std::fs::symlink_metadata(root) else { return true };
        if visit(root, meta, &mut next) {
            return true;
        }
    }
    while let Some(path) = next.pop() {
        if Instant::now() >= until {
            return true;
        }
        if path.join("CACHEDIR.TAG").exists() {
            continue;
        }
        let Ok(inside) = std::fs::read_dir(&path) else { return true };
        for entry in inside {
            let Ok(entry) = entry else { return true };
            let Ok(meta) = entry.metadata() else { return true };
            if Instant::now() >= until || visit(&entry.path(), meta, &mut next) {
                return true;
            }
        }
    }
    false
}

/// In ms since 1970. A file moved or copied here can keep the time it was
/// written, but not this one.
#[cfg(unix)]
fn changed_at(meta: &Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt;
    let ms = |s: i64, ns: i64| u64::try_from(s * 1000 + ns / 1_000_000).unwrap_or(0);
    ms(meta.ctime(), meta.ctime_nsec()).max(ms(meta.mtime(), meta.mtime_nsec()))
}

#[cfg(windows)]
fn changed_at(meta: &Metadata) -> u64 {
    let at = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
    // One that has no time may be new.
    at.map_or(u64::MAX, |d| d.as_millis() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::now_ms;
    use crate::testing::{Temp, write};

    /// Now, with all that was written before it older, however coarse the
    /// times of the files are.
    fn later() -> u64 {
        std::thread::sleep(Duration::from_millis(20));
        let now = now_ms();
        std::thread::sleep(Duration::from_millis(20));
        now
    }

    fn only(dir: &Path) -> BTreeSet<String> {
        [dir.to_str().unwrap().to_string()].into()
    }

    /// A command that went on in the background wrote before the user did, and
    /// its result came after: going back to that message has to tell.
    #[test]
    fn what_a_command_did_before_the_look_that_tells_of_it() {
        let dir = Temp::made("changes-late");
        let from = later();
        write(&dir.join("made"), "x");
        let message = later();
        let mut changes = Changes::default();
        changes.add(Effect::Within { from, at: only(&dir) }, Changes::NEXT);
        assert!(changes.since(message), "not told yet");
        changes.told_in(message + 10);
        assert!(changes.since(message) && changes.since(message + 10));
        assert!(!changes.since(message + 11), "told before it");
        // One that began in the turn of its look, and only read.
        let mut changes = Changes::default();
        changes.add(Effect::Within { from: message, at: only(&dir) }, message);
        assert!(!changes.since(message) && changes.late.is_empty());
        // An earlier one that told later has all there is to say of the others.
        for (from, look) in [(5, 9), (6, 8), (3, 9), (7, 20)] {
            changes.add(Effect::Within { from, at: only(&dir) }, look);
        }
        assert_eq!(changes.late, [(3, 9), (7, 20)]);
    }

    #[test]
    fn what_is_staged_and_who_may_read_it_count() {
        let dir = Temp::made("changes-git");
        write(&dir.join(".git/index"), "a");
        write(&dir.join("a"), "a");
        let since = later();
        let newer = |since| newer(&only(&dir), since);
        assert!(!newer(since));
        write(&dir.join(".git/index"), "b");
        assert!(newer(since), "as `git restore --staged` leaves it");
        #[cfg(unix)]
        {
            let since = later();
            assert!(!newer(since));
            std::fs::set_permissions(dir.join("a"), std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
            assert!(newer(since));
        }
    }

    /// Past its time, or where it can't look, there may be something.
    #[test]
    fn what_cant_be_looked_at_may_have_changed() {
        let dir = Temp::made("changes-shut");
        write(&dir.join("sub/a"), "a");
        let since = later();
        let soon = || Instant::now() + Duration::from_secs(60);
        assert!(!scan(&only(&dir), since, soon()));
        assert!(scan(&only(&dir), since, Instant::now()), "no time left");
        assert!(scan(&only(&dir.join("gone")), since, soon()));
        #[cfg(unix)]
        {
            let mode = |mode| std::fs::set_permissions(dir.join("sub"), std::os::unix::fs::PermissionsExt::from_mode(mode)).unwrap();
            mode(0o000);
            let since = later();
            // Root can read it all the same.
            let shut = std::fs::read_dir(dir.join("sub")).is_err();
            let found = scan(&only(&dir), since, soon());
            mode(0o755);
            assert_eq!(found, shut);
        }
    }

    #[test]
    fn a_command_that_reaches_further_may_have_changed_anything() {
        let dir = Temp::made("changes-plan");
        let plan = |net, desktop| Plan { points: [(dir.to_path_buf(), Point::Real { at: dir.to_path_buf(), write: true })].into(), net, desktop, ..Plan::default() };
        let of = |plan: &Plan, connected| Effect::held_to(Some(plan), connected, 7, &|_| false);
        let within = Effect::Within { from: 7, at: only(&dir) };
        assert_eq!(of(&plan(Net::Off, false), false), within);
        assert_eq!(of(&plan(Net::Door(1), false), false), within, "it could have asked, and didn't");
        assert_eq!(of(&plan(Net::Door(1), false), true), Effect::Changed);
        assert_eq!(of(&plan(Net::On, false), false), Effect::Changed);
        assert_eq!(of(&plan(Net::Off, true), false), Effect::Changed);
        assert_eq!(Effect::held_to(None, false, 7, &|_| false), Effect::Changed);
        assert_eq!(Effect::held_to(Some(&plan(Net::Off, false)), false, 7, &|_| true), Effect::Nothing, "only its own files");
    }

    #[test]
    fn effects_add_up_and_are_read_back() {
        let within = |from, at: &str| Effect::Within { from, at: only(Path::new(at)) };
        let mut all = within(5, "/a");
        all.add(within(3, "/b"));
        all.add(within(9, "/a"));
        all.add(Effect::Nothing);
        assert_eq!(all, Effect::Within { from: 3, at: ["/a".to_string(), "/b".to_string()].into() });
        let read = |json: serde_json::Value| Effect::read(json).unwrap();
        assert_eq!(read(serde_json::to_value(&all).unwrap()), all);
        assert_eq!(read(serde_json::json!({"Within": ["/a"]})), Effect::Changed, "as it was kept for a while");
        all.add(Effect::Changed);
        all.add(within(1, "/a"));
        assert_eq!(all, Effect::Changed);
    }

    #[test]
    fn what_a_rewind_takes_back() {
        let mut changes = Changes::default();
        assert!(!changes.waits_before(9) && !changes.moved_since(9));
        changes.waits_in(5);
        changes.waits_in(7);
        changes.moved_in(6);
        assert!(changes.waits_before(6) && !changes.waits_before(5), "the first says so");
        assert!(changes.moved_since(6) && !changes.moved_since(7));
        changes.rewound(5);
        assert!(!changes.waits_before(9), "nothing that is left says so");
        changes.moved_in(Changes::NEXT);
        changes.told_in(8);
        assert!(changes.moved_since(8) && !changes.moved_since(9));
    }
}
