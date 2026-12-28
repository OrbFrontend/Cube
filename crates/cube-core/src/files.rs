//! What you are shown of the files a shell command read and changed: a line
//! for the edits in the project it worked in, one for all else (temporary
//! files, build output, reads), and the paths in the audit log. A build
//! touches hundreds, so a few are named and the rest counted by folder; a
//! line opens to the list. A file that was only read is left out of the line
//! when the command names it: you have just read that.
//!
//! The edits come with what changed in each (`diff`); all else is paths only.
//! Without a repository nothing says what is a build's or a package manager's,
//! so there, more than a few files are only counted.

use std::collections::{BTreeMap, HashSet};
use std::ffi::OsStr;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use platform::files::Touched;
use platform::sandbox::Plan;
use serde_json::{Value, json};

use crate::diff::{self, Edits, FileDiff, Room, State, What};
use crate::tools::visible;

/// Names or folders in a row, for each thing done.
const SHOWN: usize = 3;
/// Paths in the opened entry, for each thing done.
const LISTED: usize = 200;
/// Paths in the audit log, for each thing done: it holds 1 MB.
const LOGGED: usize = 50;
/// Files that are compared where no repository says which are the project's.
const FEW: usize = 5;
/// Bytes of files read and compared after one command.
const COMPARED: usize = 16 << 20;

#[derive(Debug)]
pub struct Files {
    /// What it changed in the project. None when that is nothing.
    pub edits: Option<Shown>,
    /// The same, line by line. None when nothing is to be said of it.
    pub diff: Option<Edits>,
    /// All else it touched.
    pub rest: Option<Shown>,
    /// For the audit log.
    pub log: Value,
}

#[derive(Debug)]
pub struct Shown {
    pub line: String,
    /// Every file, a line each, when `line` leaves some out.
    pub list: Option<String>,
}

/// What a `Shown` is made from.
#[derive(Default)]
struct Draft {
    parts: Vec<String>,
    list: Vec<String>,
    left_out: bool,
}

impl Draft {
    /// `what` was done to `items`; `cmd` is given when they were only read.
    fn add(&mut self, what: &str, items: Vec<Item>, cmd: Option<&str>, short: &dyn Fn(&Path) -> String) {
        self.list.extend(items.iter().take(LISTED).map(|i| format!("{what} {}{}", short(&i.0), lines(&[i]))));
        if items.len() > LISTED {
            self.list.push(format!("{what} {} more", items.len() - LISTED));
        }
        let all = items.len();
        let items: Vec<Item> = items.into_iter().filter(|(p, _)| !cmd.is_some_and(|c| names(c, p))).collect();
        self.left_out |= items.len() < all || items.len() > SHOWN;
        if !items.is_empty() {
            self.parts.push(format!("{what} {}", places(&items, short)));
        }
    }

    fn shown(self) -> Option<Shown> {
        let line = Some(self.parts.join(" · ")).filter(|l| !l.is_empty())?;
        Some(Shown { line, list: self.left_out.then(|| self.list.join("\n")) })
    }
}

/// A file, and the lines added and removed if they were counted.
type Item = (PathBuf, Option<(usize, usize)>);

impl Files {
    /// `touched` by `cmd`, with paths as seen from `folder`, where it worked.
    /// `held`: the work folder of a command that was held to a plan, and the
    /// plan of one without needs. That folder is then the only repository to
    /// ask git about, and git is held to the plan. None: git is asked about the
    /// repository around `folder`. `temporary`: whether a path is the session's
    /// own, for temporary files: those aren't compared.
    pub fn new(touched: Result<Touched, String>, cmd: &str, folder: &Path, held: Option<(&Path, &Plan)>, temporary: &dyn Fn(&Path) -> bool) -> Self {
        Self::of(touched, cmd, folder, home().as_deref(), held, temporary)
    }

    /// The same for one file that Cube changed itself for the model (`edit`):
    /// always an edit, wherever it is.
    pub(crate) fn edited(path: &Path, old: Option<&[u8]>, new: &[u8], folder: &Path) -> Self {
        let before = old.map_or(State::Absent, State::Bytes);
        let what = if old.is_some() { What::Changed } else { What::Created };
        let d = FileDiff::new(path, what, &before, &State::Bytes(new), None, true, &mut Room::new());
        let mut edits = Draft::default();
        edits.add(what.label(), vec![(path.into(), d.lines)], None, &|p| short(p, folder, home().as_deref()));
        if old.is_none() && path.file_name().is_some_and(|n| n == "AGENTS.md") {
            edits.parts.push(FOLLOWED.into());
        }
        let log = json!({what.label(): [path.display().to_string()]});
        Self { edits: edits.shown(), diff: Some(Edits { files: vec![d], more: 0 }), rest: None, log }
    }

    fn of(mut touched: Result<Touched, String>, cmd: &str, folder: &Path, home: Option<&Path>, held: Option<(&Path, &Plan)>, temporary: &dyn Fn(&Path) -> bool) -> Self {
        let texts = touched.as_mut().map(|t| std::mem::take(&mut t.texts)).unwrap_or_default();
        let t = match touched {
            Ok(t) => t,
            Err(why) => {
                let rest = Some(Shown { line: format!("files not recorded: {why}"), list: None });
                return Self { edits: None, diff: None, rest, log: json!({"not_recorded": why}) };
            }
        };
        let changes = t.changed.iter().map(|(p, _)| p).chain(&t.created).chain(&t.deleted);
        let project = Project::of(folder, &changes.filter(|p| !is_quiet(p, home)).collect::<Vec<_>>(), held);
        let instructions = t.created.iter().any(|p| p.file_name().is_some_and(|n| n == "AGENTS.md") && project.has(p));
        let short = |p: &Path| short(p, folder, home);
        let bare = |paths: Vec<PathBuf>| paths.into_iter().map(|p| (p, None)).collect::<Vec<Item>>();
        let (mut edits, mut rest, mut log) = (Draft::default(), Draft::default(), serde_json::Map::new());
        let (mut quiet_changes, mut unlisted) = (0, t.missed);
        let ours = |p: &PathBuf| !is_quiet(p, home) && project.has(p) && !is_folder(p);
        let edited = t.changed.iter().map(|(p, _)| p).chain(&t.created).chain(&t.deleted).filter(|p| ours(p)).count();
        let mut compared = Compared { texts, few: project.repository || edited <= FEW, left: COMPARED, room: Room::new(), out: Edits::default() };
        for (what, items) in [("changed", t.changed), ("created", bare(t.created)), ("deleted", bare(t.deleted)), ("read", bare(t.read))] {
            let read = what == "read";
            let (quiet, items): (Vec<Item>, Vec<Item>) = items.into_iter().partition(|(p, _)| is_quiet(p, home) || read && is_git_config(p, home));
            if !read {
                quiet_changes += quiet.len();
            }
            unlisted += quiet.len() + items.len().saturating_sub(LOGGED);
            if items.is_empty() {
                continue;
            }
            let (ours, others): (Vec<Item>, Vec<Item>) = items.into_iter().partition(|(p, _)| !read && project.has(p));
            // Edits first: the audit log takes only so many.
            let paths: Vec<String> = ours.iter().chain(&others).take(LOGGED).map(|(p, _)| p.display().to_string()).collect();
            log.insert(what.into(), json!(paths));
            let ours = match what {
                "changed" => compared.all(What::Changed, ours, temporary),
                "created" => compared.all(What::Created, ours, temporary),
                "deleted" => compared.all(What::Deleted, ours, temporary),
                _ => ours,
            };
            edits.add(what, ours, None, &short);
            rest.add(what, others, read.then_some(cmd), &short);
        }
        if instructions {
            edits.parts.push(FOLLOWED.into());
        }
        if quiet_changes > 0 {
            rest.parts.push(format!("{quiet_changes} changed in .git and caches"));
        }
        if t.missed > 0 {
            rest.parts.push(format!("{} more not followed", t.missed));
        }
        if unlisted > 0 {
            log.insert("unlisted".into(), json!(unlisted));
        }
        let diff = Some(compared.out).filter(|e| !e.files.is_empty());
        Self { edits: edits.shown(), diff, rest: rest.shown(), log: Value::Object(log) }
    }
}

const FOLLOWED: &str = "a new AGENTS.md is followed in later sessions";

fn home() -> Option<PathBuf> {
    std::env::home_dir().filter(|h| h.parent().is_some())
}

/// Whether `Touched` has it as a folder.
fn is_folder(p: &Path) -> bool {
    p.as_os_str().as_encoded_bytes().ends_with(b"/")
}

/// The edits, compared one after the other for as long as there is room.
struct Compared {
    texts: BTreeMap<PathBuf, (Vec<u8>, Vec<u8>)>,
    /// They are few enough, or a repository says that they are the project's.
    few: bool,
    /// Of `COMPARED`.
    left: usize,
    room: Room,
    out: Edits,
}

impl Compared {
    /// Compare `items`, and count their lines where that wasn't done.
    fn all(&mut self, what: What, items: Vec<Item>, temporary: &dyn Fn(&Path) -> bool) -> Vec<Item> {
        items.into_iter().map(|(path, counted)| {
            if is_folder(&path) || temporary(&path) {
                return (path, counted);
            }
            if self.out.files.len() >= LISTED {
                self.out.more += 1;
                return (path, counted);
            }
            let d = self.one(&path, what, counted);
            let lines = d.lines.or(counted);
            self.out.files.push(d);
            (path, lines)
        }).collect()
    }

    fn one(&mut self, path: &Path, what: What, counted: Option<(usize, usize)>) -> FileDiff {
        const MANY: &str = "not shown, as many files changed";
        if !self.few {
            return FileDiff::named(path, what, counted, MANY);
        }
        let texts = match what {
            What::Created => match created(path) {
                Some(text) => Some((vec![], text)),
                None => return FileDiff::named(path, what, counted, "not a file that can be shown"),
            },
            _ => self.texts.remove(path),
        };
        let size = texts.as_ref().map_or(0, |(old, new)| old.len() + new.len());
        if size > self.left {
            return FileDiff::named(path, what, counted, MANY);
        }
        self.left -= size;
        let (before, after) = match (&texts, what) {
            (Some((_, new)), What::Created) => (State::Absent, State::Bytes(new)),
            (Some((old, _)), What::Deleted) => (State::Bytes(old), State::Absent),
            (Some((old, new)), What::Changed) => (State::Bytes(old), State::Bytes(new)),
            (None, What::Deleted) => (State::Unknown, State::Absent),
            (None, _) => (State::Unknown, State::Unknown),
        };
        FileDiff::new(path, what, &before, &after, counted, false, &mut self.room)
    }
}

/// What is in a file that a command made, up to a byte more than is compared.
/// None: it isn't a regular file any more, or closed to you.
fn created(path: &Path) -> Option<Vec<u8>> {
    let mut text = vec![];
    crate::access::open_there(path).ok()?.take(diff::TEXT as u64 + 1).read_to_end(&mut text).ok()?;
    Some(text)
}

/// Where a change is an edit you'd want to see: the repository the command
/// worked in, but for what git ignores there (build output, mostly). Without
/// a repository, or in a folder that is ignored itself, just that folder.
struct Project<'a> {
    root: &'a Path,
    /// It is a repository, and git said what it ignores.
    repository: bool,
    ignored: HashSet<Vec<u8>>,
}

impl<'a> Project<'a> {
    /// The one `folder` is in, of which `changes` may be a part.
    fn of(folder: &'a Path, changes: &[&PathBuf], held: Option<(&Path, &Plan)>) -> Self {
        let alone = Self { root: folder, repository: false, ignored: HashSet::new() };
        let known = |d: &&Path| held.map_or_else(|| d.join(".git").exists(), |(w, _)| *d == w && d.join(".git").exists());
        let Some(root) = folder.ancestors().find(known) else { return alone };
        let inside: Vec<&Path> = changes.iter().map(|p| p.as_path()).filter(|p| p.starts_with(root)).collect();
        if inside.is_empty() {
            return alone;
        }
        let ignored = ignored(root, &[&[folder], &inside[..]].concat(), held.map(|h| h.1));
        let (repository, ignored) = (ignored.is_some(), ignored.unwrap_or_default());
        if ignored.contains(folder.as_os_str().as_encoded_bytes()) { alone } else { Self { root, repository, ignored } }
    }

    fn has(&self, path: &Path) -> bool {
        path.starts_with(self.root) && !self.ignored.contains(path.as_os_str().as_encoded_bytes())
    }
}

/// How long git may take to say what it ignores.
const GIT: Duration = Duration::from_secs(1);

/// Those of `paths` that the repository at `root` tells git to ignore. None
/// where git isn't installed, or doesn't answer: what it reads there, its
/// settings too, may be a command's, and a pipe named `.gitignore` never ends.
fn ignored(root: &Path, paths: &[&Path], plan: Option<&Plan>) -> Option<HashSet<Vec<u8>>> {
    let asked = paths.iter().flat_map(|p| [p.as_os_str().as_encoded_bytes(), b"\0"]).collect::<Vec<_>>().concat();
    let most = 2 * asked.len() as u64;
    let out = git_says(git(root, plan)?, asked, most, GIT)?;
    Some(out.split(|b| *b == 0).filter(|p| !p.is_empty()).map(<[u8]>::to_vec).collect())
}

/// The files git knows in `folder` and those it doesn't ignore, from there.
/// None where it knows of none: no repository, or one that ignores `folder`.
pub(crate) fn in_repository(folder: &Path, within: Duration) -> Option<Vec<String>> {
    /// Bytes of names, far more than anyone chooses from.
    const MOST: u64 = 32 << 20;
    let mut git = Command::new("git");
    git.args(["-c", "core.fsmonitor=false", "ls-files", "-z", "--cached", "--others", "--exclude-standard"]).current_dir(folder);
    let out = git_says(git, vec![], MOST, within)?;
    let all: Vec<String> = out.split(|b| *b == 0).filter(|p| !p.is_empty()).filter_map(|p| String::from_utf8(p.to_vec()).ok()).collect();
    (!all.is_empty()).then_some(all)
}

/// What `git` prints when it is given `asked`: `most` bytes of it at most. None
/// if it isn't done `within` that time.
fn git_says(mut git: Command, asked: Vec<u8>, most: u64, within: Duration) -> Option<Vec<u8>> {
    git.env("GIT_NO_LAZY_FETCH", "1").env("GIT_OPTIONAL_LOCKS", "0").env("GIT_TERMINAL_PROMPT", "0");
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut git, 0);
    let mut child = git.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    let (mut to, from) = (child.stdin.take()?, child.stdout.take()?);
    // At once: it answers while it reads, and either pipe can fill up. On
    // threads of their own, as a program that git left behind can hold them.
    std::thread::spawn(move || to.write_all(&asked));
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut out = vec![];
        let read = from.take(most).read_to_end(&mut out);
        let _ = tx.send(read.map(|_| out));
    });
    let out = rx.recv_timeout(within);
    #[cfg(target_os = "linux")]
    crate::tools::stop_namespace(child.id() as i32);
    // SAFETY: a plain call. The group is the child's own, which wasn't waited for.
    #[cfg(unix)]
    unsafe {
        libc::kill(-(child.id() as i32), libc::SIGKILL);
    }
    let _ = child.kill();
    let _ = child.wait();
    out.ok()?.ok()
}

/// `git check-ignore`, held to `plan` where there is one.
fn git(root: &Path, plan: Option<&Plan>) -> Option<Command> {
    const ASK: [&str; 7] = ["git", "-c", "core.fsmonitor=false", "check-ignore", "--no-index", "--stdin", "-z"];
    #[cfg(target_os = "linux")]
    if let Some(plan) = plan {
        let plan = crate::access::for_git(plan, root);
        return platform::sandbox::command(Some(&plan), &ASK.map(Into::into), root).ok().map(|b| b.command);
    }
    let _ = plan;
    let mut git = Command::new(ASK[0]);
    git.args(&ASK[1..]).current_dir(root);
    Some(git)
}

/// Whether `cmd` has the file's name in it, as a word of its own.
fn names(cmd: &str, path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(OsStr::to_str) else { return false };
    let part = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-' | '.');
    cmd.match_indices(name).any(|(i, _)| !cmd[..i].ends_with(part) && !cmd[i + name.len()..].starts_with(part))
}

/// Read by every git command: its settings and what it ignores, the
/// repository's hooks and config included.
fn is_git_config(path: &Path, home: Option<&Path>) -> bool {
    path.iter().any(|c| c == ".git")
        || path.file_name().is_some_and(|n| [".gitconfig", ".gitignore", ".gitattributes"].iter().any(|c| n == *c))
        || home.and_then(|h| path.strip_prefix(h).ok()).is_some_and(|p| p.starts_with(".config/git"))
}

/// What git and package managers keep for themselves. Not git's hooks and
/// config: those decide what runs.
fn is_quiet(path: &Path, home: Option<&Path>) -> bool {
    let mut parts = path.iter().skip_while(|c| *c != ".git");
    if parts.next().is_some() {
        return !parts.next().is_some_and(|c| c == "hooks" || c == "config");
    }
    path.iter().any(|c| c == "__pycache__")
        || home.and_then(|h| path.strip_prefix(h).ok()).is_some_and(|p| [".cache", ".cargo", ".rustup", ".npm", ".nvm", "go/pkg"].iter().any(|d| p.starts_with(d)))
}

/// `path` from `folder`, or from home. A folder keeps its slash.
fn short(path: &Path, folder: &Path, home: Option<&Path>) -> String {
    let mut s = match (path.strip_prefix(folder), home.map(|h| path.strip_prefix(h))) {
        (Ok(p), _) => Path::new(if p.iter().next().is_none() { "." } else { "" }).join(p).display().to_string(),
        (_, Some(Ok(p))) => Path::new("~").join(p).display().to_string(),
        _ => path.display().to_string(),
    };
    if path.as_os_str().as_encoded_bytes().ends_with(b"/") && !s.ends_with('/') {
        s.push('/');
    }
    visible(&s).replace('\n', "\\n").replace('\t', "\\t")
}

/// A folder on one line, from home when it's in there.
pub fn shown(folder: &Path) -> String {
    folder_from(folder, home().as_deref())
}

/// A file of a `FileDiff` from the folder Cube works in, or from home.
pub fn from_here(path: &str) -> String {
    short(Path::new(path), &crate::tools::launched().unwrap_or_default(), home().as_deref())
}

fn folder_from(folder: &Path, home: Option<&Path>) -> String {
    let s = match home.and_then(|h| folder.strip_prefix(h).ok()) {
        Some(p) if p.as_os_str().is_empty() => "~".into(),
        Some(p) => Path::new("~").join(p).display().to_string(),
        None => folder.display().to_string(),
    };
    visible(&s).replace('\n', "\\n").replace('\t', "\\t")
}

/// The lines added to and removed from all of them, if they were counted.
fn lines(of: &[&Item]) -> String {
    let sum = of.iter().try_fold((0, 0), |sum, (_, n)| n.map(|n| (sum.0 + n.0, sum.1 + n.1)));
    sum.map(diff::counts).filter(|s| !s.is_empty()).map_or(String::new(), |s| format!(" {s}"))
}

/// The deepest folder that holds all of them.
fn holds(items: &[&Item]) -> PathBuf {
    let mut dir = items.first().and_then(|i| i.0.parent()).unwrap_or(Path::new("")).to_path_buf();
    for (p, _) in items {
        while !p.starts_with(&dir) && dir.pop() {}
    }
    dir
}

/// A few by name. More: by the folders just under the one they share (each
/// told by the deepest folder that holds its files), or if those are many
/// too, by that one.
fn places(items: &[Item], short: &dyn Fn(&Path) -> String) -> String {
    let one = |i: &Item| format!("{}{}", short(&i.0), lines(&[i]));
    if items.len() <= SHOWN {
        return items.iter().map(one).collect::<Vec<_>>().join(", ");
    }
    let all: Vec<&Item> = items.iter().collect();
    let shared = holds(&all);
    let mut under: BTreeMap<Option<&OsStr>, Vec<&Item>> = BTreeMap::new();
    for i in items {
        under.entry(i.0.strip_prefix(&shared).ok().and_then(|p| p.iter().next())).or_default().push(i);
    }
    let many = |of: &[&Item]| format!("{} in {}{}", of.len(), short(&holds(of).join("")), lines(of));
    if under.len() > SHOWN {
        return many(&all);
    }
    under.values().map(|of| if let [i] = of[..] { one(i) } else { many(of) }).collect::<Vec<_>>().join(", ")
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn paths(p: &[&str]) -> Vec<PathBuf> {
        p.iter().map(PathBuf::from).collect()
    }

    fn files(t: Touched) -> Files {
        Files::of(Ok(t), "cd ~/work; cat a.rs $(ls x*)", Path::new("/h/me/work"), Some(Path::new("/h/me")), None, &|_| false)
    }

    fn line(s: &Option<Shown>) -> &str {
        s.as_ref().map_or("", |s| &s.line)
    }

    #[test]
    fn a_few_files_are_named_from_the_nearest_place() {
        let f = files(Touched {
            changed: vec![("/h/me/work/old".into(), Some((1, 2))), ("/h/me/bin".into(), None)],
            created: paths(&["/srv/a\nb", "/h/me/work/new/"]),
            ..Touched::default()
        });
        assert_eq!((line(&f.edits), line(&f.rest)), ("changed old +1 −2 · created new/", "changed ~/bin · created /srv/a\\nb"));
        assert!(f.edits.unwrap().list.is_none(), "the line says it all");
        assert_eq!(f.log, json!({"changed": ["/h/me/work/old", "/h/me/bin"], "created": ["/h/me/work/new/", "/srv/a\nb"]}));
    }

    #[test]
    fn a_folder_is_shown_from_home() {
        let home = Some(Path::new("/h/me"));
        let shown = |p: &str| folder_from(Path::new(p), home).replace('\\', "/");
        assert_eq!([shown("/h/me"), shown("/h/me/repo"), shown("/h/men"), shown("/")], ["~", "~/repo", "/h/men", "/"]);
        assert!(!folder_from(Path::new("/a\nb"), home).contains('\n'));
    }

    #[test]
    fn many_files_are_counted_by_folder_and_a_lone_one_keeps_its_name() {
        let mut created: Vec<PathBuf> = (0..60).map(|i| format!("/h/me/repo/target/d{i}/o").into()).collect();
        created.push("/h/me/repo/src/new.rs".into());
        // Far apart: two places, not everything under the root.
        let read = (0..5).map(|i| format!("/h/me/repo/c{i}/lib.rs").into()).chain((0..5).map(|i| format!("/srv/x/{i}").into())).collect();
        let changed = (0..4).map(|i| (format!("/h/me/repo/src/{i}.rs").into(), Some((2, 1)))).collect();
        let f = files(Touched { changed, created, read, ..Touched::default() });
        assert_eq!(line(&f.rest), "changed 4 in ~/repo/src/ +8 −4 · created ~/repo/src/new.rs, 60 in ~/repo/target/ · read 5 in ~/repo/, 5 in /srv/x/");
        let list = f.rest.unwrap().list.unwrap();
        assert_eq!(list.lines().count(), 75, "every file, when opened");
        assert!(list.contains("changed ~/repo/src/2.rs +2 −1\n") && list.contains("read /srv/x/4"), "{list}");
        assert_eq!(f.log["created"].as_array().unwrap().len() + f.log["unlisted"].as_u64().unwrap() as usize, 61, "none left out unsaid");
    }

    #[test]
    fn what_git_and_caches_change_is_counted_but_not_a_hook() {
        let f = files(Touched {
            created: paths(&["/h/me/repo/.git/objects/ab/c", "/h/me/repo/.git/hooks/pre-commit", "/h/me/.cache/x"]),
            read: paths(&["/h/me/.cargo/registry/y"]),
            ..Touched::default()
        });
        assert_eq!(line(&f.rest), "created ~/repo/.git/hooks/pre-commit · 2 changed in .git and caches");
        assert_eq!(f.log["unlisted"], 3);
        let f = files(Touched::default());
        assert!(f.edits.is_none() && f.rest.is_none(), "nothing touched, nothing shown");
    }

    /// Named reads are news to nobody, but a named file that changed is.
    #[test]
    fn a_read_the_command_names_is_left_out_of_the_line() {
        let f = files(Touched { changed: vec![("/h/me/work/ls".into(), None)], read: paths(&["/h/me/work/a.rs", "/h/me/work/xa.rs"]), ..Touched::default() });
        assert_eq!((line(&f.edits), line(&f.rest)), ("changed ls", "read xa.rs"));
        assert_eq!(f.rest.unwrap().list.unwrap(), "read a.rs\nread xa.rs");
        let f = files(Touched { read: paths(&["/h/me/work/a.rs", "/h/me/.gitconfig", "/h/me/work/.git/config"]), ..Touched::default() });
        assert!(f.rest.is_none());
        assert_eq!(f.log, json!({"read": ["/h/me/work/a.rs"], "unlisted": 2}), "the audit log has it all the same");
        let f = files(Touched { changed: vec![("/h/me/.gitconfig".into(), None)], ..Touched::default() });
        assert_eq!(line(&f.rest), "changed ~/.gitconfig");
    }

    /// Only edits in the project are compared, and nothing is read of the rest.
    #[test]
    fn only_edits_have_a_diff() {
        let repo = crate::testing::Temp::made("cube-diffs");
        crate::testing::git(&repo, &["init", "-q"]);
        for (at, text) in [(".gitignore", "target/\n"), ("new.rs", "fn new() {}\n"), ("target/out.rs", "fn built() {}\n"), ("Cargo.lock", "a\n"), (".git/index2", "x\n"), ("scratch.txt", "temporary\n")] {
            crate::testing::write(&repo.join(at), text);
        }
        let repo = repo.canonicalize().unwrap();
        let texts = |old: &str, new: &str| (old.as_bytes().to_vec(), new.as_bytes().to_vec());
        let touched = Touched {
            changed: vec![(repo.join("a.rs"), Some((1, 1))), (repo.join("Cargo.lock"), Some((1, 1))), (repo.join("target/b.rs"), Some((1, 1))), ("/elsewhere/c".into(), Some((1, 1)))],
            created: ["new.rs", "target/out.rs", ".git/index2", "scratch.txt"].map(|p| repo.join(p)).to_vec(),
            deleted: vec![repo.join("gone.rs")],
            texts: [("a.rs", texts("a\n", "b\n")), ("Cargo.lock", texts("b\n", "a\n")), ("target/b.rs", texts("a\n", "b\n")), ("gone.rs", texts("x\ny\n", "")), ("/elsewhere/c", texts("a\n", "b\n"))].map(|(p, t)| (repo.join(p), t)).into(),
            ..Touched::default()
        };
        let f = Files::of(Ok(touched), "make", &repo, None, None, &|p| p.ends_with("scratch.txt"));
        let diff = f.diff.unwrap();
        let seen: Vec<_> = diff.files.iter().map(|d| (d.path.rsplit('/').next().unwrap(), d.counts(), d.why.clone().unwrap_or_default(), d.text.lines().count())).collect();
        let row = |p, c: &str, why: &str, n| (p, c.to_string(), why.to_string(), n);
        assert_eq!(seen, [row("a.rs", "+1 −1", "", 3), row("Cargo.lock", "+1 −1", "lock file", 0), row("new.rs", "+1", "", 2), row("gone.rs", "−2", "", 3)]);
        let line = f.edits.unwrap().line;
        assert!(line.contains("created new.rs +1, scratch.txt") && line.contains("deleted gone.rs −2"), "{line}");
        assert!(!f.rest.unwrap().line.contains('@'));
    }

    /// Like a checkout, or a formatter: one line, and a diff that ends.
    #[test]
    fn many_edits_stay_one_line_and_a_short_diff() {
        let repo = crate::testing::Temp::made("cube-many");
        crate::testing::git(&repo, &["init", "-q"]);
        let repo = repo.canonicalize().unwrap();
        let old: String = (0..400).map(|i| format!("{i}\n")).collect();
        let paths: Vec<PathBuf> = (0..1_000).map(|i| repo.join(format!("src/{i}.rs"))).collect();
        let touched = || Touched {
            changed: paths.iter().map(|p| (p.clone(), Some((400, 400)))).collect(),
            texts: paths.iter().map(|p| (p.clone(), (old.clone().into_bytes(), old.replace('\n', "!\n").into_bytes()))).collect(),
            ..Touched::default()
        };
        let f = Files::of(Ok(touched()), "git checkout x", &repo, None, None, &|_| false);
        assert_eq!(f.edits.unwrap().line, "changed 1000 in src/ +400000 −400000");
        let diff = f.diff.unwrap();
        assert_eq!((diff.files.len(), diff.more), (LISTED, 1_000 - LISTED));
        let rows: usize = diff.files.iter().map(|d| d.text.lines().count()).sum();
        assert!((600..=800).contains(&rows), "{rows}");
        assert!(diff.files.iter().all(|d| d.lines == Some((400, 400)) && d.left_out().is_some()), "what is left out is said for each");
        assert!(serde_json::to_string(&diff).unwrap().len() < 200_000);
    }

    /// Nothing says there what is a package manager's.
    #[test]
    fn without_a_repository_only_a_few_files_are_compared() {
        let dir = crate::testing::Temp::made("cube-plain");
        let dir = dir.canonicalize().unwrap();
        assert!(!dir.ancestors().any(|d| d.join(".git").exists()), "this test needs a temporary folder outside a repository");
        let made = |n: usize| {
            let created: Vec<PathBuf> = (0..n).map(|i| dir.join(format!("node_modules/m{i}/index.js"))).collect();
            created.iter().for_each(|p| crate::testing::write(p, "x\n"));
            Files::of(Ok(Touched { created, ..Touched::default() }), "npm install", &dir, None, None, &|_| false)
        };
        assert!(made(FEW).diff.unwrap().files.iter().all(|d| d.text.contains("+x")));
        let f = made(3_000);
        let diff = f.diff.unwrap();
        assert_eq!((diff.files.len(), diff.more), (LISTED, 3_000 - LISTED));
        assert!(diff.files.iter().all(|d| d.text.is_empty() && d.left_out().unwrap().contains("many files")));
        assert_eq!(f.edits.unwrap().line, "created 3000 in node_modules/");
    }

    /// Edits to the code aren't lost among what a build and its temporary
    /// files bring, wherever in the repository the command worked.
    #[test]
    fn edits_in_the_repository_stand_apart() {
        let repo = crate::testing::Temp::new("cube-edits");
        for d in [".git/refs", ".git/objects", "src", "target/x"] {
            std::fs::create_dir_all(repo.join(d)).unwrap();
        }
        std::fs::write(repo.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(repo.join(".gitignore"), "target/\n").unwrap();
        let build = || (0..60).map(|i| repo.join(format!("target/x/{i}"))).chain(["/elsewhere/t".into()]);
        let touched = || Touched { changed: vec![(repo.join("zoo.md"), Some((3, 1)))], created: build().chain([repo.join("src/new.rs")]).collect(), ..Touched::default() };
        let seen = |from: &str| Files::of(Ok(touched()), "make", &repo.join(from), None, None, &|_| false);
        let f = seen("");
        assert_eq!((line(&f.edits), line(&f.rest)), ("changed zoo.md +3 −1 · created src/new.rs", "created /elsewhere/t, 60 in target/x/"));
        assert_eq!(f.log["created"][0], json!(repo.join("src/new.rs")), "kept in the audit log");
        assert_eq!(line(&seen("src").edits), format!("changed {} +3 −1 · created new.rs", repo.join("zoo.md").display()));
        assert_eq!(line(&seen("target/x").edits), "created 60 in ./", "it worked there");
    }
}
