//! Choosing the folder Cube works in: reading one as you type it, and finding
//! those you may mean, as few people know their paths by heart.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::files::shown;

/// Folders worked in before that are listed. One more is kept: the folder
/// Cube works in is among them, and isn't listed.
const RECENT: usize = 5;

/// Folders listed at most.
const LISTED: usize = 50;

/// How far a scan goes: this deep, for this many folders and this long. The
/// nearest come first.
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
        _ => format!("Couldn’t open {}: {e}", shown(&path)),
    })?;
    #[cfg(windows)]
    let real = platform::shell::plain_path(&real);
    if !real.is_dir() {
        return Err(format!("{} isn’t a folder", shown(&real)));
    }
    if !crate::tools::can_enter(&real) {
        return Err(format!("Couldn’t open {}: permission denied", shown(&real)));
    }
    Ok(real)
}

/// The path `typed` stands for, whether it is there or not.
pub(crate) fn expand(typed: &str, base: &Path) -> PathBuf {
    match (Path::new(typed).strip_prefix("~"), std::env::home_dir()) {
        (Ok(rest), Some(home)) => home.join(rest),
        _ => base.join(typed),
    }
}

/// Whether `shown` gives a path that `resolve` reads back: the list hands you
/// the text.
fn typable(path: &Path) -> bool {
    path.to_str().is_some_and(plain)
}

/// Whether `s` shows as it is on one line.
pub(crate) fn plain(s: &str) -> bool {
    crate::tools::visible(s) == s && !s.contains(['\n', '\t'])
}

/// Whether a folder of this name is passed over; `at_home`: it is directly in home.
pub(crate) fn skipped(name: &str, at_home: bool) -> bool {
    SKIPPED.contains(&name) || at_home && SKIPPED_AT_HOME.contains(&name)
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

fn why(path: &Path) -> Why {
    if path.join(".git").exists() { Why::Project } else { Why::Other }
}

/// The folders under `root`, the nearest first. Not those in a repository
/// found there: it is the project.
fn scan(root: &Path) -> Vec<Folder> {
    let at_home = std::env::home_dir().is_some_and(|h| h == root);
    let until = Instant::now() + SCAN_FOR;
    let mut found = vec![];
    let mut next = VecDeque::from([(root.to_path_buf(), 0)]);
    while let Some((dir, depth)) = next.pop_front() {
        for path in inside(&dir, true) {
            let n = name(&path);
            if n.starts_with('.') || skipped(&n, at_home && depth == 0) {
                continue;
            }
            if found.len() >= SCANNED || Instant::now() > until {
                return found;
            }
            let why = why(&path);
            if why != Why::Project && depth + 1 < DEEP {
                next.push_back((path.clone(), depth + 1));
            }
            found.push(Folder { path, why });
        }
    }
    found
}

#[derive(Default)]
struct Scan {
    /// The folder Cube worked in then, and those under it.
    base: PathBuf,
    here: Arc<Vec<Folder>>,
    /// Those under home.
    found: Arc<Vec<Folder>>,
    /// When the last one started.
    at: Option<Instant>,
    running: bool,
    /// How many times there was more to list.
    news: u64,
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
    /// Looks in the folder Cube works in, then in your home folder and at the
    /// folders worked in before.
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
        self.recent.truncate(RECENT + 1);
        // Losing it costs a few keys.
        let _ = serde_json::to_vec(&self.recent).map(|b| crate::sessions::replace(kept, &b));
    }

    /// The list opens: look again if it's been a while, or Cube works in
    /// another folder (`base`) now. `more` runs each time there is more to list.
    pub fn look(&self, base: &Path, more: impl Fn() + Send + 'static) {
        let Some(home) = self.home.clone() else { return };
        {
            let mut s = self.scan();
            if s.running || s.base == base && s.at.is_some_and(|at| at.elapsed() < STALE) {
                return;
            }
            if s.base != base {
                (s.base, s.here) = (base.into(), Default::default());
            }
            (s.running, s.at) = (true, Some(Instant::now()));
        }
        // Home, or above it: the scan of home does, not one of the whole disk.
        let here = (base.parent().is_some() && !home.starts_with(base)).then(|| base.to_path_buf());
        let to = self.scan.clone();
        std::thread::spawn(move || {
            let add = |change: &dyn Fn(&mut Scan)| {
                {
                    let mut s = to.lock().unwrap_or_else(|e| e.into_inner());
                    change(&mut s);
                    s.news += 1;
                }
                more();
            };
            if let Some(base) = here {
                let here = Arc::new(scan(&base));
                add(&|s| s.here = here.clone());
            }
            let found = Arc::new(scan(&home));
            add(&|s| (s.found, s.running) = (found.clone(), false));
        });
    }

    /// Changes when `find` may have more to say.
    pub fn version(&self) -> u64 {
        self.scan().news
    }

    /// The folders `typed` may mean: what it names, from `base`; those worked in
    /// before; what is in the folder it names; then others under `base`, and
    /// those under home, by how well its words fit.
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
            inside(&dir, false).into_iter().filter(named).map(|path| Folder { why: why(&path), path }).collect::<Vec<_>>()
        };
        let typed = typed.to_lowercase();
        let words: Vec<&str> = typed.split_whitespace().collect();
        let recent = self.recent.iter().filter(|p| *p != base && p.is_dir()).take(RECENT).map(|p| Folder { path: p.clone(), why: Why::Recent });
        if words.is_empty() { all.extend(recent) } else { all.extend(fitting(recent, &words)) }
        all.extend(children());
        let (here, found) = {
            let s = self.scan();
            (if s.base == base { s.here.clone() } else { Default::default() }, s.found.clone())
        };
        let others: Vec<Folder> = if words.is_empty() {
            found.iter().filter(|f| f.why == Why::Project).cloned().collect()
        } else {
            all.extend(fitting(here.iter().cloned(), &words));
            fitting(found.iter().cloned(), &words)
        };
        // However much there is here, some of the others show.
        all.truncate(LISTED.saturating_sub(others.len()).max(LISTED / 2));
        all.extend(others);
        let mut seen = std::collections::HashSet::new();
        // Going where Cube is already changes nothing, unless you ask for it.
        all.retain(|f| (f.path != base || is_path) && typable(&f.path) && seen.insert(f.path.clone()));
        all.truncate(LISTED);
        all
    }
}

/// Those the words fit, the best first.
fn fitting(folders: impl Iterator<Item = Folder>, words: &[&str]) -> Vec<Folder> {
    let mut ranked: Vec<(u8, Folder)> = folders.filter_map(|f| Some((rank(&f, words)?, f))).collect();
    // Stable: the nearest stay first.
    ranked.sort_by_key(|(r, _)| *r);
    ranked.into_iter().map(|(_, f)| f).collect()
}

/// How well a folder fits the words, 0 the best. All must be in its path, and
/// one in its name: else a folder brings along all that is in it.
fn rank(f: &Folder, words: &[&str]) -> Option<u8> {
    let path = shown(&f.path).to_lowercase();
    let name = name(&f.path).to_lowercase();
    // Of `work/cube`, the name is the last part.
    let named = words.iter().map(|w| w.rsplit(std::path::is_separator).next().unwrap_or(w)).filter(|w| !w.is_empty());
    let by_name = named.filter(|w| name.contains(w)).map(|w| if name == *w { 0 } else if name.starts_with(w) { 1 } else { 2 }).min()?;
    let by_why = if f.why == Why::Project { 0 } else { 1 };
    words.iter().all(|w| path.contains(w)).then_some(by_name * 2 + by_why)
}

fn read(kept: &Path) -> Vec<PathBuf> {
    std::fs::read(kept).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Temp;

    /// The folder, and what removes it.
    struct Home(PathBuf, #[allow(dead_code)] Temp);

    impl Home {
        fn new(test: &str) -> Self {
            let dir = Temp::new(&format!("find-{test}"));
            // No word of these is in the path of a temporary folder: a Mac's are
            // in /var/folders, which has "old" in it.
            for d in ["work/Cube/.git", "work/Cube/crates", "work/notes", "past/cubes", ".hidden/cube", "node_modules/cube", "My Papers"] {
                std::fs::create_dir_all(dir.join(d)).unwrap();
            }
            std::fs::write(dir.join("file"), "").unwrap();
            Self(resolve(".", &dir).unwrap(), dir)
        }

        /// After its scans, for a Cube that works in `base`.
        fn finder(&self, base: &str) -> Finder {
            let f = Finder::on(self.0.join("folders.json"), Some(self.0.clone()));
            let (tx, rx) = std::sync::mpsc::channel();
            let base = if base.is_empty() { self.0.clone() } else { self.0.join(base) };
            f.look(&base, move || tx.send(()).unwrap());
            // The scan drops `tx` when it ends.
            assert_eq!(rx.iter().count() as u64, f.version());
            f
        }

        /// What is found, from here, with `/` on every system.
        fn found(&self, f: &Finder, typed: &str, base: &str) -> Vec<String> {
            let base = if base.is_empty() { self.0.clone() } else { self.0.join(base) };
            let here = |f: Folder| f.path.strip_prefix(&self.0).map_or("outside".into(), |p| p.to_string_lossy().replace('\\', "/"));
            f.find(typed, &base).into_iter().map(here).collect()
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
        let mut f = h.finder("");
        assert_eq!(h.found(&f, "cube", "work/notes"), ["work/Cube", "past/cubes"]);
        assert_eq!(h.found(&f, "papers", ""), ["My Papers"]);
        assert_eq!(h.found(&f, "past cub", ""), ["past/cubes"], "every word counts");
        let sep = std::path::MAIN_SEPARATOR;
        assert_eq!(h.found(&f, &format!("k{sep}cub"), "past"), ["work/Cube"], "part of a path");
        assert!(h.found(&f, "crates", "").is_empty(), "it is part of a project");
        // What is in the folder comes before the rest.
        assert_eq!(h.found(&f, "c", "past")[0], "past/cubes");
        // With nothing typed: where you were, what is here, then projects.
        f.remember(&h.0.join("work/notes"));
        assert_eq!(h.found(&f, "", ""), ["work/notes", "My Papers", "node_modules", "past", "work", "work/Cube"]);
        // Where Cube is already isn't one to go to.
        assert_eq!(h.found(&f, "", "work/notes"), ["work/Cube"]);
    }

    #[test]
    fn recent_folders_come_first_then_what_is_here() {
        let h = Home::new("here");
        std::fs::create_dir_all(h.0.join("work/notes/2026/more papers")).unwrap();
        let mut f = h.finder("work");
        assert_eq!(f.version(), 2);
        assert_eq!(h.found(&f, "papers", "work"), ["work/notes/2026/more papers", "My Papers"], "also further down");
        f.remember(&h.0.join("past/cubes"));
        assert_eq!(h.found(&f, "", "work"), ["past/cubes", "work/Cube", "work/notes"]);
        assert_eq!(h.found(&f, "cub", "work"), ["past/cubes", "work/Cube"], "also by name");
        assert_eq!(h.found(&f, "Cube", "work")[0], "work/Cube", "it is what you typed");
        assert_eq!(h.found(&f, "papers", "past")[0], "My Papers", "what was found is for that folder");
        // Many here leave room for the others.
        for n in 0..LISTED {
            std::fs::create_dir_all(h.0.join(format!("work/papers{n}"))).unwrap();
        }
        let found = h.found(&f, "papers", "work");
        assert!(found.len() <= LISTED && found.contains(&"My Papers".to_string()), "{found:?}");
    }

    #[test]
    fn a_path_is_completed() {
        let h = Home::new("path");
        let f = Finder::default();
        assert_eq!(h.found(&f, "work/", ""), ["work", "work/Cube", "work/notes"]);
        assert_eq!(h.found(&f, "work/c", ""), ["work/Cube"]);
        assert_eq!(h.found(&f, "../pa", "work"), ["past"]);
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
        b.remember(&h.0.join("past"));
        a.remember(&h.0.join("work"));
        assert_eq!(read(&kept), [h.0.join("work"), h.0.join("past")]);
        std::fs::remove_dir_all(h.0.join("past")).unwrap();
        assert_eq!(h.found(&a, "", "work/notes"), ["work"], "one that is gone isn't listed");
        // The last five, besides the one Cube works in.
        for n in 0..8 {
            let dir = h.0.join(format!("work/notes/{n}"));
            std::fs::create_dir_all(&dir).unwrap();
            a.remember(&dir);
        }
        assert_eq!(h.found(&a, "", "work/notes/7"), [6, 5, 4, 3, 2].map(|n| format!("work/notes/{n}")));
        assert_eq!(h.found(&a, "", "past").len(), RECENT);
        Finder::default().remember(&h.0);
    }
}
