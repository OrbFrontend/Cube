//! The edit tool: Cube itself replaces text in a file, or makes a new one, for
//! the model. All of a call's replacements are made, or none.
//!
//! It may do what a command of the shell's may, and asks where one would ask:
//! the same `Plan` says so (`Tools::place`). It isn't done by a command in the
//! sandbox, as that would need a program there for each OS. Instead the file is
//! opened by the path that was looked at and no other (`access::open_to_change`,
//! `access::create_there`), changed through what was opened, and only if it
//! still holds what you were shown.
//!
//! The file is changed in place: its permissions, its owner and its links
//! stay. So do its line ends, whichever the model writes.
//!
//! A call that can't work is stopped while the model writes it
//! (`Tools::doomed`), not once it is whole.

use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use platform::sandbox::{Place, Plan, canonical, resolved};
use serde_json::{Value, json};

use crate::access::{self, Access, Level, Need, Privilege};
use crate::ambient::ApprovalScope;
use crate::diff::{FileDiff, Room, State, What};
use crate::files::Files;
use crate::tools::{Ask, GRANTED, NAME as SHELL, Tools, visible_path, why};

/// The tool's name, as the model calls it. It comes with the shell and isn't a
/// setting: a command could do the same.
pub const EDIT: &str = "edit_file";

/// The largest file it takes, in bytes.
const MOST: usize = 8 << 20;
/// Lines named in a result.
const NAMED: usize = 8;

/// The arguments are in alphabetical order, as some providers sort them. The
/// names are chosen so that this is also the order to write them in: the file
/// before what is replaced in it, and the old text before the new, so that
/// `Tools::doomed` can tell as early as possible.
pub fn schema(access: &Access) -> Value {
    let asks = [Privilege::Write, Privilege::Read].iter().any(|p| access::limited(*p).is_ok() && access.levels.get(*p) == Level::Ask);
    let mut tool = json!({"type":"function","function":{"name":EDIT,
        "description":format!("Change a text file by replacing exact text, or create one. Changes the files that `{SHELL}` can change{}. All replacements are made, or none.", if asks { "; for others the user is asked" } else { "" }),
        "parameters":{"type":"object","required":["path"],"properties":{
            "all":{"type":"boolean","description":"Replace every match of each `old`"},
            "path":{"type":"string","minLength":1,"description":format!("Absolute, or relative to where the next `{SHELL}` command starts")},
            // All keys inside are required: optional ones come out garbled (lab 50).
            "replace":{"type":"array","minItems":1,"description":"Each `old` is matched against the file as it is now, and must be there exactly once.","items":{
                "type":"object","required":["old","with"],"properties":{"old":{"type":"string","minLength":1},"with":{"type":"string"}}}},
            "text":{"type":"string","description":"Instead of `replace`: the text of a new file"}}}}});
    if asks {
        tool["function"]["parameters"]["properties"]["why"] = json!({"type":"string","description":"If the user will be asked: briefly why"});
    }
    tool
}

/// What came of a call.
pub struct Edited {
    /// The file as the model named it.
    pub path: String,
    /// For the model and the logs: "src/a.rs → changed at line 3".
    pub summary: String,
    /// Whether it changed the file.
    pub changed: bool,
    /// What it changed, until that is logged.
    pub files: Option<Files>,
    /// Approval didn't come through.
    pub declined: bool,
}

enum Change {
    /// Texts and what takes their place, and whether everywhere.
    Replace(Vec<(String, String)>, bool),
    Create(String),
}

/// Where a change goes, and what it takes besides what is open.
struct Target {
    at: PathBuf,
    extra: Vec<Need>,
}

/// What a call that is still written met so far, so that each `old` is looked
/// for once and the file isn't read for each.
#[derive(Default)]
struct Met {
    /// The file it names, and its text (`decoded`) as last read.
    path: String,
    file: Option<(String, bool)>,
    /// The `old`s that are in that text.
    fit: HashSet<String>,
}

impl Met {
    /// An error if one of `olds` can't be replaced in the text.
    fn misses(&mut self, olds: &[&str]) -> Result<(), String> {
        let Some((text, utf8)) = &self.file else { return Ok(()) };
        for (n, old) in olds.iter().enumerate() {
            if self.fit.contains(*old) {
                continue;
            }
            if !utf8 && !old.is_ascii() {
                return Err(not_utf8());
            }
            written_as(text, old).ok_or_else(|| missing(text, old, n, olds.len()))?;
            self.fit.insert(old.to_string());
        }
        Ok(())
    }
}

/// One change of a file at a time, for all agents of this Cube: between
/// reading it and writing it nobody else's is lost.
static WRITING: Mutex<()> = Mutex::new(());

/// What a call has in `replace`, as it is there.
fn replacements(args: &Value) -> Vec<Value> {
    // Some models write the list as a text.
    let parsed = args["replace"].as_str().and_then(|s| serde_json::from_str::<Value>(s).ok());
    match parsed.unwrap_or_else(|| args["replace"].clone()) {
        Value::Null => vec![],
        Value::Array(all) => all,
        one => vec![one],
    }
}

fn read_args(args: &Value) -> Result<(&str, Change), String> {
    let named = args["path"].as_str().filter(|p| !p.trim().is_empty()).ok_or_else(|| format!("`path` is missing. `{EDIT}` takes `path`, and `replace` or `text`"))?;
    let edits = replacements(args);
    // Then it would be no text, and an approval couldn't show it.
    if args["text"].as_str().is_some_and(|t| t.contains('\0')) || edits.iter().any(|e| e["with"].as_str().is_some_and(|t| t.contains('\0'))) {
        return Err("a text can't have a zero byte in it".into());
    }
    match (&args["text"], edits.is_empty()) {
        (Value::String(text), true) => Ok((named, Change::Create(text.clone()))),
        (Value::Null, false) => {
            let one = |e: &Value| Some((e["old"].as_str().filter(|o| !o.is_empty())?.to_string(), e["with"].as_str()?.to_string()));
            let all = edits.iter().map(one).collect::<Option<Vec<_>>>().ok_or("each of `replace` takes `old`, the text to replace, and `with`")?;
            Ok((named, Change::Replace(all, args["all"].as_bool().unwrap_or(false))))
        }
        (Value::Null, true) => Err("it takes `replace`, or `text` for a new file".into()),
        (Value::String(_), false) => Err("it takes `replace` or `text`, not both".into()),
        _ => Err("`text` takes a text".into()),
    }
}

/// Whether calls that worked `made` what one that `failed` was to: each of its
/// replacements, as far as it was written, is alike one of theirs in the same
/// file, or in the text they made that file with. Another change of the file
/// doesn't count, nor do only some of its replacements: the model is to know
/// what is still to come.
pub(crate) fn make_up_for(made: &[Value], failed: &Value) -> bool {
    let path = |a: &Value| a["path"].as_str().map(|p| p.trim().to_string()).filter(|p| !p.is_empty());
    let Some(named) = path(failed) else { return false };
    let made: Vec<_> = made.iter().filter(|a| path(a).as_ref() == Some(&named)).collect();
    let text = |v: &Value| v.as_str().map(str::to_string);
    let parts = |a: &Value| {
        let replaced = replacements(a).into_iter().map(|e| (text(&e["old"]), text(&e["with"])));
        replaced.chain(text(&a["text"]).map(|t| (None, Some(t)))).collect::<Vec<_>>()
    };
    let mut left: Vec<_> = made.iter().flat_map(|a| parts(a)).collect();
    // What isn't there can't differ: a call may have ended before its `with`.
    let fits = |a: &Option<String>, b: &Option<String>| a.as_ref().zip(b.as_ref()).is_none_or(|(a, b)| alike(a, b));
    !made.is_empty()
        && parts(failed).iter().all(|(old, with)| {
            if made.iter().any(|a| a["text"].is_string() && fits(with, &text(&a["text"]))) {
                return true;
            }
            // Each stands for one.
            let found = left.iter().position(|(o, w)| fits(old, o) && fits(with, w));
            found.map(|i| left.swap_remove(i)).is_some()
        })
}

/// Whether `text` has nearly all words of `part`, which may be misquoted. Of
/// 438 pairs of different replacements in one file, 5 were alike by this in
/// both texts; of 45 `old`s with a word wrong, 41 were.
fn alike(part: &str, text: &str) -> bool {
    let words = |s: &str| s.split(|c: char| !c.is_alphanumeric() && c != '_').filter(|w| !w.is_empty()).map(str::to_string).collect::<Vec<_>>();
    let mut there: HashMap<String, usize> = HashMap::new();
    words(text).into_iter().for_each(|w| *there.entry(w).or_default() += 1);
    let wanted = words(part);
    if wanted.is_empty() {
        let bare = |s: &str| s.split_whitespace().collect::<String>();
        return bare(text).contains(&bare(part));
    }
    let found = wanted.iter().filter(|w| there.get_mut(*w).filter(|n| **n > 0).map(|n| *n -= 1).is_some()).count();
    found * 5 >= wanted.len() * 4
}

impl Tools {
    /// Change or make the file a call names, as a command could.
    pub fn edit(&mut self, args: &Value, ask: &Ask) -> Edited {
        let named = visible_path(Path::new(args["path"].as_str().unwrap_or("").trim()));
        let path = if named.is_empty() { "a file".into() } else { named };
        match self.try_edit(args, ask) {
            Ok(Some((what, files))) => Edited { summary: format!("{path} → {what}"), path, changed: true, files: Some(files), declined: false },
            Ok(None) => Edited { summary: format!("Edit {path} → skipped"), path, changed: false, files: None, declined: true },
            Err(why) => Edited { summary: format!("Edit {path} → not done: {why}"), path, changed: false, files: None, declined: false },
        }
    }

    /// Tells of a call the model still writes whether it can't work any more,
    /// by where commands start and what they may do now.
    pub(crate) fn doomed(&self) -> cube_llm::Doomed {
        let now = Mutex::new((self.as_now(), Met::default()));
        Arc::new(move |name, args, begun| {
            let mut now = now.lock().unwrap_or_else(|e| e.into_inner());
            let (tools, met) = &mut *now;
            name == EDIT && tools.misfit(args, begun == Some("text"), met).is_some()
        })
    }

    /// Why a call that ends before its last `with`, or where the text of a new
    /// file begins (`creates`), can't work however it goes on. Not whether
    /// `old` is there more than once, since `all` may still come. Nor anything
    /// of a file that is closed: what is wrong with the edit says what is in it.
    fn misfit(&mut self, args: &Value, creates: bool, met: &mut Met) -> Option<String> {
        let named = args["path"].as_str().filter(|p| !p.trim().is_empty())?;
        let edits = args["replace"].as_array().map(Vec::as_slice).unwrap_or_default();
        let olds = edits.iter().map(|e| e["old"].as_str().filter(|o| !o.is_empty())).collect::<Option<Vec<_>>>()?;
        let half = match edits.last() {
            Some(e) => !e["with"].is_string(),
            None => creates && args["replace"].is_null(),
        };
        if !half {
            return None;
        }
        if met.path != named {
            *met = Met { path: named.into(), ..Met::default() };
        }
        if !olds.is_empty() && met.file.is_some() && met.misses(&olds).is_ok() {
            return None;
        }
        let mut fits = || -> Result<(), String> {
            let path = self.path_of(named);
            self.make_workdir()?;
            let plan = self.access.plan(&[], &self.workdir)?;
            let Target { at, extra } = self.place(&path, plan.as_ref())?;
            there(&at, olds.is_empty())?;
            if olds.is_empty() || !extra.is_empty() {
                return Ok(());
            }
            // As it is now: it may have changed since the `old` before.
            met.file = Some(decoded(&read(&at, plan.as_ref())?)?);
            met.fit.clear();
            met.misses(&olds)
        };
        let why = fits().err()?;
        Some(format!("{why}. The call was read only up to there: write all of it again"))
    }

    /// None: approval didn't come through.
    fn try_edit(&mut self, args: &Value, ask: &Ask) -> Result<Option<(String, Files)>, String> {
        let (named, change) = match read_args(args) {
            Ok(whole) => whole,
            // It may have been stopped as `doomed`: then this is why, unless
            // the file changed since.
            Err(why) => {
                let creates = args.get("text").is_some_and(Value::is_null);
                return Err(self.misfit(args, creates, &mut Met::default()).unwrap_or_else(|| format!("{why}. Write all of the call again")));
            }
        };
        let path = self.path_of(named);
        self.make_workdir()?;
        let plan = self.access.plan(&[], &self.workdir)?;
        let Target { at, extra } = self.place(&path, plan.as_ref())?;
        there(&at, matches!(change, Change::Create(_)))?;
        let made = match &change {
            Change::Create(text) => Ok((None, text.clone().into_bytes(), format!("created, {}", lines(text.lines().count())))),
            Change::Replace(edits, all) => read(&at, plan.as_ref()).and_then(|old| replaced(&old, edits, *all).map(|(new, what)| (Some(old), new, what))),
        };
        // What is wrong with an edit says what is in the file. For one that is
        // closed the model hears that only once you have let it in.
        if extra.is_empty() && let Err(e) = &made {
            return Err(e.clone());
        }
        let asks = !extra.is_empty() || self.access.asks_always();
        if asks {
            let head = if matches!(change, Change::Create(_)) { "Create this file?" } else { "Change this file?" };
            let needs = if extra.is_empty() { visible_path(&at) } else { format!("{}\nModel’s reason: {}", access::shown(&extra), why(args)) };
            let what = match &made {
                Ok((old, new, _)) => shown_change(&at, old.as_deref(), new),
                Err(_) => "The model’s edit doesn’t fit this file, so nothing will change. If you allow it, the model is told why, which can say what the file contains.".into(),
            };
            let scope = if extra.is_empty() { ApprovalScope::ShellCommand } else { ApprovalScope::Access };
            match ask(scope, &format!("{head}\n{needs}\n\n{what}")) {
                'y' => {}
                's' => self.access.grant(),
                _ => return Ok(None),
            }
        }
        let (old, new, mut what) = made?;
        {
            let _one = WRITING.lock().unwrap_or_else(|e| e.into_inner());
            match &old {
                Some(old) => rewrite(&at, plan.as_ref(), old, &new)?,
                None => create(&at, &new)?,
            }
        }
        if let Some(name) = secret_named(&change) {
            what += &format!(". It has ${name} as text, not the secret's value: only a command that names it can use that");
        }
        if asks && plan.is_some() && self.access.is_granted() {
            what += &format!("\n{GRANTED}");
        }
        Ok(Some((what, Files::edited(&self.known_as(&at), old.as_deref(), &new, self.folder()))))
    }

    /// Where a command would find `path`, if it may change it there. Else your
    /// own file, and what that takes.
    fn place(&self, path: &Path, plan: Option<&Plan>) -> Result<Target, String> {
        let real = resolved(path);
        let Some(plan) = plan else { return Ok(Target { at: real, extra: vec![] }) };
        let (seen, mut place) = access::find(plan, path);
        if let Place::Open { at, .. } = &place
            && *at == seen
            && let Ok(exact) = canonical(at)
            && exact != *at
        {
            // The same file in other letter case, which the plan may name.
            place = access::find(plan, &exact).1;
        }
        if let Place::Open { at, write: true } = place {
            // In a private folder that stands for yours, only what is there
            // already: a new file would be one you never see.
            let temporary = ["/tmp", "/var/tmp"].iter().any(|t| seen.starts_with(t));
            if at == seen || at == real || temporary || at.exists() {
                return Ok(Target { at, extra: vec![] });
            }
        }
        let need = self.access.to_change(&real, plan)?.ok_or_else(|| format!("{} is closed", real.display()))?;
        Ok(Target { extra: self.access.to_ask(vec![need], Some(plan)), at: real })
    }

    /// A file of the session's private folders by the path commands have for it.
    fn known_as(&self, at: &Path) -> PathBuf {
        let home = self.access.places.home.clone().unwrap_or_default();
        access::as_yours(at, &access::private(&self.workdir), &home).unwrap_or_else(|| at.into())
    }
}

/// The change as an approval shows it: all of it, as a command is, less what
/// the security rules hide.
pub(crate) fn shown_change(at: &Path, old: Option<&[u8]>, new: &[u8]) -> String {
    let (what, before) = old.map_or((What::Created, State::Absent), |old| (What::Changed, State::Bytes(old)));
    let d = FileDiff::new(at, what, &before, &State::Bytes(new), None, true, &mut Room::whole());
    let left_out = d.left_out().map(|l| format!("{l}\n")).unwrap_or_default();
    format!("{}\n{}{left_out}", d.counts(), d.text)
}

/// The variable of a hidden secret that the new text has in it.
fn secret_named(change: &Change) -> Option<String> {
    let texts: Vec<&String> = match change {
        Change::Create(text) => vec![text],
        Change::Replace(edits, _) => edits.iter().map(|e| &e.1).collect(),
    };
    texts.into_iter().find_map(|t| crate::secrets::named(t).ok()?.first().map(|s| s.name.clone()))
}

/// Whether a file is there to change, or none to `create` one.
fn there(at: &Path, create: bool) -> Result<(), String> {
    match std::fs::symlink_metadata(at) {
        Ok(m) if m.is_dir() => Err("it is a folder".into()),
        Ok(m) if !m.is_file() => Err("it isn't a regular file".into()),
        Ok(_) if create => Err("it is there already. Change it with `replace`".into()),
        Err(_) if !create => Err(format!("there is no file {}. `text` makes a new one", at.display())),
        _ => Ok(()),
    }
}

fn lines(n: usize) -> String {
    if n == 1 { "1 line".into() } else { format!("{n} lines") }
}

fn said(e: std::io::Error) -> String {
    e.to_string()
}

fn contents(file: &mut std::fs::File) -> Result<Vec<u8>, String> {
    let mut bytes = vec![];
    file.take(MOST as u64 + 1).read_to_end(&mut bytes).map_err(said)?;
    if bytes.len() > MOST { Err(format!("it is larger than {} MB. Use `{SHELL}`", MOST >> 20)) } else { Ok(bytes) }
}

/// The file as it is, if it could be changed.
fn read(at: &Path, plan: Option<&Plan>) -> Result<Vec<u8>, String> {
    contents(&mut access::open_to_change(at, plan).map_err(said)?)
}

/// Put `new` in the place of `old`, all that the file has.
fn rewrite(at: &Path, plan: Option<&Plan>, old: &[u8], new: &[u8]) -> Result<(), String> {
    let mut file = access::open_to_change(at, plan).map_err(said)?;
    if contents(&mut file)? != old {
        return Err("the file changed meanwhile. Read it again".into());
    }
    let mut put = |text: &[u8]| {
        file.seek(SeekFrom::Start(0))?;
        file.write_all(text)?;
        file.set_len(text.len() as u64)
    };
    put(new).map_err(|e| match put(old) {
        Ok(()) => format!("{e}. The file is as it was"),
        Err(again) => format!("{e}. The file is damaged, as putting it back failed too: {again}"),
    })
}

fn create(at: &Path, text: &[u8]) -> Result<(), String> {
    let mut file = access::create_there(at).map_err(said)?;
    file.write_all(text).map_err(|e| {
        let _ = file.set_len(0);
        format!("{e}. The file is there, but empty")
    })
}

/// A file's text, and whether it is UTF-8. In another encoding, each byte
/// stands for itself.
fn decoded(file: &[u8]) -> Result<(String, bool), String> {
    if file.contains(&0) {
        return Err(format!("it isn't a text file. Use `{SHELL}`"));
    }
    Ok(match std::str::from_utf8(file) {
        Ok(t) => (t.to_string(), true),
        Err(_) => (file.iter().map(|b| *b as char).collect(), false),
    })
}

fn not_utf8() -> String {
    format!("it isn't UTF-8, so only plain ASCII can be replaced. Use `{SHELL}`")
}

fn to_windows(s: &str) -> String {
    s.replace("\r\n", "\n").replace('\n', "\r\n")
}

/// `from` as it is in `text`: as written, else with the file's line ends.
fn written_as(text: &str, from: &str) -> Option<String> {
    let ways = [|s: &str| s.to_string(), to_windows, |s: &str| s.replace("\r\n", "\n")];
    ways.into_iter().map(|way| way(from)).find(|f| text.contains(f.as_str()))
}

/// What the model hears when number `n` of `count` replacements isn't in `text`.
fn missing(text: &str, from: &str, n: usize, count: usize) -> String {
    format!("{}`old` isn't in the file{}", which(n, count), close(text, from))
}

fn which(n: usize, count: usize) -> String {
    if count > 1 { format!("edit {}: ", n + 1) } else { String::new() }
}

/// `old` with the edits made, and what the model hears of it.
fn replaced(old: &[u8], edits: &[(String, String)], all: bool) -> Result<(Vec<u8>, String), String> {
    let (text, utf8) = decoded(old)?;
    if !utf8 && !edits.iter().all(|(o, n)| o.is_ascii() && n.is_ascii()) {
        return Err(not_utf8());
    }
    let ends = text.matches("\r\n").count();
    let windows = 2 * ends > text.matches('\n').count();
    let mut spots: Vec<(usize, usize, usize, String)> = vec![];
    for (n, (from, to)) in edits.iter().enumerate() {
        let which = which(n, edits.len());
        let there = written_as(&text, from).ok_or_else(|| missing(&text, from, n, edits.len()))?;
        let to = match there == *from {
            true if windows && !from.contains('\n') => to_windows(to),
            true => to.clone(),
            false if there.contains("\r\n") => to_windows(to),
            false => to.replace("\r\n", "\n"),
        };
        let from = there;
        if from == to {
            return Err(format!("{which}`old` and `with` are the same"));
        }
        let mut found: Vec<usize> = text.match_indices(&from).map(|(i, _)| i).collect();
        if !all {
            // One that begins within another counts, too: which is meant?
            let next = found[0] + text[found[0]..].chars().next().map_or(1, char::len_utf8);
            if found.len() == 1 {
                found.extend(text[next..].find(&from).map(|i| next + i));
            }
            if found.len() > 1 {
                return Err(format!("{which}`old` is in the file more than once, at {}. Add the lines around it, or set `all`", at_lines(&text, &found)));
            }
        }
        spots.extend(found.into_iter().map(|i| (i, i + from.len(), n, to.clone())));
    }
    spots.sort_by_key(|s| (s.0, s.1));
    if let Some(w) = spots.windows(2).find(|w| w[1].0 < w[0].1) {
        return Err(format!("edits {} and {} replace the same text. Make them one", w[0].2.min(w[1].2) + 1, w[0].2.max(w[1].2) + 1));
    }
    let (mut new, mut at) = (String::with_capacity(text.len()), 0);
    for (start, end, _, to) in &spots {
        new += &text[at..*start];
        new += to;
        at = *end;
    }
    new += &text[at..];
    let places = at_lines(&text, &spots.iter().map(|s| s.0).collect::<Vec<_>>());
    let new = if utf8 { new.into_bytes() } else { new.chars().map(|c| c as u8).collect() };
    if new == old {
        return Err("the edits change nothing".into());
    }
    Ok((new, format!("changed at {places}")))
}

/// The lines of these places in `text`: "lines 3, 9".
fn at_lines(text: &str, at: &[usize]) -> String {
    let mut lines = vec![];
    // Counted on from the place before: there can be thousands.
    let mut at = at.to_vec();
    at.sort_unstable();
    let (mut line, mut from) = (1, 0);
    for i in at {
        line += text[from..i].matches('\n').count();
        from = i;
        lines.push(line);
    }
    lines.dedup();
    let more = lines.len().saturating_sub(NAMED);
    let named = lines.iter().take(NAMED).map(usize::to_string).collect::<Vec<_>>().join(", ");
    let more = if more > 0 { format!(" and {more} more") } else { String::new() };
    format!("line{} {named}{more}", if lines.len() == 1 { "" } else { "s" })
}

/// Why `old` may not have been found.
fn close(text: &str, old: &str) -> String {
    if old.contains("CUBE_SECRET_") || old.contains(crate::security::REDACTED) {
        return ". Cube shows you a name in the place of a secret, and the file has the secret: leave it out of `old`".into();
    }
    let bare = |s: &str| s.lines().map(|l| l.split_whitespace().collect::<Vec<_>>().join(" ")).collect::<Vec<_>>();
    let (all, wanted) = (bare(text), bare(old.trim()));
    let found = (!wanted.is_empty()).then(|| all.windows(wanted.len()).position(|w| w == wanted)).flatten();
    match found {
        Some(i) => format!(". Line {} differs from it only in spaces, tabs or line breaks", i + 1),
        None => ". Read the file again, and copy the text exactly".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(text: &[u8], edits: &[(&str, &str)], all: bool) -> Result<Vec<u8>, String> {
        let edits: Vec<_> = edits.iter().map(|(o, n)| (o.to_string(), n.to_string())).collect();
        replaced(text, &edits, all).map(|(new, _)| new)
    }

    #[test]
    fn the_text_has_to_be_there_once() {
        let text = b"one\ntwo\none\n  three\n";
        assert_eq!(change(text, &[("two\none", "2\n1")], false).unwrap(), b"one\n2\n1\n  three\n");
        assert_eq!(change(text, &[("one", "1")], true).unwrap(), b"1\ntwo\n1\n  three\n");
        let why = |edits: &[(&str, &str)]| change(text, edits, false).unwrap_err();
        assert!(why(&[("one", "1")]).contains("more than once, at lines 1, 3"), "{}", why(&[("one", "1")]));
        assert!(why(&[("four", "4")]).starts_with("`old` isn't in the file. Read"));
        assert!(why(&[("one\nthree", "")]).contains("Line 3 differs from it only in spaces"));
        assert!(why(&[("two", "two")]).contains("the same"));
        assert!(change(b"aaa", &[("aa", "b")], false).unwrap_err().contains("more than once"), "one within another");
        assert!(why(&[(concat!("$CUBE_SECRET", "_X"), "")]).contains("leave it out"));
    }

    /// Each is matched against the file as it was, and one that fails leaves
    /// all undone.
    #[test]
    fn several_edits_are_made_together() {
        assert_eq!(change(b"a b c", &[("c", "a"), ("a", "b"), ("b", "c")], false).unwrap(), b"b c a");
        assert!(change(b"a b c", &[("a", "b"), ("x", "y")], false).unwrap_err().starts_with("edit 2: "));
        assert!(change(b"a b c", &[("b c", ""), ("a b", "")], false).unwrap_err().contains("edits 1 and 2 replace the same text"));
    }

    /// Stopped only where nothing the model may still write could save it. The
    /// half that is there then changes nothing, and says why.
    #[test]
    fn a_call_that_cannot_work_is_doomed_while_it_is_written() {
        let dir = crate::testing::Temp::new("edit-doomed");
        std::fs::create_dir_all(&*dir).unwrap();
        std::fs::write(dir.join("a"), "one\r\ntwo\r\none\r\n").unwrap();
        let mut access = Access { asks_each: false, ..Access::default() };
        Privilege::ALL.into_iter().for_each(|p| access.levels.set(p, Level::Allow));
        let mut t = Tools::later(dir.to_path_buf(), true).with(access);
        let half = |file: &str, old: &str| json!({"path": file, "replace": [{"old": "two", "with": "2"}, {"old": old}]});
        let begun = Some("text");
        for (args, begun, why) in [
            (half("a", "three"), None, "edit 2: `old` isn't in the file"),
            (half("b", "one"), None, "there is no file"),
            (json!({"path": "a", "text": null}), begun, "there already"),
        ] {
            assert!(t.doomed()(EDIT, &args, begun) && !t.doomed()(SHELL, &args, begun), "{args}");
            let done = t.edit(&args, &|_, _| panic!("it asks"));
            assert!(done.files.is_none() && done.summary.contains(why) && done.summary.contains("write all of it again"), "{}", done.summary);
        }
        for (args, begun) in [
            (half("a", "one\ntwo"), None),
            // More than once, but `all` may follow.
            (half("a", "one"), None),
            (json!({"path": "a", "replace": [{"old": "two", "with": "2"}], "text": null}), begun),
            (json!({"path": "b", "text": null}), begun),
            // The list is written as a text.
            (json!({"path": "a", "replace": null}), Some("replace")),
            (json!({"replace": [{"old": "three"}]}), None),
        ] {
            assert!(!t.doomed()(EDIT, &args, begun), "{args}");
        }
        assert_eq!(std::fs::read(dir.join("a")).unwrap(), b"one\r\ntwo\r\none\r\n");

        // Null in full comes before what is replaced, and the call works.
        let mut args = json!({"text": null, "path": "a"});
        assert!(!t.doomed()(EDIT, &args, None), "no text began");
        args["replace"] = json!([{"old": "two"}]);
        assert!(!t.doomed()(EDIT, &args, None));
        args["replace"][0]["with"] = "2".into();
        assert!(t.edit(&args, &|_, _| panic!("it asks")).files.is_some());
    }

    #[test]
    fn a_retry_makes_up_for_no_more_than_it_does() {
        const START: (&str, &str) = ("fn start(port: u16) {\n    listen(port);", "fn start(port: u16) {\n    listen(port, BACKLOG);");
        const STOP: (&str, &str) = ("fn stop(&self) {\n    self.server.close();", "fn stop(&self) {\n    self.server.close();\n    self.log.flush();");
        let call = |path: &str, all: &[(&str, &str)]| json!({"path": path, "replace": all.iter().map(|(old, with)| json!({"old": old, "with": with})).collect::<Vec<_>>()});
        let both = call("a", &[START, STOP]);
        let made = |made: &[&Value], failed: &Value| make_up_for(&made.iter().map(|m| (*m).clone()).collect::<Vec<_>>(), failed);
        assert!(made(&[&both], &both) && made(&[&both], &call("a ", &[STOP])));
        // One at a time, in any order.
        let (start, stop) = (call("a", &[START]), call("a", &[STOP]));
        assert!(made(&[&stop, &start], &both));
        assert!(!made(&[&start], &both) && !made(&[&start, &start], &both), "the rest is still to come");
        assert!(!made(&[&stop], &start), "another change of the file");
        assert!(!made(&[&start], &call("b", &[START])) && !made(&[], &start));
        // Misquoted, without the lines around it, or stopped before its `with`.
        assert!(made(&[&start], &call("a", &[("fn start(port: u32) { listen(port);", START.1)])));
        assert!(made(&[&start], &call("a", &[("listen(port);", "listen(port, BACKLOG);")])));
        let half = |old: &str| json!({"path": "a", "replace": [{"old": old}]});
        assert!(made(&[&start], &half("fn start(port: u16)\n{\n  listen(port)")) && !made(&[&start], &half(STOP.0)));
        // Without a word in it.
        assert!(made(&[&call("a", &[("})\n}", "}")])], &call("a", &[("}) }", "}")])) && !made(&[&start], &half("])")));
        // It was there already, or wasn't.
        let text = |text: Value| json!({"path": "a", "text": text});
        assert!(made(&[&start], &text(Value::Null)) && !made(&[&start], &text("a file of its own".into())));
        assert!(made(&[&text(format!("{}\n{}", START.1, STOP.1).into())], &both) && !made(&[&text(START.1.into())], &both));
        let written = json!({"path": "a", "replace": both["replace"].to_string()});
        assert!(!made(&[&start], &written) && made(&[&written], &both));
        assert!(!made(&[&start], &json!({})) && !made(&[&json!({})], &json!({})));
    }

    /// What was found before isn't looked for again, and nothing is stopped
    /// for what the file was: it is read again first, and when the call runs.
    #[test]
    fn a_file_that_changes_while_the_call_is_written() {
        let dir = crate::testing::Temp::new("edit-changes");
        std::fs::create_dir_all(&*dir).unwrap();
        let file = dir.join("a");
        std::fs::write(&file, "one two").unwrap();
        let mut access = Access { asks_each: false, ..Access::default() };
        Privilege::ALL.into_iter().for_each(|p| access.levels.set(p, Level::Allow));
        let mut t = Tools::later(dir.to_path_buf(), true).with(access);
        let doomed = t.doomed();
        let one = json!({"path": "a", "replace": [{"old": "one"}]});
        let three = json!({"path": "a", "replace": [{"old": "one", "with": "1"}, {"old": "three"}]});
        assert!(!doomed(EDIT, &one, None));
        std::fs::write(&file, "one three").unwrap();
        assert!(!doomed(EDIT, &three, None), "it is there now");
        std::fs::write(&file, "one").unwrap();
        assert!(!doomed(EDIT, &three, None), "as it was read");
        let four = json!({"path": "a", "replace": [{"old": "four"}]});
        assert!(doomed(EDIT, &four, None), "another reply, asked for again");
        // Stopped, and then it would fit: the half that is there never runs.
        std::fs::write(&file, "four").unwrap();
        let done = t.edit(&four, &|_, _| panic!("it asks"));
        assert!(done.files.is_none() && done.summary.contains("Write all of the call again"), "{}", done.summary);
        // Whole, it is checked against the file as it is.
        let whole = json!({"path": "a", "replace": [{"old": "one", "with": "1"}]});
        assert!(t.edit(&whole, &|_, _| panic!("it asks")).summary.contains("isn't in the file"));
    }

    #[test]
    fn line_ends_and_encodings_stay() {
        assert_eq!(change(b"a\r\nb\r\nc", &[("a\nb", "x\ny\nz")], false).unwrap(), b"x\r\ny\r\nz\r\nc");
        assert_eq!(change(b"a\r\nb\r\n", &[("b", "x\ny")], false).unwrap(), b"a\r\nx\r\ny\r\n");
        assert_eq!(change(b"a\nb\n", &[("a\r\nb", "x\r\ny")], false).unwrap(), b"x\ny\n");
        assert_eq!(change(b"a\nb", &[("b", "c")], false).unwrap(), b"a\nc", "no new line at the end");
        assert_eq!(change(b"caf\xe9 one", &[("one", "two")], false).unwrap(), b"caf\xe9 two");
        assert!(change(b"caf\xe9 one", &[("one", "\u{e9}")], false).unwrap_err().contains("isn't UTF-8"));
        assert!(change(b"a\0b", &[("a", "b")], false).unwrap_err().contains("isn't a text file"));
    }

    #[test]
    fn a_call_is_read_before_anything_is_done() {
        let bad = [json!({}), json!({"path": "a"}), json!({"path": "a", "replace": []}), json!({"path": "a", "replace": [{"old": "", "with": "x"}]}), json!({"path": "a", "replace": [{"old": "x"}]}), json!({"path": "a", "text": null}), json!({"path": "a", "text": "x\0"}), json!({"path": "a", "text": "x", "replace": [{"old": "x", "with": "y"}]})];
        assert!(bad.iter().all(|args| read_args(args).is_err()));
        let text = json!({"path": "a", "replace": "[{\"old\": \"x\", \"with\": \"y\"}]"});
        assert!(matches!(read_args(&text), Ok(("a", Change::Replace(e, false))) if e.len() == 1), "a list written as a text");
    }
}
