//! Whether anything was changed since a look, for `Engine::rewind`: a
//! conversation that goes back over words alone needn't hear of it.
//!
//! An edit and an act on screen are known. The files of a shell command are
//! known on Linux only (`platform::files`); elsewhere its plan says where it
//! could write, and only a rewind looks there for what is newer.

use std::collections::BTreeSet;
use std::fs::Metadata;
use std::path::Path;
use std::time::{Duration, Instant};

use platform::files::Touched;
use platform::sandbox::{Plan, Point, Rest};
use serde::{Deserialize, Serialize};

use crate::files::{home, is_cache};

/// The longest a rewind looks for changes. Past it, there may be some.
const LOOK_FOR: Duration = Duration::from_secs(2);

/// What a call changed, or all that an agent did.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum Effect {
    #[default]
    Nothing,
    /// Cube can't tell. If it changed something, that is in here.
    Within(BTreeSet<String>),
    /// Something, or it could have been anywhere.
    Changed,
}

impl Effect {
    pub(crate) fn add(&mut self, other: Self) {
        match (&mut *self, other) {
            (Self::Changed, _) | (_, Self::Nothing) => {}
            (Self::Within(all), Self::Within(more)) => all.extend(more),
            (_, other) => *self = other,
        }
    }

    /// Of a command that touched these files. `temporary`: whether a path is
    /// the session's own. None: some weren't followed.
    pub(crate) fn of(t: &Touched, temporary: &dyn Fn(&Path) -> bool) -> Option<Self> {
        let home = home();
        let mut paths = t.changed.iter().map(|(p, _)| p).chain(&t.created).chain(&t.deleted);
        if paths.any(|p| !temporary(p) && counts(p, home.as_deref())) {
            return Some(Self::Changed);
        }
        (t.missed == 0).then_some(Self::Nothing)
    }

    /// Of a command held to `plan`, if nobody followed it.
    pub(crate) fn held_to(plan: Option<&Plan>, temporary: &dyn Fn(&Path) -> bool) -> Self {
        // An app can do for it what it can't do itself.
        let Some(plan) = plan.filter(|p| !p.desktop && p.rest != Rest::Write) else { return Self::Changed };
        let home = home();
        let mut within = BTreeSet::new();
        for point in plan.points.values() {
            let Point::Real { at, write: true } = point else { continue };
            if temporary(at) {
                continue;
            }
            match at.to_str() {
                Some(p) if !home.as_ref().is_some_and(|h| h.starts_with(at)) => within.insert(p.to_string()),
                // All of home takes too long.
                _ => return Self::Changed,
            };
        }
        if within.is_empty() { Self::Nothing } else { Self::Within(within) }
    }
}

/// What was changed in a conversation, by the look whose turn tells the model.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Changes {
    /// The last such look, by its id. 0: none.
    last: u64,
    /// The last whose turn has a command that Cube couldn't follow, and
    /// where all of those could write.
    unsure: u64,
    within: BTreeSet<String>,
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
            Effect::Within(more) => {
                self.unsure = self.unsure.max(look);
                self.within.extend(more);
            }
            Effect::Changed => self.last = self.last.max(look),
        }
    }

    /// The model reads this look.
    pub(crate) fn told_in(&mut self, look: u64) {
        for at in [&mut self.last, &mut self.unsure] {
            if *at == Self::NEXT {
                *at = look;
            }
        }
    }

    /// Whether something may have changed that the conversation before `look`
    /// doesn't tell.
    pub(crate) fn since(&self, look: u64) -> bool {
        self.last >= look || self.unsure >= look && newer(&self.within, look)
    }
}

/// Whether a change of this file matters: not to a cache, nor to git's index,
/// which `git status` writes too.
fn counts(path: &Path, home: Option<&Path>) -> bool {
    let index = path.parent().is_some_and(|p| p.ends_with(".git")) && path.file_name().is_some_and(|n| n == "index" || n == "index.lock");
    !index && !path.ends_with(".git") && !path.ends_with(".DS_Store") && !is_cache(path, home)
}

/// Whether anything in these folders changed since `since`, in ms since 1970.
/// Whoever did it: the model may count on how it was.
fn newer(within: &BTreeSet<String>, since: u64) -> bool {
    let (home, until) = (home(), Instant::now() + LOOK_FOR);
    let mut next = vec![];
    for root in within.iter().map(Path::new) {
        // The folder it was in is listed later, or was.
        if within.iter().any(|w| root != Path::new(w) && root.starts_with(w)) {
            continue;
        }
        match std::fs::symlink_metadata(root) {
            Ok(m) => next.push((root.to_path_buf(), m)),
            Err(_) => return true,
        }
    }
    while let Some((path, meta)) = next.pop() {
        if Instant::now() > until {
            return true;
        }
        if is_cache(&path, home.as_deref()) {
            continue;
        }
        // A folder's time tells what was deleted from it.
        if changed_at(&meta) >= since && counts(&path, home.as_deref()) {
            return true;
        }
        // What a build or a package manager can make again.
        if meta.is_dir() && !path.ends_with("node_modules") && !path.join("CACHEDIR.TAG").exists() {
            let inside = std::fs::read_dir(&path).into_iter().flatten().flatten();
            next.extend(inside.filter_map(|e| Some((e.path(), e.metadata().ok()?))));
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
