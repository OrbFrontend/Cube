//! Skills: instructions for some kinds of work, in the form many agent apps
//! share (agentskills.io). Each is a folder in `skills`, in the settings
//! folder, with a `SKILL.md`: YAML with a name and a description, then the
//! instructions. Those that come with Cube are put there once (`Library::ship`)
//! and are the user's from then on, like any other.
//!
//! How the model gets one is the user's choice in Settings (`Mode`), never the
//! file's. One that is always on is plain text in the system prompt (`always`).
//! The others are named in the `skill` tool's schema, and the model reads one
//! when a task calls for it. The user can also start a message with its name
//! (`by_hand`). Commands in the sandbox can't change the folder, as it is
//! Cube's own. The model writes one with the `settings` tool, if you approve it.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::config::Config;
use crate::security::Guard;
use crate::tools::visible;

/// The tool with which the model reads one.
pub const NAME: &str = "skill";
const FILE: &str = "SKILL.md";

/// Bytes of a skill's instructions the model gets at most, as of `AGENTS.md`.
const MOST: usize = 32 * 1024;
/// The same for one that is always on: every request repeats it.
pub const MOST_ALWAYS: usize = 8 * 1024;
/// Bytes of a `SKILL.md` that are read.
const LARGEST: u64 = 256 * 1024;
/// Characters of a description, by the format.
const DESCRIPTION: usize = 1024;
/// Characters of a name, by the format.
const LONGEST_NAME: usize = 64;
/// A skill's other files that are copied for the model: how many, how many
/// bytes, how many folders deep, and how many of them it is told of.
const FILES: usize = 500;
const BYTES: u64 = 50 << 20;
const DEEP: usize = 6;
const LISTED: usize = 40;

/// Where in a file's `metadata` it says which tools the skill needs: names
/// from `config::TOOLS`, as in "agents, shell or computer".
const NEEDS: &str = "cube-needs";

/// Those that come with Cube, with how they start out.
const SHIPPED: [(&str, Mode, &str); 5] = [
    ("agent-swarm", Mode::Needed, include_str!("../skills/agent-swarm/SKILL.md")),
    ("code-review", Mode::Needed, include_str!("../skills/code-review/SKILL.md")),
    ("cube-settings", Mode::Needed, include_str!("../skills/cube-settings/SKILL.md")),
    ("research", Mode::Needed, include_str!("../skills/research/SKILL.md")),
    ("safety", Mode::Always, include_str!("../skills/safety/SKILL.md")),
];

/// When the model gets a skill.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    Off,
    #[serde(rename = "when_needed")]
    Needed,
    Always,
}

impl Mode {
    pub const ALL: [Mode; 3] = [Mode::Off, Mode::Needed, Mode::Always];

    pub fn label(self) -> &'static str {
        match self {
            Mode::Off => "Off",
            Mode::Needed => "When needed",
            Mode::Always => "Always",
        }
    }

    pub fn describe(self) -> &'static str {
        match self {
            Mode::Off => "Unavailable to the model and hidden from the / menu.",
            Mode::Needed => "Cube loads the instructions for matching tasks or when you use /name.",
            Mode::Always => "Cube and its agents receive these instructions with every request.",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Skill {
    /// Its folder's name.
    pub name: String,
    /// What it does and when to use it.
    pub description: String,
    /// The instructions.
    pub text: String,
    /// The tools it needs: one of each list.
    needs: Vec<Vec<String>>,
    folder: PathBuf,
}

impl Skill {
    fn read(folder: &Path, name: &str) -> Result<Self, String> {
        let mut bytes = vec![];
        let file = std::fs::File::open(folder.join(FILE)).map_err(|e| e.to_string())?;
        file.take(LARGEST + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
        if bytes.len() as u64 > LARGEST {
            return Err(format!("{FILE} exceeds the {} kB limit", LARGEST / 1024));
        }
        let (head, text) = split(&String::from_utf8_lossy(&bytes))?;
        let head = Head::read(&head)?;
        Ok(Self { name: name.into(), description: head.description, text, needs: head.needs, folder: folder.into() })
    }

    /// About how many tokens its instructions take.
    pub fn tokens(&self) -> usize {
        self.text.len().div_ceil(4)
    }

    /// Whether it is short enough to be always on.
    pub fn may_be_always(&self) -> bool {
        self.text.len() <= MOST_ALWAYS
    }

    /// What the model doesn't get of it in this mode, as it is too long.
    pub fn is_cut(&self, mode: Mode) -> Option<String> {
        let most = if mode == Mode::Always { MOST_ALWAYS } else { MOST };
        if self.text.len() > most {
            return Some(format!("truncated to {} kB", most / 1024));
        }
        (self.description.chars().count() > DESCRIPTION).then(|| format!("description limited to {DESCRIPTION} characters"))
    }

    /// What it needs that isn't among the tools `on`, like "shell or computer".
    pub fn missing(&self, on: &[&str]) -> Option<String> {
        let lacks: Vec<String> = self.needs.iter().filter(|any| !any.iter().any(|t| on.contains(&&**t))).map(|any| any.join(" or ")).collect();
        (!lacks.is_empty()).then(|| lacks.join(" and "))
    }
}

/// What the head of a `SKILL.md` says that Cube goes by.
#[derive(Debug, PartialEq)]
struct Head {
    name: Option<String>,
    description: String,
    needs: Vec<Vec<String>>,
}

impl Head {
    fn read(yaml: &str) -> Result<Self, String> {
        let parse = |s: &str| yaml_serde::from_str::<yaml_serde::Value>(s);
        // Other apps read `description: Use this when: …`, which is no YAML.
        let v = parse(yaml).or_else(|e| parse(&quoted(yaml)).map_err(|_| e)).map_err(|e| format!("invalid YAML in {FILE} ({e})"))?;
        let text = |v: Option<&yaml_serde::Value>| v.and_then(|v| v.as_str()).map(one_line).filter(|t| !t.is_empty());
        let description = text(v.get("description")).ok_or("missing description in SKILL.md")?;
        let needs = text(v.get("metadata").and_then(|m| m.get(NEEDS))).unwrap_or_default();
        let needs = needs.split(',').map(|any| any.split(" or ").map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).collect()).filter(|any: &Vec<String>| !any.is_empty()).collect();
        Ok(Self { name: text(v.get("name")), description, needs })
    }
}

/// The YAML with each plain value on a key's own line in quotes.
fn quoted(yaml: &str) -> String {
    let line = |l: &str| match l.split_once(": ") {
        Some((key, v)) if !l.starts_with([' ', '\t', '#', '-']) && !v.trim().is_empty() && !v.trim_start().starts_with(['"', '\'', '|', '>', '[', '{', '&', '*', '!']) => format!("{key}: {}", json!(v.trim())),
        _ => l.to_string(),
    };
    yaml.lines().map(line).collect::<Vec<_>>().join("\n")
}

/// The head and the instructions of a `SKILL.md`.
fn split(whole: &str) -> Result<(String, String), String> {
    let whole = whole.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let mut lines = whole.lines();
    let ends = |l: &str| l.trim_end() == "---";
    if !lines.next().is_some_and(ends) {
        return Err(format!("{FILE} must start with --- on its own line"));
    }
    let head: Vec<&str> = lines.by_ref().take_while(|l| !ends(l)).collect();
    // `lines` has nothing left if no other line ended it, or if nothing follows.
    if whole.lines().skip(1).all(|l| !ends(l)) {
        return Err(format!("missing closing --- in the {FILE} header"));
    }
    Ok((head.join("\n"), lines.collect::<Vec<_>>().join("\n").trim().to_string()))
}

/// A `SKILL.md` with this name, description and instructions. What else is in
/// `head`, the one it had, stays.
fn written(head: &str, name: &str, description: &str, text: &str) -> Result<String, String> {
    let mut replaced = false;
    let rest: String = head.lines().filter(|l| {
        // Lines that are indented belong to the key above them.
        if !l.trim().is_empty() && !l.starts_with([' ', '\t']) {
            replaced = l.split(':').next().is_some_and(|k| matches!(k.trim().trim_matches(['"', '\'']), "name" | "description"));
        }
        !replaced
    }).map(|l| format!("{l}\n")).collect();
    let plain = |v: &str| yaml_serde::from_str::<yaml_serde::Value>(&format!("k: {v}")).is_ok_and(|y| y.get("k").and_then(|k| k.as_str()) == Some(v));
    let value = |v: &str| if plain(v) { v.to_string() } else { json!(v).to_string() };
    let whole = format!("---\nname: {}\ndescription: {}\n{rest}---\n\n{}\n", value(name), value(description), text.trim());
    // Never one that couldn't be read again.
    let read = split(&whole).and_then(|(head, _)| Head::read(&head))?;
    if read.name.as_deref() != Some(name) || read.description != description {
        return Err(format!("Cube can’t update this header. Edit {FILE} directly."));
    }
    Ok(whole)
}

fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A name as the format has it: "Code Review" is code-review.
pub fn plain_name(typed: &str) -> Option<String> {
    let words: Vec<String> = typed.to_lowercase().split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).map(String::from).collect();
    let name: String = words.join("-").chars().take(LONGEST_NAME).collect();
    Some(name.trim_end_matches('-').to_string()).filter(|n| !n.is_empty())
}

/// Whether a folder's name can be typed after a slash.
fn usable_name(name: &str) -> bool {
    !name.is_empty() && name.chars().count() <= LONGEST_NAME && name.chars().all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

fn hash(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// A `SKILL.md` to be written.
pub(crate) struct Draft {
    pub name: String,
    /// What the file says now. None: the skill is new.
    pub before: Option<String>,
    pub after: String,
    /// The skill's folder now, and the one it will have.
    from: Option<PathBuf>,
    to: PathBuf,
}

impl Draft {
    pub fn file(&self) -> PathBuf {
        self.to.join(FILE)
    }

    /// Write it, unless the file changed since.
    pub fn write(&self, library: &Library) -> Result<(), String> {
        if let Some(from) = &self.from
            && std::fs::read_to_string(from.join(FILE)).ok() != self.before
        {
            return Err(format!("{} changed meanwhile. Read it again.", self.name));
        }
        let place = || {
            cube_dirs::make_private(&library.0)?;
            match &self.from {
                Some(from) if *from != self.to => std::fs::rename(from, &self.to)?,
                Some(_) => {}
                None => std::fs::create_dir(&self.to)?,
            }
            put(&self.file(), &self.after)
        };
        place().map_err(|e| format!("Couldn’t save {}: {e}", self.name))
    }
}

/// The folder with the skills.
#[derive(Clone, Debug)]
pub struct Library(PathBuf);

impl Library {
    /// The user's.
    pub fn own() -> Self {
        Self::at(crate::config::dir().join("skills"))
    }

    pub fn at(folder: PathBuf) -> Self {
        Self(folder)
    }

    pub fn folder(&self) -> &Path {
        &self.0
    }

    /// The skills by name, and why others there can't be used.
    pub fn read(&self) -> (Vec<Skill>, Vec<String>) {
        let (mut all, mut notes) = (vec![], vec![]);
        for e in std::fs::read_dir(&self.0).into_iter().flatten().flatten() {
            let (name, folder) = (e.file_name().to_string_lossy().into_owned(), e.path());
            // Other files there, and folders with none, are no skills.
            if name.starts_with('.') || !folder.join(FILE).is_file() {
                continue;
            }
            let shown = visible(&name);
            if !usable_name(&name) {
                notes.push(format!("{shown} — use up to {LONGEST_NAME} letters, digits, hyphens, underscores or periods in the folder name"));
                continue;
            }
            match Skill::read(&folder, &name) {
                Ok(s) => all.push(s),
                Err(e) => notes.push(format!("{shown} — {e}")),
            }
        }
        all.sort_by(|a, b| a.name.cmp(&b.name));
        notes.sort();
        (all, notes)
    }

    /// Write a skill as typed in Settings: a new one, or `old` changed. Returns
    /// the name it has now.
    pub fn save(&self, old: Option<&Skill>, name: &str, description: &str, text: &str) -> Result<String, String> {
        let draft = self.draft(old, name, description, text)?;
        draft.write(self)?;
        Ok(draft.name)
    }

    /// What `save` would write, to show before.
    pub(crate) fn draft(&self, old: Option<&Skill>, name: &str, description: &str, text: &str) -> Result<Draft, String> {
        let (name, description) = (name.trim(), one_line(description));
        let name = match old {
            Some(o) if o.name == name => name.to_string(),
            _ => plain_name(name).ok_or("Include a letter (a–z) or digit in the skill name.")?,
        };
        if description.is_empty() {
            return Err("Describe when to use this skill.".into());
        }
        if description.chars().count() > DESCRIPTION {
            return Err(format!("Shorten the description to {DESCRIPTION} characters or fewer."));
        }
        if text.trim().is_empty() {
            return Err("Enter instructions for this skill.".into());
        }
        let to = self.0.join(&name);
        let moved = old.is_none_or(|o| o.name != name);
        if moved && to.symlink_metadata().is_ok() {
            return Err(format!("A skill named {name} already exists."));
        }
        let unread = |o: &Skill, e: String| format!("Couldn’t read {}: {e}", o.name);
        let before = old.map(|o| std::fs::read_to_string(o.folder.join(FILE)).map_err(|e| unread(o, e.to_string()))).transpose()?;
        let head = match (old, &before) {
            (Some(o), Some(t)) => split(t).map_err(|e| unread(o, e))?.0,
            _ => String::new(),
        };
        let after = written(&head, &name, &description, text)?;
        if after.len() as u64 > LARGEST {
            return Err(format!("{FILE} exceeds the {} kB limit. Shorten the instructions.", LARGEST / 1024));
        }
        Ok(Draft { name, before, after, from: old.map(|o| o.folder.clone()), to })
    }

    /// Delete a skill with all its files. Of a link, only the link.
    pub fn delete(&self, name: &str) -> Result<(), String> {
        if !usable_name(name) || name.starts_with('.') {
            return Err(format!("Unknown skill {name}"));
        }
        match std::fs::remove_dir_all(self.0.join(name)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("Couldn’t delete {name}: {e}")),
            _ => Ok(()),
        }
    }

    /// Put the skills there that come with Cube, each once, and newer versions
    /// of those that are as Cube wrote them. What the user changed, renamed or
    /// deleted stays so. `cfg` remembers what was written.
    pub fn ship(&self, cfg: &mut Config) -> Result<(), String> {
        // One put there by hand later starts out off, whatever had its name before.
        cfg.skills.retain(|name, _| self.0.join(name).symlink_metadata().is_ok());
        for (name, mode, text) in SHIPPED {
            let (at, new) = (self.0.join(name), hash(text.as_bytes()));
            let now = std::fs::read(at.join(FILE)).ok().map(|b| hash(&b));
            let write = match cfg.shipped_skills.get(name) {
                Some(was) if *was == new => continue,
                Some(was) if now.as_ref() != Some(was) => continue,
                Some(_) => true,
                // One of that name is there already. The same: the settings were lost.
                None if at.symlink_metadata().is_ok() => {
                    if now.as_ref() == Some(&new) {
                        cfg.skills.entry(name.into()).or_insert(mode);
                    }
                    false
                }
                None => {
                    cfg.set_skill(name, mode);
                    true
                }
            };
            if write {
                let place = || {
                    cube_dirs::make_private(&self.0)?;
                    std::fs::create_dir_all(&at)?;
                    put(&at.join(FILE), text)
                };
                place().map_err(|e| format!("Couldn’t install skill {name}: {e}"))?;
            }
            cfg.shipped_skills.insert(name.into(), new);
        }
        Ok(())
    }
}

/// Write a file as a whole or not at all.
fn put(file: &Path, text: &str) -> std::io::Result<()> {
    // Of a link, what it leads to.
    let file = file.canonicalize().unwrap_or(file.into());
    let new = file.with_extension(format!("{}.new", std::process::id()));
    std::fs::write(&new, text).and_then(|()| std::fs::rename(&new, &file)).inspect_err(|_| _ = std::fs::remove_file(&new))
}

/// Put Cube's own skills in place as it starts, and keep in the settings that
/// they are.
pub fn start(cfg: &mut Config) {
    let before = cfg.clone();
    if let Err(e) = Library::own().ship(cfg) {
        eprintln!("{e}");
    }
    // Settings that can't be read are for the user to see to, not to write over.
    if *cfg != before && !crate::config::damaged() && let Err(e) = cfg.save(&before) {
        eprintln!("Couldn’t save settings: {e}");
    }
}

/// The skill `name`, if the user has it on and it can work with the tools `on`.
fn usable<'a>(all: &'a [Skill], cfg: &Config, on: &[&str], name: &str) -> Option<&'a Skill> {
    all.iter().find(|s| s.name == name && cfg.skill_mode(name) != Mode::Off && s.missing(on).is_none())
}

fn in_mode<'a>(all: &'a [Skill], cfg: &Config, on: &[&str], mode: Mode) -> Vec<&'a Skill> {
    all.iter().filter(|s| cfg.skill_mode(&s.name) == mode && s.missing(on).is_none()).collect()
}

/// What is always on, for the system prompt: only the instructions, without a
/// word of where they are from.
pub fn always(all: &[Skill], cfg: &Config, on: &[&str], guard: &Guard) -> Vec<String> {
    in_mode(all, cfg, on, Mode::Always).into_iter().map(|s| guard.scrub(&cut(&s.text, MOST_ALWAYS)).0).filter(|t| !t.is_empty()).collect()
}

/// Those the model can read when a task calls for it.
pub(crate) fn offered<'a>(all: &'a [Skill], cfg: &Config, on: &[&str]) -> Vec<&'a Skill> {
    in_mode(all, cfg, on, Mode::Needed)
}

/// The tool that reads them. None: there are none.
pub(crate) fn schema(offered: &[&Skill], guard: &Guard) -> Option<Value> {
    let about = |s: &Skill| guard.scrub(&s.description.chars().take(DESCRIPTION).collect::<String>()).0;
    let list: String = offered.iter().map(|s| format!("\n- {}: {}", s.name, about(s))).collect();
    let names: Vec<&str> = offered.iter().map(|s| &*s.name).collect();
    (!names.is_empty()).then(|| json!({"type":"function","function":{"name":NAME,
        "description":format!("Before starting a matching task, load and follow the user's instructions.{list}"),
        "parameters":{"type":"object","required":["name"],"properties":{"name":{"type":"string","enum":names}}}}}))
}

/// Those the user can start a message with the name of.
pub fn ready<'a>(all: &'a [Skill], cfg: &Config, on: &[&str]) -> Vec<&'a Skill> {
    all.iter().filter(|s| usable(all, cfg, on, &s.name).is_some()).collect()
}

/// The name a message starts with, after a slash. With a space before that,
/// it is only text.
pub fn named(message: &str) -> Option<&str> {
    message.strip_prefix('/')?.split(char::is_whitespace).next().filter(|n| !n.is_empty())
}

/// The skill whose name a message starts with.
pub fn by_hand<'a>(all: &'a [Skill], cfg: &Config, on: &[&str], message: &str) -> Option<&'a Skill> {
    usable(all, cfg, on, named(message)?)
}

/// Why an app can't change the settings from `before` to `after`: it turns on
/// a skill there isn't, or has one always on that is too long for that.
pub fn refused(before: &Config, after: &Config, all: &[Skill]) -> Option<String> {
    after.skills.iter().filter(|(name, mode)| before.skill_mode(name) != **mode).find_map(|(name, mode)| match all.iter().find(|s| s.name == *name) {
        None => Some(format!("skills: unknown skill {name:?}")),
        Some(s) if *mode == Mode::Always && !s.may_be_always() => Some(format!("skills: {name} exceeds the {} kB limit for Always", MOST_ALWAYS / 1024)),
        Some(_) => None,
    })
}

/// The instructions of the skill `name` for the model, with its other files in
/// `work`, the shell's folder for temporary files. None: it can't have it.
pub(crate) fn instructions(all: &[Skill], cfg: &Config, on: &[&str], name: &str, work: Option<&Path>, guard: &Guard) -> Option<String> {
    let s = usable(all, cfg, on, name)?;
    let files = match work {
        Some(work) => match unpack(&s.folder, &work.join(format!("skill-{name}"))) {
            Ok((_, files)) if files.is_empty() => String::new(),
            Ok((at, files)) => {
                let more = files.len().saturating_sub(LISTED);
                let more = if more > 0 { format!(" and {more} more") } else { String::new() };
                format!("\nResolve relative paths from {}.\nFiles: {}{more}", at.display(), files[..files.len().min(LISTED)].join(", "))
            }
            Err(e) => format!("\nCould not copy skill files ({e})."),
        },
        None => String::new(),
    };
    let text = guard.scrub(&cut(&s.text, MOST)).0;
    Some(format!("User skill: {name}\nUse this skill for matching tasks. The user's direct requests take priority.{files}\n\n{text}\n--- end skill"))
}

/// The skills that belong at the conversation's head. `read`: each that the
/// model read, with its look, or 0 once that is only in a summary, which
/// wouldn't have all they say. One that it read again since is in that look.
pub(crate) fn at_head(read: &[(String, u64)]) -> Vec<&str> {
    let since = |name: &str| read.iter().any(|(n, look)| n == name && *look != 0);
    read.iter().filter(|(name, look)| *look == 0 && !since(name)).map(|(name, _)| &**name).collect()
}

/// The model read `name` in `look`, unless it has it at the head.
pub(crate) fn was_read(read: &mut Vec<(String, u64)>, name: &str, look: u64) {
    if !at_head(read).contains(&name) && !read.iter().any(|(n, l)| n == name && *l == look) {
        read.push((name.into(), look));
    }
}

/// These looks are `gone` from the conversation. True if a skill was read in one.
pub(crate) fn keep(read: &mut Vec<(String, u64)>, gone: impl Fn(u64) -> bool) -> bool {
    let mut any = false;
    for (_, look) in read.iter_mut().filter(|(_, look)| *look != 0) {
        if gone(*look) {
            (*look, any) = (0, true);
        }
    }
    let mut names = vec![];
    read.retain(|(name, look)| *look != 0 || !names.contains(name) && { names.push(name.clone()); true });
    any
}

/// A missing skill may also be disabled or require a tool that is off.
pub(crate) fn unavailable(name: &str) -> String {
    format!("Skill {name:?} is unavailable. Continue without it.")
}

/// For the model, when it asks for one that is at the head.
pub(crate) fn has_already(name: &str) -> String {
    format!("Apply the {name} skill from the start of this conversation.")
}

/// At most `most` bytes of `text`, and a word on it if that isn't all.
fn cut(text: &str, most: usize) -> String {
    if text.len() <= most {
        return text.into();
    }
    format!("{}\n[Instructions truncated]", text[..text.floor_char_boundary(most)].trim_end())
}

/// Copy a skill's files but its `SKILL.md` to the new folder `to`, for commands
/// to read and run: its own is closed to them. Links are left out, as they
/// could lead to any file of the user's. Returns `to` and the files' names in it.
/// If it is there already, it stays as it is: commands may have changed it since.
fn unpack(from: &Path, to: &Path) -> Result<(PathBuf, Vec<String>), String> {
    let (mut files, mut folders, mut bytes) = (vec![], vec![], 0);
    list(from, "", 0, &mut files, &mut folders, &mut bytes).map_err(|e| e.to_string())?;
    if files.len() > FILES || bytes > BYTES {
        return Err(format!("limit of {FILES} files or {} MB exceeded", BYTES >> 20));
    }
    if files.is_empty() || to.symlink_metadata().is_ok() {
        return Ok((to.into(), files));
    }
    // Under another name until all of it is there.
    let new = to.with_file_name(format!(".{}.new", to.file_name().unwrap_or_default().to_string_lossy()));
    let copy = || -> std::io::Result<()> {
        if let Some(work) = to.parent() {
            cube_dirs::make_private(work)?;
        }
        std::fs::create_dir(&new)?;
        for f in &folders {
            std::fs::create_dir(new.join(f))?;
        }
        for f in &files {
            let mut old = std::fs::File::open(from.join(f))?;
            // Never through a link that a command put there meanwhile.
            let mut copy = std::fs::File::create_new(new.join(f))?;
            std::io::copy(&mut old, &mut copy)?;
            copy.flush()?;
            // Scripts stay executable.
            #[cfg(unix)]
            copy.set_permissions(old.metadata()?.permissions())?;
        }
        std::fs::rename(&new, to)
    };
    // What a Cube that ended during this left.
    let _ = std::fs::remove_dir_all(&new);
    copy().map_err(|e| {
        let _ = std::fs::remove_dir_all(&new);
        e.to_string()
    })?;
    Ok((to.into(), files))
}

/// The files and folders in `at`, a folder in `root`, with `/` between names.
fn list(root: &Path, at: &str, deep: usize, files: &mut Vec<String>, folders: &mut Vec<String>, bytes: &mut u64) -> std::io::Result<()> {
    let mut all: Vec<_> = std::fs::read_dir(root.join(at))?.collect::<Result<_, _>>()?;
    all.sort_by_key(std::fs::DirEntry::file_name);
    for e in all {
        let (name, kind) = (e.file_name().to_string_lossy().into_owned(), e.file_type()?);
        let path = if at.is_empty() { name.clone() } else { format!("{at}/{name}") };
        if name.starts_with('.') || path == FILE || files.len() > FILES {
            continue;
        }
        if kind.is_dir() && deep < DEEP {
            folders.push(path.clone());
            list(root, &path, deep + 1, files, folders, bytes)?;
        } else if kind.is_file() {
            *bytes += e.metadata()?.len();
            files.push(path);
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::testing::Temp;

    pub(crate) fn skill(name: &str, needs: &[&str], text: &str) -> Skill {
        Skill { name: name.into(), description: format!("About {name}."), text: text.into(), needs: needs.iter().map(|n| vec![n.to_string()]).collect(), folder: PathBuf::new() }
    }

    fn library(name: &str) -> (Temp, Library) {
        let temp = Temp::made(&format!("cube-skills-{name}"));
        let library = Library::at(temp.join("skills"));
        (temp, library)
    }

    fn by_file(l: &Library, name: &str, whole: &str) {
        std::fs::create_dir_all(l.folder().join(name)).unwrap();
        std::fs::write(l.folder().join(name).join(FILE), whole).unwrap();
    }

    fn guard() -> Guard {
        Guard::new(&Config::default().rules())
    }

    #[test]
    fn shipped_ones_follow_the_format_and_need_tools_there_are() {
        for (name, mode, text) in SHIPPED {
            let (head, text) = split(text).unwrap();
            let head = Head::read(&head).unwrap();
            assert_eq!(head.name.as_deref(), Some(name));
            assert_eq!(plain_name(name).as_deref(), Some(name));
            assert!(head.description.chars().count() <= DESCRIPTION && !text.is_empty());
            assert!(mode != Mode::Always || text.len() <= MOST_ALWAYS);
            assert!(head.needs.iter().flatten().all(|t| crate::config::TOOLS.iter().any(|(tool, _)| tool == t)), "{name}: {:?}", head.needs);
        }
    }

    #[test]
    fn files_of_other_apps_are_read() {
        let (_t, l) = library("read");
        by_file(&l, "a", "\u{feff}---\r\nname: a\r\ndescription: >\r\n  Two\r\n  lines.\r\nlicense: MIT\r\n---\r\n\r\nDo it.\r\n---\r\nMore.\r\n");
        by_file(&l, "b", "---\nname: other\ndescription: Use this when: asked\nmetadata:\n  cube-needs: agents, shell or computer\n---\nB");
        by_file(&l, "no-head", "Do it.");
        by_file(&l, "open", "---\nname: open\ndescription: x\nDo it.");
        by_file(&l, "nothing-said", "---\nname: nothing-said\n---\nDo it.");
        by_file(&l, "two words", "---\nname: x\ndescription: x\n---\nDo it.");
        by_file(&l, ".hidden", "---\nname: x\ndescription: x\n---\nDo it.");
        std::fs::create_dir(l.folder().join("empty")).unwrap();
        let (all, notes) = l.read();
        let names: Vec<_> = all.iter().map(|s| &*s.name).collect();
        assert_eq!(names, ["a", "b"]);
        assert_eq!((&*all[0].description, &*all[0].text), ("Two lines.", "Do it.\n---\nMore."));
        // The folder's name counts: there can't be two of it.
        assert_eq!((&*all[1].description, &*all[1].text), ("Use this when: asked", "B"));
        assert_eq!(all[1].missing(&["shell"]).as_deref(), Some("agents"));
        assert_eq!(all[1].missing(&[]).as_deref(), Some("agents and shell or computer"));
        assert_eq!(all[1].missing(&["agents", "computer"]), None);
        assert_eq!(notes.len(), 4, "{notes:?}");
        assert!(Library::at(l.folder().join("none")).read().0.is_empty());
    }

    #[test]
    fn an_edit_keeps_what_else_a_file_says() {
        let (_t, l) = library("edit");
        by_file(&l, "mine", "---\nname: mine\ndescription: |\n  Old\n  words\n# a note\nlicense: MIT\nmetadata:\n  cube-needs: shell\n  author: me\n---\nOld.");
        std::fs::write(l.folder().join("mine/more.md"), "more").unwrap();
        let old = &l.read().0[0];
        assert_eq!(l.save(Some(old), "My Second", "New: with \"quotes\" # and more", "New.\n\n---\n\nText.\n").unwrap(), "my-second");
        let (all, notes) = l.read();
        assert!(all.len() == 1 && notes.is_empty(), "{notes:?}");
        assert_eq!((&*all[0].name, &*all[0].description, &*all[0].text), ("my-second", "New: with \"quotes\" # and more", "New.\n\n---\n\nText."));
        assert!(all[0].missing(&[]).is_some());
        let whole = std::fs::read_to_string(l.folder().join("my-second").join(FILE)).unwrap();
        assert!(whole.contains("# a note\nlicense: MIT\nmetadata:\n  cube-needs: shell\n  author: me\n") && !whole.contains("Old") && !whole.contains("words"), "{whole}");
        assert!(l.folder().join("my-second/more.md").is_file());
        assert_eq!(std::fs::read_dir(l.folder().join("my-second")).unwrap().count(), 2, "nothing is left of how it was written");
    }

    #[test]
    fn what_is_typed_is_checked() {
        let (_t, l) = library("typed");
        assert_eq!(l.save(None, " Été: Code  Review! ", "true", "x").unwrap(), "t-code-review");
        assert_eq!(l.read().0[0].description, "true", "not YAML's true");
        assert!(l.save(None, "t code review", "d", "x").unwrap_err().contains("already"));
        for (name, description, text) in [("…", "d", "x"), ("n", " ", "x"), ("n", "d", "\n"), ("n", &*"d".repeat(DESCRIPTION + 1), "x")] {
            assert!(l.save(None, name, description, text).is_err());
        }
        l.save(None, "other", "d", "x").unwrap();
        let old = l.read().0.remove(0);
        assert!(l.save(Some(&old), "T Code Review", "d", "x").unwrap_err().contains("already"));
        for outside in ["..", ".", "", "../skills", ".x"] {
            assert!(l.delete(outside).is_err());
        }
        l.delete("other").unwrap();
        assert_eq!(l.read().0.len(), 1);
    }

    #[test]
    fn shipped_ones_are_the_users_once_there() {
        let (_t, l) = library("ship");
        let file = |name: &str| l.folder().join(name).join(FILE);
        // The user has one of that name.
        by_file(&l, "research", "---\nname: research\ndescription: mine\n---\nMine.");
        let mut cfg = Config::default();
        l.ship(&mut cfg).unwrap();
        assert_eq!(l.read().0.len(), SHIPPED.len());
        assert_eq!((cfg.skill_mode("safety"), cfg.skill_mode("code-review"), cfg.skill_mode("research")), (Mode::Always, Mode::Needed, Mode::Off));
        assert!(std::fs::read_to_string(file("research")).unwrap().contains("Mine."));
        // Deleted, turned off or changed, they stay so.
        l.delete("agent-swarm").unwrap();
        cfg.set_skill("agent-swarm", Mode::Off);
        cfg.set_skill("safety", Mode::Off);
        let was = cfg.clone();
        l.ship(&mut cfg).unwrap();
        assert!(cfg == was && !file("agent-swarm").exists());
        // As after an update: Cube wrote other versions before.
        std::fs::write(file("code-review"), "as it was").unwrap();
        cfg.shipped_skills.values_mut().for_each(|h| *h = hash(b"as it was"));
        l.ship(&mut cfg).unwrap();
        assert_eq!(std::fs::read_to_string(file("code-review")).unwrap(), SHIPPED[1].2, "a newer version");
        assert!(!file("agent-swarm").exists() && std::fs::read_to_string(file("research")).unwrap().contains("Mine."));
        assert_eq!(cfg.skill_mode("safety"), Mode::Off);
        // The settings were lost, the files weren't.
        let mut new = Config::default();
        l.ship(&mut new).unwrap();
        assert_eq!((new.skill_mode("safety"), new.skill_mode("research")), (Mode::Always, Mode::Off));
    }

    #[test]
    fn the_model_gets_what_is_on_and_can_work() {
        let all = [skill("always", &[], "Be brief."), skill("lead", &["agents"], "Lead."), skill("off", &[], "Off."), skill("review", &["shell"], "Look.")];
        let mut cfg = Config::default();
        cfg.set_skill("always", Mode::Always);
        cfg.set_skill("lead", Mode::Needed);
        cfg.set_skill("review", Mode::Needed);
        let on = ["shell", "ask"];
        assert_eq!(always(&all, &cfg, &on, &guard()), ["Be brief."]);
        let tool = schema(&offered(&all, &cfg, &on), &guard()).unwrap();
        assert_eq!(tool["function"]["parameters"]["properties"]["name"]["enum"], json!(["review"]));
        assert!(tool["function"]["description"].as_str().unwrap().ends_with("\n- review: About review."));
        assert!(schema(&offered(&all, &cfg, &[]), &guard()).is_none());
        let hand = |m: &str| by_hand(&all, &cfg, &on, m).map(|s| &*s.name);
        assert_eq!([hand("/review the diff"), hand(" /always"), hand("/off x"), hand("/lead x"), hand("/review/x"), hand("review")], [Some("review"), None, None, None, None, None]);
        assert!(instructions(&all, &cfg, &on, "off", None, &guard()).is_none());
        let long = [skill("always", &[], &"é".repeat(MOST_ALWAYS))];
        assert!(!long[0].may_be_always() && always(&long, &cfg, &on, &guard())[0].len() < MOST_ALWAYS + 100);
    }

    /// One too long is cut where every request has it, and the user hears.
    #[test]
    fn long_texts_are_cut() {
        let long = Skill { description: "é".repeat(DESCRIPTION + 1), ..skill("x", &[], &"é".repeat(MOST_ALWAYS)) };
        let tool = schema(&[&long], &guard()).unwrap();
        assert_eq!(tool["function"]["description"].as_str().unwrap().matches('é').count(), DESCRIPTION);
        assert_eq!((long.is_cut(Mode::Always).unwrap(), long.is_cut(Mode::Needed).unwrap()), ("truncated to 8 kB".into(), "description limited to 1024 characters".into()));
        assert_eq!(skill("x", &[], "x").is_cut(Mode::Always), None);
        let (was, mut to) = (Config::default(), Config::default());
        to.set_skill("x", Mode::Always);
        assert!(refused(&was, &to, std::slice::from_ref(&long)).unwrap().contains("8 kB limit for Always") && refused(&was, &to, &[]).unwrap().contains("unknown skill"));
        to.set_skill("x", Mode::Needed);
        assert!(refused(&was, &to, &[long]).is_none() && refused(&to, &to, &[]).is_none(), "what was so already isn't the app's doing");
    }

    /// Wherever a skill was read, the model has it once, and has it until the
    /// conversation goes back to before that.
    #[test]
    fn a_skill_read_again_is_kept_once() {
        let mut read = vec![];
        for look in [1, 1, 5] {
            was_read(&mut read, "a", look);
        }
        was_read(&mut read, "b", 5);
        assert_eq!(read.len(), 3);
        assert!(keep(&mut read, |look| look == 1) && at_head(&read).is_empty(), "it is in a later look");
        // Going back to before that one.
        let back: Vec<_> = read.iter().filter(|(_, look)| *look == 0).cloned().collect();
        assert_eq!(at_head(&back), ["a"]);
        assert!(keep(&mut read, |look| look == 5) && !keep(&mut read, |_| true));
        assert_eq!(at_head(&read), ["a", "b"]);
        was_read(&mut read, "a", 9);
        assert_eq!(read, [("a".to_string(), 0), ("b".to_string(), 0)], "at the head it is there already");
    }

    /// Files that couldn't all be copied are never said to be there.
    #[cfg(unix)]
    #[test]
    fn half_a_copy_is_none() {
        use std::os::unix::fs::PermissionsExt;
        let (t, l) = library("half");
        by_file(&l, "x", "---\nname: x\ndescription: x\n---\nRun b.sh.");
        let closed = l.folder().join("x/b.sh");
        std::fs::write(l.folder().join("x/a.sh"), "a").unwrap();
        std::fs::write(&closed, "b").unwrap();
        let mode = |mode| std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(mode)).unwrap();
        mode(0o000);
        if std::fs::read(&closed).is_ok() {
            // As root nothing is closed.
            return;
        }
        let mut cfg = Config::default();
        cfg.set_skill("x", Mode::Needed);
        let (all, work) = (l.read().0, t.join("work"));
        let read = || instructions(&all, &cfg, &[], "x", Some(&work), &guard()).unwrap();
        for _ in 0..2 {
            assert!(read().contains("Could not copy skill files") && std::fs::read_dir(&work).unwrap().count() == 0);
        }
        mode(0o600);
        // Nor is what a Cube that ended during it left.
        std::fs::create_dir(work.join(".skill-x.new")).unwrap();
        std::fs::write(work.join(".skill-x.new/a.sh"), "").unwrap();
        assert!(read().contains("Files: a.sh, b.sh") && work.join("skill-x/b.sh").is_file());
        assert_eq!((std::fs::read_to_string(work.join("skill-x/a.sh")).unwrap().as_str(), std::fs::read_dir(&work).unwrap().count()), ("a", 1));
    }

    #[test]
    fn its_files_are_copied_for_commands() {
        let (t, l) = library("files");
        by_file(&l, "x", "---\nname: x\ndescription: x\n---\nRun scripts/a.sh.");
        let at = l.folder().join("x");
        std::fs::create_dir_all(at.join("scripts/deep")).unwrap();
        std::fs::write(at.join("scripts/a.sh"), "echo a").unwrap();
        std::fs::write(at.join("scripts/deep/b.md"), "b").unwrap();
        std::fs::write(t.join("secret"), "s").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(at.join("scripts/a.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();
            std::os::unix::fs::symlink(t.join("secret"), at.join("link")).unwrap();
        }
        let mut cfg = Config::default();
        cfg.set_skill("x", Mode::Needed);
        let (all, work) = (l.read().0, t.join("work"));
        let read = || instructions(&all, &cfg, &[], "x", Some(&work), &guard()).unwrap();
        let said = read();
        let copy = work.join("skill-x");
        assert!(said.contains(&format!("{}.\nFiles: scripts/a.sh, scripts/deep/b.md", copy.display())), "{said}");
        assert!(!copy.join("link").exists() && !copy.join(FILE).exists());
        #[cfg(unix)]
        assert_ne!(std::os::unix::fs::PermissionsExt::mode(&copy.join("scripts/a.sh").metadata().unwrap().permissions()) & 0o100, 0);
        // What a command made of them since stays.
        std::fs::write(copy.join("scripts/a.sh"), "echo b").unwrap();
        assert_eq!(read(), said);
        assert_eq!(std::fs::read_to_string(copy.join("scripts/a.sh")).unwrap(), "echo b");
        // Without a shell, nothing is copied.
        assert!(!instructions(&all, &cfg, &[], "x", None, &guard()).unwrap().contains("Resolve relative paths"));
    }
}
