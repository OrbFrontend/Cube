//! What a change did to a file, line by line, as you are shown it: under the
//! `edits` entry of the command or the call that made it, and in `/diff`.
//!
//! What is kept of a change is this text and no copy of the file. It is saved
//! with the session, so the security rules and `secrets` go over both states
//! of the file before they are compared. It is cut in length, and says so.
//! What nobody reads (lock files, minified and generated code), what isn't
//! text, and what is there to hold secrets is only counted.

use std::collections::HashMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

/// The largest file that is compared, in bytes.
pub(crate) const TEXT: usize = 1 << 20;
/// Lines shown of one file, and of all that one command changed.
const LINES: usize = 200;
const LINES_IN_ALL: usize = 800;
/// Bytes of all, and characters of a line.
const BYTES: usize = 64 * 1024;
const LINE: usize = 400;
/// Lines around a change.
const AROUND: usize = 3;
/// A line this long isn't for reading: minified code, or data.
const UNREADABLE: usize = 2_000;
/// The most lines added and removed that the shortest way is looked for.
/// Beyond, what lies between lines that are there once is taken as replaced.
const FAR: usize = 1_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum What {
    Changed,
    Created,
    Deleted,
}

impl What {
    pub fn label(self) -> &'static str {
        match self {
            Self::Changed => "changed",
            Self::Created => "created",
            Self::Deleted => "deleted",
        }
    }
}

/// One file, as one command or call changed it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FileDiff {
    /// All of it, on one line.
    pub path: String,
    pub what: What,
    /// Lines added and removed, if they were counted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lines: Option<(usize, usize)>,
    /// The lines as `diff -u` has them, without its first two.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
    /// Lines added and removed that `text` leaves out for its length.
    #[serde(default, skip_serializing_if = "nothing")]
    pub cut: usize,
    /// Why there is no text: "binary".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    /// What stands for the file before and after: the same for the same.
    /// Empty: there was none. None: not known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    before: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    after: Option<String>,
}

fn nothing(n: &usize) -> bool {
    *n == 0
}

/// What one command or call changed in the project.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Edits {
    pub files: Vec<FileDiff>,
    /// Files past the most that are listed.
    #[serde(default, skip_serializing_if = "nothing")]
    pub more: usize,
}

/// A file before and after a change.
pub(crate) enum State<'a> {
    Absent,
    /// Too large, not a regular file, or nobody looked.
    Unknown,
    Bytes(&'a [u8]),
}

/// How much room is left for the texts of one command.
pub(crate) struct Room {
    lines: usize,
    bytes: usize,
    /// All of it, for you to decide on: nothing is cut or only counted, and
    /// nothing of it is saved.
    whole: bool,
}

impl Room {
    pub(crate) fn new() -> Self {
        Self { lines: LINES_IN_ALL, bytes: BYTES, whole: false }
    }

    /// For an approval.
    pub(crate) fn whole() -> Self {
        Self { lines: usize::MAX, bytes: usize::MAX, whole: true }
    }
}

impl FileDiff {
    /// `asked`: it was changed with the edit tool, so it is something to read,
    /// whatever its name says. `counted`: lines added and removed as someone
    /// else counted them.
    pub(crate) fn new(path: &Path, what: What, before: &State, after: &State, counted: Option<(usize, usize)>, asked: bool, room: &mut Room) -> Self {
        let shown = crate::secrets::scrub(&crate::tools::visible_path(path), true).0;
        let mut d = Self { path: shown, what, lines: counted, text: String::new(), cut: 0, why: None, before: None, after: None };
        let mark = |s: &State, text: &Option<String>| match s {
            State::Absent => Some(String::new()),
            _ => text.as_ref().map(|t| fingerprint(t)),
        };
        let text = |s: &State| match s {
            State::Bytes(b) if room.whole || b.len() <= TEXT => Some(String::from_utf8_lossy(b).into_owned()),
            State::Absent => Some(String::new()),
            _ => None,
        };
        let (old, new) = (text(before), text(after));
        let binary = [before, after].iter().any(|s| matches!(s, State::Bytes(b) if b.contains(&0)));
        let guard = crate::secrets::guard();
        // Whole, so that a key is known by its first line.
        let hidden = |t: &Option<String>| t.as_ref().map(|t| guard.scrub(t).0);
        let (shown_old, shown_new) = if binary { (old.clone(), new.clone()) } else { (hidden(&old), hidden(&new)) };
        (d.before, d.after) = (mark(before, &shown_old), mark(after, &shown_new));
        if binary {
            (d.lines, d.why) = (None, Some("binary".into()));
            return d;
        }
        let (Some(old), Some(new), Some(shown_old), Some(shown_new)) = (old, new, shown_old, shown_new) else {
            d.why = Some(if matches!(what, What::Changed) { "too large to compare" } else { "too large to show" }.into());
            return d;
        };
        let (a, b) = (split(&old), split(&new));
        let changes = compare(&a, &b);
        let counts = |of: &[Change]| of.iter().fold((0, 0), |n, c| (n.0 + c.new.1 - c.new.0, n.1 + c.old.1 - c.old.0));
        d.lines = Some(counts(&changes));
        d.why = (!room.whole && holds_secrets(path)).then_some("not shown, as it may hold secrets").or_else(|| (!asked).then(|| unread(path, &old, &new)).flatten()).map(str::to_string);
        if d.why.is_some() {
            return d;
        }
        // Compared again, as what the rules hide can be several lines.
        let (a, b) = (split(&shown_old), split(&shown_new));
        let changes = if shown_old == old && shown_new == new { changes } else { compare(&a, &b) };
        if changes.is_empty() {
            d.why = Some(if d.lines == Some((0, 0)) { "no line differs" } else { "only in what Cube hides" }.into());
            return d;
        }
        let ends = |t: &str| t.contains("\r\n");
        // Worth seeing only where that is the change.
        let same_ends = what != What::Changed || ends(&shown_old) == ends(&shown_new);
        (d.text, d.cut) = render(&a, &b, &changes, same_ends, room);
        d
    }

    /// A file that is only named.
    pub(crate) fn named(path: &Path, what: What, counted: Option<(usize, usize)>, why: &str) -> Self {
        let none = |here: bool| here.then(String::new);
        let path = crate::secrets::scrub(&crate::tools::visible_path(path), true).0;
        Self { path, what, lines: counted, text: String::new(), cut: 0, why: Some(why.into()), before: none(what == What::Created), after: none(what == What::Deleted) }
    }

    /// `+3 −1`, or nothing where lines weren't counted.
    pub fn counts(&self) -> String {
        self.lines.map(counts).unwrap_or_default()
    }

    /// What is left out of `text`, if anything, for under it.
    pub fn left_out(&self) -> Option<String> {
        match self.cut {
            0 => self.why.clone(),
            1 => Some("1 more changed line".into()),
            n => Some(format!("{n} more changed lines")),
        }
    }
}

/// `+3 −1`: a side with none is left out.
pub fn counts((added, removed): (usize, usize)) -> String {
    match (added, removed) {
        (a, 0) if a > 0 => format!("+{a}"),
        (0, r) if r > 0 => format!("−{r}"),
        (0, 0) => String::new(),
        (a, r) => format!("+{a} −{r}"),
    }
}

/// A file in `/diff`: its changes in the order they were made.
#[derive(Clone, Debug, PartialEq)]
pub struct Changed<T> {
    pub path: String,
    pub changes: Vec<(T, FileDiff)>,
}

impl<T> Changed<T> {
    /// The lines of all its changes, if all were counted.
    pub fn lines(&self) -> Option<(usize, usize)> {
        self.changes.iter().try_fold((0, 0), |n, (_, d)| d.lines.map(|l| (n.0 + l.0, n.1 + l.1)))
    }

    /// What came of the file.
    pub fn what(&self) -> What {
        let (Some((_, first)), Some((_, last))) = (self.changes.first(), self.changes.last()) else { return What::Changed };
        match (first.what, last.what) {
            (_, What::Deleted) => What::Deleted,
            (What::Created, _) => What::Created,
            _ => What::Changed,
        }
    }
}

/// `edits`, oldest first, by file, in the order they were first changed. One
/// that is again as it was before the first of them is left out.
pub fn by_file<T: Clone>(edits: impl IntoIterator<Item = (T, FileDiff)>) -> Vec<Changed<T>> {
    let mut at: HashMap<String, usize> = HashMap::new();
    let mut out: Vec<Changed<T>> = vec![];
    for (of, d) in edits {
        let i = *at.entry(d.path.clone()).or_insert_with(|| {
            out.push(Changed { path: d.path.clone(), changes: vec![] });
            out.len() - 1
        });
        out[i].changes.push((of, d));
    }
    out.retain(|f| {
        let (first, last) = (&f.changes[0].1.before, &f.changes[f.changes.len() - 1].1.after);
        first.is_none() || first != last
    });
    out
}

/// 128 bits of FNV-1a: the same in every version of Cube, as it is saved.
fn fingerprint(text: &str) -> String {
    let hash = text.bytes().fold(0x6c62_272e_07bb_0142_62b8_2175_6295_c58d_u128, |h, b| (h ^ u128::from(b)).wrapping_mul(0x0000_0000_0100_0000_0000_0000_0000_013b));
    format!("{hash:032x}")
}

/// Files that are there to hold keys and passwords.
fn holds_secrets(path: &Path) -> bool {
    let name = path.file_name().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
    let example = ["example", "sample", "template", "dist"].iter().any(|e| name.contains(e));
    let named = [".netrc", "_netrc", ".npmrc", ".pypirc", ".pgpass", ".htpasswd", ".envrc", "credentials", "credentials.json", "credentials.toml", "secrets.json", "secrets.toml", "secrets.yaml", "secrets.yml", "id_rsa", "id_dsa", "id_ecdsa", "id_ed25519"];
    // A remote's address can have a token in it.
    let of_git = path.ends_with(".git/config") || [".gitconfig", ".git-credentials"].contains(&&*name);
    of_git || !example && (named.contains(&&*name) || name == ".env" || name.starts_with(".env.") || [".env", ".pem", ".key", ".tfvars", ".tfstate"].iter().any(|e| name.ends_with(e)))
}

/// Why nobody would read what changed in a file, if a program wrote it.
fn unread(path: &Path, old: &str, new: &str) -> Option<&'static str> {
    const LOCKS: [&str; 17] = [
        "cargo.lock", "package-lock.json", "npm-shrinkwrap.json", "yarn.lock", "pnpm-lock.yaml", "bun.lock", "deno.lock", "poetry.lock", "uv.lock", "pdm.lock",
        "pipfile.lock", "gemfile.lock", "composer.lock", "go.sum", "flake.lock", "podfile.lock", "pubspec.lock",
    ];
    let name = path.file_name().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
    if LOCKS.contains(&&*name) {
        return Some("lock file");
    }
    let text = if new.is_empty() { old } else { new };
    if name.contains(".min.") || name.ends_with(".map") || text.lines().any(|l| l.len() > UNREADABLE) {
        return Some("minified");
    }
    // As Go, protobuf and Meta's tools mark them, at the top.
    let marked = text.lines().take(5).any(|l| l.contains("@generated") || l.contains("generated") && l.contains("DO NOT EDIT"));
    marked.then_some("generated")
}

/// The lines, each with its end.
fn split(text: &str) -> Vec<&str> {
    text.split_inclusive('\n').collect()
}

/// Lines `old.0..old.1` became `new.0..new.1`.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Change {
    old: (usize, usize),
    new: (usize, usize),
}

/// What differs, in order and apart.
fn compare<'t>(a: &[&'t str], b: &[&'t str]) -> Vec<Change> {
    // Numbers are faster to compare than lines.
    let mut known: HashMap<&'t str, usize> = HashMap::new();
    let mut numbered = |lines: &[&'t str]| -> Vec<usize> {
        lines.iter().map(|l| { let next = known.len(); *known.entry(l).or_insert(next) }).collect()
    };
    let (a, b) = (numbered(a), numbered(b));
    let mut same = vec![];
    pair(&a, &b, (0, 0), true, &mut same);
    let mut out: Vec<Change> = vec![];
    let (mut x, mut y) = (0, 0);
    for (i, j) in same.into_iter().chain([(a.len(), b.len())]) {
        if i > x || j > y {
            out.push(Change { old: (x, i), new: (y, j) });
        }
        (x, y) = (i + 1, j + 1);
    }
    out
}

/// Add the lines that stay to `out`, as their places in both, which `a` and
/// `b` start at `from` in. `anchors`: where they are too far apart, compare
/// them between the lines that are there once in each.
fn pair(a: &[usize], b: &[usize], from: (usize, usize), anchors: bool, out: &mut Vec<(usize, usize)>) {
    let start = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let (mid_a, mid_b) = (&a[start..], &b[start..]);
    let end = mid_a.iter().rev().zip(mid_b.iter().rev()).take_while(|(x, y)| x == y).count();
    let (mid_a, mid_b) = (&mid_a[..mid_a.len() - end], &mid_b[..mid_b.len() - end]);
    out.extend((0..start).map(|i| (from.0 + i, from.1 + i)));
    let at = (from.0 + start, from.1 + start);
    if !mid_a.is_empty() && !mid_b.is_empty() {
        if let Some(same) = shortest(mid_a, mid_b) {
            out.extend(same.into_iter().map(|(i, j)| (at.0 + i, at.1 + j)));
        } else if anchors {
            let (mut x, mut y) = (0, 0);
            for (i, j) in once_in_each(mid_a, mid_b) {
                pair(&mid_a[x..i], &mid_b[y..j], (at.0 + x, at.1 + y), false, out);
                out.push((at.0 + i, at.1 + j));
                (x, y) = (i + 1, j + 1);
            }
            pair(&mid_a[x..], &mid_b[y..], (at.0 + x, at.1 + y), false, out);
        }
    }
    let at = (at.0 + mid_a.len(), at.1 + mid_b.len());
    out.extend((0..end).map(|i| (at.0 + i, at.1 + i)));
}

/// The lines that stay when the fewest are added and removed (Myers). None
/// when those are more than `FAR`.
fn shortest(a: &[usize], b: &[usize]) -> Option<Vec<(usize, usize)>> {
    let (n, m) = (a.len() as isize, b.len() as isize);
    let most = (n + m).min(FAR as isize);
    let zero = most + 1;
    // For each diagonal, how far it got in `a`; and the same before each round.
    let mut far = vec![0isize; 2 * zero as usize + 1];
    let mut rounds: Vec<Vec<isize>> = vec![];
    let down = |far: &[isize], zero: isize, k: isize, d: isize| k == -d || k != d && far[(zero + k - 1) as usize] < far[(zero + k + 1) as usize];
    for d in 0..=most {
        rounds.push(far[(zero - d - 1) as usize..=(zero + d + 1) as usize].to_vec());
        for k in (-d..=d).step_by(2) {
            let mut x = if down(&far, zero, k, d) { far[(zero + k + 1) as usize] } else { far[(zero + k - 1) as usize] + 1 };
            let mut y = x - k;
            while x < n && y < m && a[x as usize] == b[y as usize] {
                (x, y) = (x + 1, y + 1);
            }
            far[(zero + k) as usize] = x;
            if x < n || y < m {
                continue;
            }
            // Back the way it came.
            let (mut same, mut x, mut y) = (vec![], n, m);
            for (d, was) in rounds.iter().enumerate().rev() {
                let (d, k) = (d as isize, x - y);
                let from = if down(was, d + 1, k, d) { k + 1 } else { k - 1 };
                let start = was[(d + 1 + from) as usize];
                while x > start && y > start - from && x > 0 && y > 0 {
                    (x, y) = (x - 1, y - 1);
                    same.push((x as usize, y as usize));
                }
                (x, y) = (start, start - from);
            }
            same.reverse();
            return Some(same);
        }
    }
    None
}

/// The lines that are there once in each, as many as are in the same order.
fn once_in_each(a: &[usize], b: &[usize]) -> Vec<(usize, usize)> {
    let once = |of: &[usize]| {
        let mut at: HashMap<usize, Option<usize>> = HashMap::new();
        for (i, l) in of.iter().enumerate() {
            at.entry(*l).and_modify(|p| *p = None).or_insert(Some(i));
        }
        at
    };
    let (in_a, in_b) = (once(a), once(b));
    let both: Vec<(usize, usize)> = a.iter().enumerate().filter_map(|(i, l)| Some((in_a[l].filter(|p| *p == i)?, (*in_b.get(l)?)?))).collect();
    // The longest run that goes up: the last of the best of each length, and
    // what came before each.
    let (mut ends, mut before): (Vec<usize>, Vec<Option<usize>>) = (vec![], vec![]);
    for (i, p) in both.iter().enumerate() {
        let len = ends.partition_point(|e| both[*e].1 < p.1);
        before.push(len.checked_sub(1).map(|l| ends[l]));
        if len == ends.len() { ends.push(i) } else { ends[len] = i }
    }
    let mut out: Vec<(usize, usize)> = std::iter::successors(ends.last().copied(), |i| before[*i]).map(|i| both[i]).collect();
    out.reverse();
    out
}

/// The changes with the lines around them, as `diff -u` has them, as far as
/// there is room; and how many lines added and removed are left out.
fn render(a: &[&str], b: &[&str], changes: &[Change], same_ends: bool, room: &mut Room) -> (String, usize) {
    let mut out = String::new();
    let (mut left, wide) = if room.whole { (usize::MAX, usize::MAX) } else { (LINES.min(room.lines), LINE) };
    let mut cut = 0;
    let mut put = |sign: char, line: &str| -> bool {
        let text = line.strip_suffix('\n').unwrap_or(line);
        let text = if same_ends { text.strip_suffix('\r').unwrap_or(text) } else { text };
        let mut shown: String = text.chars().take(wide).collect();
        if shown.len() < text.len() {
            shown.push('…');
        }
        let mut shown = format!("{sign}{}\n", crate::tools::visible(&shown));
        if sign != '@' && !line.ends_with('\n') {
            shown += "\\ No newline at end of file\n";
        }
        if left == 0 || room.bytes < shown.len() {
            // Nothing after it either, or a gap wouldn't show.
            left = 0;
            return false;
        }
        (left, room.lines, room.bytes) = (left - 1, room.lines.saturating_sub(1), room.bytes - shown.len());
        out += &shown;
        true
    };
    let mut i = 0;
    while i < changes.len() {
        // Those whose lines around them meet are shown as one.
        let mut j = i;
        while j + 1 < changes.len() && changes[j + 1].old.0 - changes[j].old.1 <= 2 * AROUND {
            j += 1;
        }
        let (first, last) = (changes[i], changes[j]);
        let before = AROUND.min(first.old.0);
        let after = AROUND.min(a.len() - last.old.1);
        let (x, y) = (first.old.0 - before, first.new.0 - before);
        let (rows, new_rows) = (last.old.1 + after - x, last.new.1 + after - y);
        let line = |at: usize, rows: usize| if rows == 0 { at } else { at + 1 };
        put('@', &format!("@ -{},{rows} +{},{new_rows} @@\n", line(x, rows), line(y, new_rows)));
        let mut at = x;
        for c in &changes[i..=j] {
            a[at..c.old.0].iter().for_each(|l| _ = put(' ', l));
            cut += a[c.old.0..c.old.1].iter().filter(|l| !put('-', l)).count();
            cut += b[c.new.0..c.new.1].iter().filter(|l| !put('+', l)).count();
            at = c.old.1;
        }
        a[at..at + after].iter().for_each(|l| _ = put(' ', l));
        i = j + 1;
    }
    (out, cut)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn diff(name: &str, old: &str, new: &str) -> FileDiff {
        FileDiff::new(Path::new(name), What::Changed, &State::Bytes(old.as_bytes()), &State::Bytes(new.as_bytes()), None, false, &mut Room::new())
    }

    #[test]
    fn what_nobody_reads_is_counted() {
        let why = |d: FileDiff| (d.text.is_empty(), d.lines, d.why.unwrap_or_default());
        for (name, reason) in [("Cargo.lock", "lock file"), ("app.min.js", "minified"), (".env", "not shown, as it may hold secrets"), ("prod.tfvars", "not shown, as it may hold secrets")] {
            assert_eq!(why(diff(name, "a\n", "b\nc\n")), (true, Some((2, 1)), reason.into()), "{name}");
        }
        assert!(!diff(".env.example", "a\n", "b\n").text.is_empty());
        assert_eq!(why(diff("api.pb.go", "", "// Code generated by protoc-gen-go. DO NOT EDIT.\n")).2, "generated");
        assert_eq!(why(diff("data.js", "a\n", &format!("{}\n", "x".repeat(UNREADABLE + 1)))).2, "minified");
        assert_eq!(why(diff("logo.png", "a\n", "b\0\n")), (true, None, "binary".into()));
        let large = FileDiff::new(Path::new("a"), What::Changed, &State::Unknown, &State::Unknown, None, false, &mut Room::new());
        assert_eq!(why(large), (true, None, "too large to compare".into()));
        // Asked for, it is something to read; a secret never is.
        let asked = |name: &str| FileDiff::new(Path::new(name), What::Changed, &State::Bytes(b"a\n"), &State::Bytes(b"b\n"), None, true, &mut Room::new());
        assert!(!asked("Cargo.lock").text.is_empty() && asked(".env").text.is_empty());
    }

    /// What the rules find is out of the text, and out of what is saved.
    #[test]
    fn a_diff_holds_no_secrets() {
        let key = |c: char| format!("-----BEGIN PRIVATE KEY-----\n{}\nshort{c}\n-----END PRIVATE KEY-----\n", c.to_string().repeat(64));
        let token = format!("ghp_{}", "a1B2".repeat(9));
        let old = format!("{}token = \"{token}\"\nkeep\n", key('q'));
        let d = diff("notes.md", &old, &old.replace("keep", "kept"));
        let saved = serde_json::to_string(&d).unwrap();
        assert!(d.text.contains("-keep\n+kept") && d.text.contains("[redacted]"), "{}", d.text);
        assert!(!saved.contains(&token) && !saved.contains("shortq") && !saved.contains("qqqq"), "{saved}");
        let d = diff("notes.md", &key('q'), &key('w'));
        assert_eq!((d.text.as_str(), d.why.as_deref()), ("", Some("only in what Cube hides")));
    }
}
