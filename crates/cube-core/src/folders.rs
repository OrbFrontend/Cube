//! Choosing the folder Cube works in: reading one as you type it, and finding
//! those you may mean, as few people know their paths by heart.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::files::shown;

/// Folders worked in before that are kept.
const RECENT: usize = 20;

/// Folders listed at most.
const LISTED: usize = 50;

/// How far a scan goes: this deep in the home folder, for this many folders
/// and this long. The nearest come first.
const DEEP: usize = 6;
const SCANNED: usize = 20_000;
const SCAN_FOR: Duration = Duration::from_secs(5);

/// A scan older than this is made again when the list opens.
const STALE: Duration = Duration::from_secs(30);

/// Full of folders no one means. On macOS, looking into the media folders
/// would also ask you for permission.
const SKIPPED: &[&str] = &["node_modules", "target", "__pycache__", "venv", "vendor", "snap"];
#[cfg(target_os = "macos")]
const SKIPPED_AT_HOME: &[&str] = &["Library", "Applications", "Movies", "Music", "Pictures"];
#[cfg(windows)]
const SKIPPED_AT_HOME: &[&str] = &["AppData"];
#[cfg(not(any(target_os = "macos", windows)))]
const SKIPPED_AT_HOME: &[&str] = &[];

/// Why a folder is listed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// It is what you typed.
    Typed,
    Recent,
    /// It holds a repository.
    Project,
    Other,
}

/// A folder to choose.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Folder {
    pub path: PathBuf,
    pub why: Why,
}

/// The folder `typed` names, from `base` and with `~` as home, as a shell in
/// it would say it.
pub fn resolve(typed: &str, base: &Path) -> Result<PathBuf, String> {
    let path = expand(typed, base);
    let real = path.canonicalize().map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => format!("There is no folder {}", shown(&path)),
        _ => format!("Can’t open {}: {e}", shown(&path)),
    })?;
    #[cfg(windows)]
    let real = platform::shell::plain_path(&real);
    if !real.is_dir() {
        return Err(format!("{} isn’t a folder", shown(&real)));
    }
    if !crate::tools::can_enter(&real) {
        return Err(format!("Can’t open {}: permission denied", shown(&real)));
    }
    Ok(real)
}

fn expand(typed: &str, base: &Path) -> PathBuf {
    match (Path::new(typed).strip_prefix("~"), std::env::home_dir()) {
        (Ok(rest), Some(home)) => home.join(rest),
        _ => base.join(typed),
    }
}

/// Whether `shown` gives a path that `resolve` reads back: the list hands you
/// the text.
fn typable(path: &Path) -> bool {
    path.to_str().is_some_and(|s| crate::tools::visible(s) == s && !s.contains(['\n', '\t']))
}

fn name(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

/// The folders in `dir`, by name. Links count unless `real`.
fn inside(dir: &Path, real: bool) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
    let is_dir = |e: &std::fs::DirEntry| e.file_type().is_ok_and(|t| t.is_dir() || !real && t.is_symlink() && e.path().is_dir());
    let mut all: Vec<PathBuf> = entries.filter(is_dir).map(|e| e.path()).filter(|p| typable(p)).collect();
    all.sort_by_cached_key(|p| name(p).to_lowercase());
    all
}

/// The folders under `home`, the nearest first. Not those in a repository:
/// it is the project.
fn scan(home: &Path) -> Vec<Folder> {
    let until = Instant::now() + SCAN_FOR;
    let mut found = vec![];
    let mut next = VecDeque::from([(home.to_path_buf(), 0)]);
    while let Some((dir, depth)) = next.pop_front() {
        for path in inside(&dir, true) {
            let n = name(&path);
            if n.starts_with('.') || SKIPPED.contains(&n.as_str()) || depth == 0 && SKIPPED_AT_HOME.contains(&n.as_str()) {
                continue;
            }
            if found.len() >= SCANNED || Instant::now() > until {
                return found;
            }
            let project = path.join(".git").exists();
            if !project && depth + 1 < DEEP {
                next.push_back((path.clone(), depth + 1));
            }
            found.push(Folder { path, why: if project { Why::Project } else { Why::Other } });
        }
    }
    found
}

#[derive(Default)]
struct Scan {
    found: Arc<Vec<Folder>>,
    /// When the last one started.
    at: Option<Instant>,
    running: bool,
    /// How many have ended.
    ended: u64,
}

/// Finds the folder you may mean. The default one knows only what is in the
/// folder Cube works in.
#[derive(Default)]
pub struct Finder {
    /// Where the recent folders are kept, a JSON list.
    kept: Option<PathBuf>,
    /// Where to look for others.
    home: Option<PathBuf>,
    recent: Vec<PathBuf>,
    scan: Arc<Mutex<Scan>>,
}

impl Finder {
    /// Looks in your home folder, and at the folders worked in before.
    pub fn new() -> Self {
        // Without a home of its own, an account's may be the whole disk.
        let home = std::env::home_dir().filter(|h| h.parent().is_some());
        Self::on(crate::config::dir().join("folders.json"), home)
    }

    fn on(kept: PathBuf, home: Option<PathBuf>) -> Self {
        Self { recent: read(&kept), kept: Some(kept), home, scan: Default::default() }
    }

    fn scan(&self) -> MutexGuard<'_, Scan> {
        self.scan.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Cube works in `folder` now: it comes first next time.
    pub fn remember(&mut self, folder: &Path) {
        let Some(kept) = &self.kept else { return };
        if !typable(folder) {
            return;
        }
        // Another Cube may have added some.
        self.recent = read(kept);
        self.recent.retain(|r| r != folder);
        self.recent.insert(0, folder.into());
        self.recent.truncate(RECENT);
        // Losing it costs a few keys.
        let _ = serde_json::to_vec(&self.recent).map(|b| crate::sessions::replace(kept, &b));
    }

    /// The list opens: look again if it's been a while. `done` runs once
    /// there is more to list.
    pub fn look(&self, done: impl FnOnce() + Send + 'static) {
        let Some(home) = self.home.clone() else { return };
        {
            let mut s = self.scan();
            if s.running || s.at.is_some_and(|at| at.elapsed() < STALE) {
                return;
            }
            (s.running, s.at) = (true, Some(Instant::now()));
        }
        let to = self.scan.clone();
        std::thread::spawn(move || {
            let found = Arc::new(scan(&home));
            {
                let mut s = to.lock().unwrap_or_else(|e| e.into_inner());
                (s.found, s.running) = (found, false);
                s.ended += 1;
            }
            done();
        });
    }

    /// Changes when `find` may have more to say.
    pub fn version(&self) -> u64 {
        self.scan().ended
    }

    /// The folders `typed` may mean, the likeliest first: what it names, from
    /// `base`; what is in there; then those worked in before and those under
    /// home that its words fit.
    pub fn find(&self, typed: &str, base: &Path) -> Vec<Folder> {
        let typed = typed.trim();
        let mut all: Vec<Folder> = vec![];
        let is_path = typed.starts_with('~') || typed.starts_with('.') || typed.contains(std::path::is_separator);
        if !typed.is_empty()
            && let Ok(path) = resolve(typed, base)
        {
            all.push(Folder { path, why: Why::Typed });
        }
        // `~` alone is as `~/`.
        let (dir, start) = match typed.rfind(std::path::is_separator) {
            Some(i) => (expand(&typed[..=i], base), &typed[i + 1..]),
            None if typed == "~" => (expand(typed, base), ""),
            None => (base.to_path_buf(), typed),
        };
        let start = start.to_lowercase();
        let children = || {
            // With `..` and links resolved, as the ones found elsewhere are.
            let dir = resolve(&dir.to_string_lossy(), base).unwrap_or_else(|_| dir.clone());
            let named = |p: &PathBuf| {
                let n = name(p).to_lowercase();
                n.starts_with(&start) && (start.starts_with('.') || !n.starts_with('.'))
            };
            inside(&dir, false).into_iter().filter(named).map(|path| Folder { path, why: Why::Other }).collect::<Vec<_>>()
        };
        if !typed.is_empty() {
            all.extend(children());
        }
        let recent = self.recent.iter().filter(|p| *p != base && p.is_dir()).map(|p| Folder { path: p.clone(), why: Why::Recent });
        let found = self.scan().found.clone();
        let others = recent.chain(found.iter().cloned());
        if typed.is_empty() {
            all.extend(others.filter(|f| f.why != Why::Other));
            // What is right here shows, however many projects there are.
            let here = children();
            all.truncate(LISTED.saturating_sub(here.len()).max(LISTED / 2));
            all.extend(here);
        } else {
            let typed = typed.to_lowercase();
            let words: Vec<&str> = typed.split_whitespace().collect();
            let mut ranked: Vec<(u8, Folder)> = others.filter_map(|f| Some((rank(&f, &words)?, f))).collect();
            // Stable: the nearest stay first.
            ranked.sort_by_key(|(r, _)| *r);
            all.extend(ranked.into_iter().map(|(_, f)| f));
        }
        let mut seen = std::collections::HashSet::new();
        // Going where Cube is already changes nothing, unless you ask for it.
        all.retain(|f| (f.path != base || is_path) && typable(&f.path) && seen.insert(f.path.clone()));
        all.truncate(LISTED);
        all
    }
}

/// How well a folder fits the words, 0 the best. All must be in its path, and
/// one in its name: else a folder brings along all that is in it.
fn rank(f: &Folder, words: &[&str]) -> Option<u8> {
    let path = shown(&f.path).to_lowercase();
    let name = name(&f.path).to_lowercase();
    // Of `work/cube`, the name is the last part.
    let named = words.iter().map(|w| w.rsplit(std::path::is_separator).next().unwrap_or(w)).filter(|w| !w.is_empty());
    let by_name = named.filter(|w| name.contains(w)).map(|w| if name == *w { 0 } else if name.starts_with(w) { 1 } else { 2 }).min()?;
    let by_why = match f.why { Why::Recent => 0, Why::Project => 1, _ => 2 };
    words.iter().all(|w| path.contains(w)).then_some(by_name * 3 + by_why)
}

fn read(kept: &Path) -> Vec<PathBuf> {
    std::fs::read(kept).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Home(PathBuf);

    impl Home {
        fn new(test: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("find-{test}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            for d in ["work/Cube/.git", "work/Cube/crates", "work/notes", "old/cubes", ".hidden/cube", "node_modules/cube", "My Papers"] {
                std::fs::create_dir_all(dir.join(d)).unwrap();
            }
            std::fs::write(dir.join("file"), "").unwrap();
            Self(resolve(".", &dir).unwrap())
        }

        fn finder(&self) -> Finder {
            let f = Finder::on(self.0.join("folders.json"), Some(self.0.clone()));
            let (tx, rx) = std::sync::mpsc::channel();
            f.look(move || tx.send(()).unwrap());
            rx.recv().unwrap();
            assert_eq!(f.version(), 1);
            f
        }

        /// What is found, from here, with `/` on every system.
        fn found(&self, f: &Finder, typed: &str, base: &str) -> Vec<String> {
            let base = if base.is_empty() { self.0.clone() } else { self.0.join(base) };
            let here = |f: Folder| f.path.strip_prefix(&self.0).map_or("outside".into(), |p| p.to_string_lossy().replace('\\', "/"));
            f.find(typed, &base).into_iter().map(here).collect()
        }
    }

    impl Drop for Home {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_folder_is_read_as_a_shell_would() {
        let h = Home::new("resolve");
        let work = h.0.join("work");
        for (typed, to) in [("..", h.0.clone()), ("Cube/crates/..", work.join("Cube")), ("../My Papers", h.0.join("My Papers")), (h.0.to_str().unwrap(), h.0.clone())] {
            assert_eq!(resolve(typed, &work), Ok(to), "{typed}");
        }
        assert!(resolve("gone", &work).unwrap_err().starts_with("There is no folder"));
        assert!(resolve("../file", &work).unwrap_err().contains("isn’t a folder"));
        if let Some(home) = std::env::home_dir().filter(|h| h.is_dir()) {
            assert_eq!(resolve("~", &work), resolve(home.to_str().unwrap(), &work));
        }
    }

    #[test]
    fn part_of_a_name_finds_it_anywhere() {
        let h = Home::new("find");
        let mut f = h.finder();
        assert_eq!(h.found(&f, "cube", "work/notes"), ["work/Cube", "old/cubes"]);
        assert_eq!(h.found(&f, "papers", ""), ["My Papers"]);
        assert_eq!(h.found(&f, "old cub", ""), ["old/cubes"], "every word counts");
        let sep = std::path::MAIN_SEPARATOR;
        assert_eq!(h.found(&f, &format!("k{sep}cub"), "old"), ["work/Cube"], "part of a path");
        assert!(h.found(&f, "crates", "").is_empty(), "it is part of a project");
        // What is in the folder comes before the rest.
        assert_eq!(h.found(&f, "c", "old")[0], "old/cubes");
        // With nothing typed: where you were, projects, and what is here.
        f.remember(&h.0.join("work/notes"));
        assert_eq!(h.found(&f, "", ""), ["work/notes", "work/Cube", "My Papers", "node_modules", "old", "work"]);
        // Where Cube is already isn't one to go to.
        assert_eq!(h.found(&f, "", "work/notes"), ["work/Cube"]);
    }

    #[test]
    fn a_path_is_completed() {
        let h = Home::new("path");
        let f = Finder::default();
        assert_eq!(h.found(&f, "work/", ""), ["work", "work/Cube", "work/notes"]);
        assert_eq!(h.found(&f, "work/c", ""), ["work/Cube"]);
        assert_eq!(h.found(&f, "../o", "work"), ["old"]);
        assert_eq!(h.found(&f, "..", "work")[0], "");
        assert_eq!(h.found(&f, ".h", ""), [".hidden"]);
        assert!(h.found(&f, "gone/x", "").is_empty());
    }

    #[test]
    fn recent_folders_are_kept_for_every_cube() {
        let h = Home::new("recent");
        let kept = h.0.join("folders.json");
        let (mut a, mut b) = (Finder::on(kept.clone(), None), Finder::on(kept.clone(), None));
        a.remember(&h.0.join("work"));
        b.remember(&h.0.join("old"));
        a.remember(&h.0.join("work"));
        assert_eq!(read(&kept), [h.0.join("work"), h.0.join("old")]);
        std::fs::remove_dir_all(h.0.join("old")).unwrap();
        assert_eq!(h.found(&a, "", "work/notes"), ["work"], "one that is gone isn't listed");
        Finder::default().remember(&h.0);
    }
}
