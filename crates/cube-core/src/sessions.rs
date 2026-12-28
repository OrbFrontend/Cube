//! Sessions on disk: a conversation goes on after Cube quits or crashes,
//! and older ones can be opened again.
//!
//! ```text
//! sessions/<id>/
//!   meta.json      title, times, model, provider session id
//!   context.jsonl  what the model needs: a checkpoint, then the changes since
//!   history.jsonl  what you saw: activity entries, only ever added to
//!   images/        what you pasted and the model opened, by its number in the session
//!   lock           held while a Cube has the session open
//!   take           there while another Cube asks for it
//!   running        the shell command that runs in it, while one does
//!   draft          what you wrote and hadn't sent as Cube closed
//!   work/          for the shell's temporary files, made by its first command
//!   agents/<n>/    a background agent (`subagent`): its own meta.json,
//!                  context.jsonl, history.jsonl and work/
//!   work-private/  what commands have as /tmp and in hidden folders of home
//!                  (on a Mac in your temporary folder: `access::private`)
//! ```
//!
//! `context.jsonl` is replaced by a new checkpoint after each compaction and
//! whenever the changes outgrow it, so its size stays bounded by the model's
//! context. Every line has a version and the time in ms. A last line cut
//! short by a crash is dropped. A damaged one elsewhere ends the loading
//! there, and the file is kept as it was beside the new one.
//!
//! Going back to before a message (`Store::fork`) makes a session of its own,
//! with the conversation, the history and the images up to there. The one it
//! came from stays as it was, and has the `work/` files both speak of.
//!
//! One Cube at a time has a session. Another that is to open it makes `take`
//! and waits for the lock (`Store::take`). The one that has it looks for that
//! file (`Store::asked_for`), saves everything and goes on in a new session.
//! It removes the file instead if it isn't saving the session: what is only in
//! its memory can't move.
//!
//! An agent's folder is all there is of it on disk: an older Cube takes no
//! notice of it. The session's lock covers its agents (`AgentStore`).
//!
//! No screenshots or listings are saved, in debug mode either. Saving never
//! stops a run: after a failure the session goes on in memory (`trouble`).

use std::fs::{self, File, TryLockError};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use cube_llm::Ttl;
use cube_llm::transcript::Transcript;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::ambient::{Entry, Kind, LOG_KEPT};
use crate::clock;
use crate::diff::Edits;
use crate::config::{Locked, Said, create_private, lock_file};
use crate::images::{Pasted, marker};
use crate::subagent::Status;

/// The version of these files. A Cube opens no newer one. 2 is 1 as builds
/// from source wrote it for a while. 3 has replies in words alone, without a call. 4 has
/// replies of several calls.
const VERSION: u64 = 4;
const CONTEXT: &str = "context.jsonl";
const HISTORY: &str = "history.jsonl";
const IMAGES: &str = "images";
const LOCK: &str = "lock";
const TAKE: &str = "take";
const DRAFT: &str = "draft";
const RUNNING: &str = "running";
const WORK: &str = "work";
const AGENTS: &str = "agents";
const META: &str = "meta.json";
/// Why a session can't be opened, renamed or deleted while another Cube has it.
pub(crate) const HELD: &str = "another Cube has it open";
/// How long the Cube that has a session gets to let it go: it may be in the
/// middle of a step, or stopping a command.
const TAKE_WITHIN: Duration = Duration::from_secs(15);
/// The changes may grow to this many bytes, or twice their checkpoint, before
/// a new checkpoint replaces them.
const CHANGES: u64 = 1 << 20;
/// After the title of a session that goes on from before a message in another.
const REWOUND: &str = " (rewound)";
/// The same, as titles saved by an older Cube have it.
const REWOUND_BEFORE: &str = " · rewound";
/// The longest title, in characters.
const TITLE: usize = 80;
/// Files counted in a session's folder at most.
const COUNTED: usize = 20_000;

/// Where sessions are kept.
pub fn root() -> PathBuf {
    crate::config::dir().join("sessions")
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Meta {
    v: u64,
    title: String,
    created: u64,
    used: u64,
    model: String,
    /// The id the provider knows the session by (`Client::session`).
    route: String,
}

/// What the engine keeps besides the transcript. Times are ms since 1970.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct State {
    /// What the user said in looks no longer kept.
    pub earlier: Said,
    /// What the user said in looks still kept, by look id.
    pub heard: Vec<(u64, String, String)>,
    /// What no look has read.
    pub unread: Vec<(u64, String)>,
    /// And what the engine hadn't taken in yet: `Store` keeps this one.
    pub sent: Vec<(u64, String)>,
    /// Images for the next look, besides those `unread` mentions.
    pub images: Vec<u32>,
    pub wake: Option<Wake>,
    /// Where the next shell command starts.
    pub folder: Option<String>,
    /// Why the conversation stopped until you write (`State::Ended`).
    pub ended: Option<String>,
    /// A shell command that goes on while the model does something else: when
    /// it started, as the model knows it.
    pub job: Option<String>,
    /// When Cube closed, until the model has been told.
    pub closed: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Wake {
    pub due: u64,
    pub check: String,
}

/// A session read back.
pub(crate) struct Loaded {
    pub transcript: Transcript,
    /// `sent` is empty: it follows `unread`.
    pub state: State,
    /// The newest activity, marked as restored.
    pub log: Vec<Entry>,
    /// When something was last saved.
    pub last: u64,
    /// What couldn't be read, to tell the user.
    pub damaged: Option<String>,
}

/// A session in the list.
#[derive(Clone, Debug)]
pub struct Listed {
    pub id: String,
    pub title: String,
    /// ms since 1970.
    pub used: u64,
    pub bytes: u64,
    /// How many files its shell commands and its agents' left (`works`).
    pub files: usize,
    /// A Cube has it open, this one or another.
    pub held: bool,
}

fn ids(root: &Path) -> Vec<(String, u64)> {
    let dirs = fs::read_dir(root).into_iter().flatten().flatten();
    let mut all: Vec<(String, u64)> = dirs
        .filter_map(|e| {
            let id = e.file_name().into_string().ok().filter(|id| valid(id))?;
            let dir = e.path();
            // Renaming a session writes only its meta.json: that isn't using it.
            let saved = [CONTEXT, META].iter().find_map(|f| fs::metadata(dir.join(f)).ok()?.modified().ok()).map(clock::ms_of)?;
            Some((id, saved))
        })
        .collect();
    all.sort_by(|a, b| (b.1, &b.0).cmp(&(a.1, &a.0)));
    all
}

/// `bytes` as you read it: 340 B, 12 KB, 3.4 MB.
pub fn size(bytes: u64) -> String {
    match bytes {
        0..1_000 => format!("{bytes} B"),
        1_000..1_000_000 => format!("{} KB", bytes / 1_000),
        1_000_000..1_000_000_000 => format!("{:.1} MB", bytes as f64 / 1e6),
        _ => format!("{:.1} GB", bytes as f64 / 1e9),
    }
}

/// The sessions in `root`, last used first.
pub fn list(root: &Path) -> Vec<Listed> {
    let ids = ids(root).into_iter();
    ids.map(|(id, saved)| {
        let dir = root.join(&id);
        let meta = read_meta(&dir);
        let files = works(&dir).iter().map(|(_, d)| measure(d).0).sum();
        Listed { title: meta.title, used: meta.used.max(saved), bytes: measure(&dir).1, files, held: held(&dir), id }
    })
    .collect()
}

/// The session used last.
pub(crate) fn last(root: &Path) -> Option<String> {
    ids(root).into_iter().next().map(|(id, _)| id)
}

/// The folders its shell commands and its agents' left files in, each with
/// the name it gets among those kept. The session's own comes first.
fn works(dir: &Path) -> Vec<(String, PathBuf)> {
    // Their `/tmp` is a folder of its own (`access::private`).
    let both = |name: String, d: PathBuf| {
        let work = d.join(WORK);
        let tmp = crate::access::private(&work).join("tmp");
        [(name.clone(), work), (if name.is_empty() { "tmp".into() } else { format!("{name}-tmp") }, tmp)]
    };
    let agents = numbered(&dir.join(AGENTS)).into_iter().flat_map(|(n, d)| both(format!("agent-{n}"), d));
    both(String::new(), dir.to_path_buf()).into_iter().chain(agents).filter(|(_, d)| d.is_dir()).collect()
}

/// The folders in `dir` whose name is a number, lowest first.
fn numbered(dir: &Path) -> Vec<(usize, PathBuf)> {
    let all = fs::read_dir(dir).into_iter().flatten().flatten();
    let mut all: Vec<(usize, PathBuf)> = all.filter_map(|e| Some((e.file_name().to_str()?.parse().ok()?, e.path()))).filter(|(_, d)| d.is_dir()).collect();
    all.sort_unstable();
    all
}

/// How many files are in `dir` and what's under it, and their bytes, links not followed.
fn measure(dir: &Path) -> (usize, u64) {
    let (mut files, mut bytes) = (0, 0);
    let mut dirs = vec![dir.to_path_buf()];
    while let Some(d) = dirs.pop() {
        for e in fs::read_dir(d).into_iter().flatten().flatten() {
            match e.metadata() {
                Ok(m) if m.is_dir() => dirs.push(e.path()),
                Ok(m) => (files, bytes) = (files + 1, bytes + m.len()),
                Err(_) => {}
            }
            if files >= COUNTED {
                return (files, bytes);
            }
        }
    }
    (files, bytes)
}

/// An id names a folder in `root` and nothing else.
fn valid(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn folder(root: &Path, id: &str) -> Result<PathBuf, String> {
    let dir = root.join(id);
    if valid(id) && dir.is_dir() { Ok(dir) } else { Err(format!("there is no session {id:?}")) }
}

fn read_meta(dir: &Path) -> Meta {
    fs::read(dir.join(META)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn save_meta(dir: &Path, meta: &impl Serialize) -> io::Result<()> {
    replace(&dir.join(META), &serde_json::to_vec_pretty(meta)?)
}

const NEWER: &str = "a newer version of Cube saved it. Update Cube to open it";

/// Whether a Cube has the session open.
fn held(dir: &Path) -> bool {
    File::open(dir.join(LOCK)).is_ok_and(|f| match f.try_lock_shared() {
        Ok(()) => {
            drop(Locked(f));
            false
        }
        Err(e) => matches!(e, TryLockError::WouldBlock),
    })
}

/// The shell command a Cube runs in the session now. One that was killed may
/// have left the file.
pub(crate) fn runs(root: &Path, id: &str) -> Option<String> {
    let dir = folder(root, id).ok().filter(|d| held(d))?;
    fs::read_to_string(dir.join(RUNNING)).ok()
}

/// Hold the session: Err while another Cube does.
fn hold(dir: &Path) -> Result<Locked, String> {
    let f = lock_file(&dir.join(LOCK)).map_err(|e| e.to_string())?;
    let mut locked = f.try_lock();
    // `held` has the lock for a moment to find out: that is no Cube with it open.
    for _ in 0..3 {
        if !matches!(locked, Err(TryLockError::WouldBlock)) {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
        locked = f.try_lock();
    }
    match locked {
        Ok(()) => {
            let lock = Locked(f);
            // Deleted between opening the file and locking it.
            if dir.join(LOCK).exists() { Ok(lock) } else { Err("it was just deleted".into()) }
        }
        Err(TryLockError::WouldBlock) => Err(HELD.into()),
        // A disk without locks: better unguarded than not saved.
        Err(TryLockError::Error(e)) if e.kind() == io::ErrorKind::Unsupported => Ok(Locked(f)),
        Err(TryLockError::Error(e)) => Err(e.to_string()),
    }
}

/// Hold the session, asking the Cube that has it to let it go. `wait` takes a
/// moment, and is false once this Cube no longer wants it.
fn take_over(dir: &Path, mut wait: impl FnMut() -> bool) -> Result<Locked, String> {
    match hold(dir) {
        Err(e) if e == HELD => {}
        done => return done,
    }
    let ask = dir.join(TAKE);
    lock_file(&ask).map_err(|e| e.to_string())?;
    let since = Instant::now();
    let taken = loop {
        // Looked for before the lock is tried: whoever gets the lock removes it too.
        let refused = !ask.exists();
        match hold(dir) {
            Err(e) if e == HELD => {}
            done => break done,
        }
        if refused {
            break Err(format!("{HELD} and can't hand it over"));
        }
        if since.elapsed() >= TAKE_WITHIN {
            break Err(format!("{HELD} and didn't let it go. Quit that one first"));
        }
        if !wait() {
            break Err(HELD.into());
        }
    };
    let _ = fs::remove_file(&ask);
    taken
}

/// Replace `path` at once, or not at all.
pub(crate) fn replace(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let tmp = path.with_extension("tmp");
    let _ = fs::remove_file(&tmp);
    let mut f = create_private(&tmp)?;
    f.write_all(bytes)?;
    // Else a power cut could leave the new name on an empty file.
    f.sync_all()?;
    drop(f);
    fs::rename(&tmp, path)
}

/// A title: the start of a message, on one line.
fn title_of(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= TITLE { line } else { line.chars().take(TITLE - 1).chain(['…']).collect() }
}

/// The title of a session that goes on from an earlier point of `title`'s.
fn rewound(title: &str) -> String {
    let title = title.strip_suffix(REWOUND).or(title.strip_suffix(REWOUND_BEFORE)).unwrap_or(title);
    let room = TITLE - REWOUND.chars().count();
    let title = if title.chars().count() <= room { title.into() } else { title.chars().take(room - 1).chain(['…']).collect::<String>() };
    title + REWOUND
}

/// Which activity stays for a conversation that goes back to before `look`:
/// what is before the message that look read first, the last that says `text`.
/// Failing that (its images got other numbers since), before the time of the
/// look, which is its id. You may have sent it while Cube was still busy with
/// the look before: what came of that one stays too. For each entry: when it
/// was, its kind and its text.
pub(crate) fn before<'a>(entries: impl Iterator<Item = (u64, Kind, &'a str)> + Clone, look: u64, text: &str) -> Vec<bool> {
    let (mut said, mut later) = (None, usize::MAX);
    for (i, (at, kind, says)) in entries.clone().enumerate() {
        if at <= look && kind == Kind::User && says == text {
            said = Some(i);
        }
        if at >= look {
            later = later.min(i);
        }
    }
    let end = said.unwrap_or(later);
    entries.enumerate().map(|(i, (at, kind, _))| i < end || at < look && kind != Kind::User).collect()
}

/// `value` as a line of a session file.
fn line(mut value: Value, at: u64) -> Vec<u8> {
    (value["v"], value["at"]) = (VERSION.into(), at.into());
    let mut line = value.to_string().into_bytes();
    line.push(b'\n');
    line
}

/// An activity entry as saved. Its clock comes from the line's time.
#[derive(Serialize, Deserialize)]
struct Saved {
    #[serde(default)]
    at: u64,
    kind: Kind,
    text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    expression: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    more: Option<String>,
    /// An older Cube takes no notice of it, and shows `more`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    diff: Option<Edits>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    agent: Option<String>,
}

fn saved_line(e: &Entry, at: u64) -> Vec<u8> {
    let saved = Saved { at, kind: e.kind, text: e.text.clone(), expression: e.expression.clone(), more: e.more.clone(), diff: e.diff.as_deref().cloned(), agent: e.agent.clone() };
    line(serde_json::to_value(saved).expect("plain data"), at)
}

/// The session a Cube has open: it takes what changes, and saves it. The
/// folder is made once you say something, so an unused session leaves none.
#[derive(Default)]
pub struct Store {
    id: String,
    /// None: nowhere to save (tests, or until the engine starts).
    dir: Option<PathBuf>,
    meta: Meta,
    /// The folder is there, and ours.
    made: bool,
    /// "Save sessions" is on.
    on: bool,
    /// Saving failed: the rest stays in memory.
    failed: bool,
    trouble: Option<String>,
    lock: Option<Locked>,
    files: Files,
    /// What you sent that the engine hasn't taken in.
    sent: Vec<(u64, String)>,
    /// Activity from before there was a folder.
    waiting: Vec<Vec<u8>>,
    /// Images pasted since the session was opened, also when it isn't saved.
    images: BTreeMap<u32, Arc<[u8]>>,
    /// The highest number an image has.
    last_image: u32,
    /// You asked for another session: what you send from now on is for that one.
    leaving: bool,
    /// And what came since, should Cube stay after all.
    later: Vec<(u64, Entry)>,
}

/// A conversation's two files in a folder, the session's or an agent's.
#[derive(Default)]
struct Files {
    context: Option<File>,
    history: Option<File>,
    /// The state as last saved, by field.
    state: Map<String, Value>,
    /// The context file is damaged: kept beside the next checkpoint.
    damaged: bool,
    /// Bytes in the checkpoint, and in the changes after it.
    base: u64,
    added: u64,
}

impl Files {
    fn add_history(&mut self, dir: &Path, lines: &[u8]) -> io::Result<()> {
        add(&mut self.history, &dir.join(HISTORY), lines)
    }

    fn add_context(&mut self, dir: &Path, lines: &[u8]) -> io::Result<()> {
        add(&mut self.context, &dir.join(CONTEXT), lines)?;
        self.added += lines.len() as u64;
        Ok(())
    }

    /// Add what changed: the transcript's changes, and what differs in the state.
    fn save(&mut self, dir: &Path, changes: Vec<Value>, state: Map<String, Value>) -> io::Result<()> {
        let mut news = state.clone();
        news.retain(|k, v| self.state.get(k) != Some(v));
        let now = clock::now_ms();
        let mut lines: Vec<u8> = changes.into_iter().flat_map(|c| line(c, now)).collect();
        if !news.is_empty() {
            lines.extend(line(json!({"t": "state", "state": news}), now));
        }
        if lines.is_empty() {
            return Ok(());
        }
        let added = self.add_context(dir, &lines);
        self.state = state;
        added
    }

    /// The next save must be a checkpoint: there is none yet, or the changes
    /// have outgrown it.
    fn wants_checkpoint(&self) -> bool {
        self.base == 0 || self.added > CHANGES.max(2 * self.base)
    }

    /// Replace the saved context with this one.
    fn checkpoint(&mut self, dir: &Path, transcript: &Value, state: Map<String, Value>) -> io::Result<()> {
        let path = dir.join(CONTEXT);
        if self.damaged {
            fs::copy(&path, dir.join(format!("context-damaged-{}.jsonl", clock::now_ms())))?;
            self.damaged = false;
        }
        let whole = line(json!({"t": "checkpoint", "transcript": transcript, "state": state}), clock::now_ms());
        // Windows doesn't replace an open file on every disk.
        self.context = None;
        replace(&path, &whole)?;
        (self.state, self.base, self.added) = (state, whole.len() as u64, 0);
        Ok(())
    }
}

/// Add `lines` to the file at `path`, which stays `open`.
fn add(open: &mut Option<File>, path: &Path, lines: &[u8]) -> io::Result<()> {
    let f = match open {
        Some(f) => f,
        none => none.insert(open_lines(path)?),
    };
    f.write_all(lines)
}

/// A state's fields, each saved when it changes.
fn fields(state: &impl Serialize) -> Map<String, Value> {
    match serde_json::to_value(state) {
        Ok(Value::Object(fields)) => fields,
        _ => unreachable!("a struct with named fields"),
    }
}

impl Store {
    /// A new session, on disk once you say something.
    pub(crate) fn new(root: &Path, on: bool) -> Self {
        static MADE: AtomicU32 = AtomicU32::new(0);
        let now = clock::now_ms();
        let digits = |s: String| s.chars().filter(char::is_ascii_digit).collect::<String>();
        let id = format!("{}-{}-{}-{}", digits(clock::date(now)), digits(clock::time(now)), std::process::id(), MADE.fetch_add(1, Ordering::SeqCst));
        let meta = Meta { v: VERSION, created: now, used: now, route: cube_llm::new_session(), ..Meta::default() };
        Self { dir: Some(root.join(&id)), id, meta, on, ..Self::default() }
    }

    /// Open a session, taking its lock. An Err leaves it as it was.
    pub(crate) fn open(root: &Path, id: &str, on: bool) -> Result<(Self, Loaded), String> {
        Self::open_with(root, id, on, hold)
    }

    /// `open`, also a session another Cube has open: that one is asked to save
    /// it and let it go. `wait` is as in `take_over`.
    pub(crate) fn take(root: &Path, id: &str, on: bool, wait: impl FnMut() -> bool) -> Result<(Self, Loaded), String> {
        Self::open_with(root, id, on, |dir| take_over(dir, wait))
    }

    fn open_with(root: &Path, id: &str, on: bool, hold: impl FnOnce(&Path) -> Result<Locked, String>) -> Result<(Self, Loaded), String> {
        let dir = folder(root, id)?;
        // Before the lock too: a newer Cube's session isn't touched.
        if read_meta(&dir).v > VERSION {
            return Err(NEWER.into());
        }
        let lock = hold(&dir)?;
        // One left by a Cube that was killed while it waited.
        let _ = fs::remove_file(dir.join(TAKE));
        let _ = fs::remove_file(dir.join(RUNNING));
        let mut meta = read_meta(&dir);
        let mut loaded = load(&dir)?;
        meta.v = VERSION;
        if meta.route.is_empty() {
            meta.route = cube_llm::new_session();
        }
        loaded.transcript.load_images(|n| fs::read(image_file(&dir, n)).ok().map(Arc::from));
        let last_image = last_image(&dir);
        loaded.log = tail(&dir.join(HISTORY)).unwrap_or_default();
        let store = Self { id: id.into(), dir: Some(dir), meta, made: true, on, lock: Some(lock), files: Files { damaged: loaded.damaged.is_some(), ..Files::default() }, last_image, ..Self::default() };
        Ok((store, loaded))
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn title(&self) -> &str {
        &self.meta.title
    }

    /// The folder of every session.
    pub(crate) fn root(&self) -> PathBuf {
        self.dir.as_ref().and_then(|d| d.parent()).map_or_else(root, Path::to_path_buf)
    }

    pub(crate) fn route(&self) -> &str {
        &self.meta.route
    }

    /// The shell's folder for temporary files; None when the session isn't saved.
    pub(crate) fn work(&self) -> Option<PathBuf> {
        self.dir.as_ref().filter(|_| self.on && !self.failed).map(|d| d.join(WORK))
    }

    /// Where its agents are kept; None when the session isn't saved.
    pub(crate) fn agents(&self) -> Option<PathBuf> {
        self.dir.as_ref().filter(|_| self.saves()).map(|d| d.join(AGENTS))
    }

    pub(crate) fn set_model(&mut self, model: &str) {
        self.meta.model = model.into();
    }

    /// Why saving stopped, once.
    pub(crate) fn trouble(&mut self) -> Option<String> {
        self.trouble.take()
    }

    /// Whether another Cube asks for this session. One that isn't saved stays
    /// here, and the other hears so.
    pub(crate) fn asked_for(&self) -> bool {
        let Some(ask) = self.dir.as_ref().filter(|_| self.lock.is_some()).map(|d| d.join(TAKE)) else { return false };
        if !ask.exists() {
            return false;
        }
        if !self.saves() {
            let _ = fs::remove_file(ask);
            return false;
        }
        true
    }

    pub(crate) fn saves(&self) -> bool {
        self.on && self.made && !self.failed
    }

    fn did(&mut self, result: io::Result<()>) {
        if let Err(e) = result
            && !std::mem::replace(&mut self.failed, true)
        {
            self.trouble = Some(e.to_string());
        }
    }

    /// You said the first thing: from now on there is something to keep.
    fn make(&mut self) {
        if self.made || !self.on || self.failed || self.leaving {
            return;
        }
        let made = self.try_make();
        self.did(made);
    }

    fn try_make(&mut self) -> io::Result<()> {
        let Some(dir) = self.dir.clone() else { return Ok(()) };
        cube_dirs::make_private(dir.parent().unwrap_or(&dir))?;
        fs::create_dir(&dir)?;
        cube_dirs::make_private(&dir)?;
        self.lock = Some(hold(&dir).map_err(io::Error::other)?);
        self.made = true;
        self.write_meta()?;
        let waiting = std::mem::take(&mut self.waiting).concat();
        self.add_history(&waiting)
    }

    fn write_meta(&mut self) -> io::Result<()> {
        let Some(dir) = &self.dir else { return Ok(()) };
        self.meta.used = clock::now_ms();
        save_meta(dir, &self.meta)
    }

    fn add_history(&mut self, lines: &[u8]) -> io::Result<()> {
        self.dir.as_ref().map_or(Ok(()), |d| self.files.add_history(d, lines))
    }

    fn add_context(&mut self, lines: &[u8]) -> io::Result<()> {
        self.dir.as_ref().map_or(Ok(()), |d| self.files.add_context(d, lines))
    }

    /// An activity entry, as it is shown. One about this run of Cube
    /// (`Entry::status`) isn't saved, nor is reasoning: what the model needs of
    /// it is in `context.jsonl`.
    pub(crate) fn log(&mut self, e: &Entry) {
        self.log_at(e, clock::now_ms());
    }

    fn log_at(&mut self, e: &Entry, at: u64) {
        if e.restored || e.status || e.kind == Kind::Thought || !self.on || self.failed || self.dir.is_none() {
            return;
        }
        if self.leaving && (e.kind == Kind::User || !self.later.is_empty()) {
            return self.later.push((at, e.clone()));
        }
        let line = saved_line(e, at);
        if self.made {
            let added = self.add_history(&line);
            return self.did(added);
        }
        self.waiting.push(line);
        if self.waiting.len() > LOG_KEPT {
            self.waiting.remove(0);
        }
    }

    /// You sent this: saved before the engine is free to take it in.
    pub(crate) fn sent(&mut self, at: u64, text: &str) {
        self.sent.push((at, text.into()));
        if self.leaving {
            return;
        }
        if self.meta.title.is_empty() {
            self.meta.title = title_of(text);
            // One rewound to its start has a folder already.
            if self.saves() {
                let named = self.write_meta();
                self.did(named);
            }
        }
        self.make();
        if self.saves() {
            let added = self.add_context(&line(json!({"t": "sent", "text": text}), at));
            self.did(added);
            // Saved, so that taking it in is a change.
            self.files.state.insert("sent".into(), json!(self.sent));
            self.save_images();
        }
    }

    /// A shell command started, or (None) none runs any more: for other Cubes
    /// (`runs`), so not worth an error.
    pub(crate) fn running(&self, command: Option<&str>) {
        let Some(path) = self.dir.as_ref().filter(|_| self.made).map(|d| d.join(RUNNING)) else { return };
        let _ = match command {
            Some(c) if self.saves() => replace(&path, c.as_bytes()),
            _ => fs::remove_file(path),
        };
    }

    /// See `Handle::keep_draft`.
    pub(crate) fn keep_draft(&mut self, text: &str, new: bool) {
        if new && !self.made && self.on {
            self.meta.title = title_of(text);
            self.make();
            self.save_images();
        }
        if self.saves()
            && let Some(dir) = &self.dir
        {
            let kept = replace(&dir.join(DRAFT), text.as_bytes());
            self.did(kept);
        }
    }

    pub(crate) fn take_draft(&self) -> Option<String> {
        let path = self.dir.as_ref().filter(|_| self.made)?.join(DRAFT);
        let text = fs::read_to_string(&path).ok()?;
        let _ = fs::remove_file(path);
        Some(text)
    }

    /// The number the next image pasted gets.
    pub(crate) fn next_image(&self) -> u32 {
        self.last_image.saturating_add(1)
    }

    /// Keep the images of a message, which may have been written in another
    /// session: one whose number is taken here gets a new one. Returns the
    /// text with the numbers they have now.
    pub(crate) fn add_images(&mut self, text: &str, mut images: Vec<Pasted>) -> String {
        let mut text = text.to_string();
        // The highest first: a new number is never one still to come.
        images.sort_by_key(|(n, _)| std::cmp::Reverse(*n));
        let taken = self.last_image;
        for (n, jpeg) in images {
            let mut number = n;
            if n <= taken {
                number = self.next_image();
                text = text.replace(&marker(n), &marker(number));
            }
            self.last_image = self.last_image.max(number);
            self.images.insert(number, jpeg);
        }
        self.save_images();
        text
    }

    /// Keep an image the model opened. Returns its number.
    pub(crate) fn add_image(&mut self, jpeg: Arc<[u8]>) -> u32 {
        let number = self.next_image();
        self.last_image = number;
        self.images.insert(number, jpeg);
        self.save_images();
        number
    }

    pub(crate) fn image(&self, n: u32) -> Option<Arc<[u8]>> {
        self.images.get(&n).cloned().or_else(|| fs::read(image_file(self.dir.as_ref()?, n)).ok().map(Arc::from))
    }

    /// Write the images that aren't on disk yet.
    fn save_images(&mut self) {
        if self.images.is_empty() || !self.saves() {
            return;
        }
        let saved = self.try_save_images();
        self.did(saved);
    }

    fn try_save_images(&self) -> io::Result<()> {
        let Some(dir) = &self.dir else { return Ok(()) };
        cube_dirs::make_private(&dir.join(IMAGES))?;
        for (n, jpeg) in &self.images {
            let path = image_file(dir, *n);
            if !path.exists() {
                replace(&path, jpeg)?;
            }
        }
        Ok(())
    }

    /// The engine took in the oldest of what you sent; its next `save` says so.
    pub(crate) fn took(&mut self) {
        if !self.sent.is_empty() {
            self.sent.remove(0);
        }
    }

    /// The engine gives back what no look has read, to take it in again.
    pub(crate) fn hand_back(&mut self, unread: impl IntoIterator<Item = (u64, String)>) {
        self.sent.splice(0..0, unread);
    }

    fn fields(&self, state: State) -> Map<String, Value> {
        // While leaving, what you send is for the other session.
        let sent = if self.leaving { vec![] } else { self.sent.clone() };
        fields(&State { sent, ..state })
    }

    /// Save what changed: the transcript's changes, and what differs in `state`.
    pub(crate) fn save(&mut self, changes: Vec<Value>, state: State) {
        if self.saves()
            && let Some(dir) = self.dir.clone()
        {
            let saved = self.files.save(&dir, changes, self.fields(state));
            self.did(saved);
        }
    }

    /// See `Files::wants_checkpoint`.
    pub(crate) fn wants_checkpoint(&self) -> bool {
        self.saves() && self.files.wants_checkpoint()
    }

    /// Replace the saved context with this one.
    pub(crate) fn checkpoint(&mut self, transcript: &Value, state: State) {
        self.save_images();
        if self.saves() {
            let replaced = self.try_checkpoint(transcript, state);
            self.did(replaced);
        }
    }

    fn try_checkpoint(&mut self, transcript: &Value, state: State) -> io::Result<()> {
        let Some(dir) = self.dir.clone() else { return Ok(()) };
        self.files.checkpoint(&dir, transcript, self.fields(state))
    }

    /// Turn saving on or off. Turned on, the next save is a checkpoint: what
    /// happened meanwhile was in memory only.
    pub(crate) fn set_on(&mut self, on: bool) {
        self.on = on;
        self.files.base = 0;
        if on && !self.meta.title.is_empty() {
            self.make();
        }
    }

    /// Give the session another name.
    pub(crate) fn rename(&mut self, title: &str) -> Result<(), String> {
        self.meta.title = title_of(title);
        if self.saves() { self.write_meta().map_err(|e| e.to_string()) } else { Ok(()) }
    }

    /// A session that goes on from this one as it was before `look`, whose
    /// first message says `text`: with this conversation, and what was shown
    /// and pasted until then. If sessions are saved it is whole on disk, and
    /// ours, when this returns; an Err leaves nothing of it there.
    pub(crate) fn fork(&self, look: u64, text: &str, transcript: &mut Transcript, state: State) -> Result<Self, String> {
        let mut fork = Self::new(&self.root(), self.on);
        fork.meta.model = self.meta.model.clone();
        // With nothing left in it, the next message names it.
        if !transcript.is_empty() || !state.earlier.is_empty() {
            fork.meta.title = rewound(&self.meta.title);
        }
        (fork.images, fork.last_image) = (self.images.clone(), self.last_image);
        let Some(dir) = fork.dir.clone().filter(|_| self.on) else {
            // Nowhere to copy them to: the ones on disk come along in memory.
            for n in 1..=self.last_image {
                if let Some(jpeg) = self.image(n) {
                    fork.images.insert(n, jpeg);
                }
            }
            return Ok(fork);
        };
        match fork.write_fork(self, &dir, look, text, &transcript.checkpoint(), state) {
            Ok(()) => Ok(fork),
            Err(e) => {
                // Windows deletes no open file.
                drop(fork);
                let _ = fs::remove_dir_all(&dir);
                Err(e.to_string())
            }
        }
    }

    fn write_fork(&mut self, from: &Self, dir: &Path, look: u64, text: &str, transcript: &Value, state: State) -> io::Result<()> {
        self.try_make()?;
        if let Some(old) = &from.dir {
            let history = match fs::read(old.join(HISTORY)) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => vec![],
                read => read?,
            };
            let lines: Vec<&[u8]> = history.split_inclusive(|b| *b == b'\n').collect();
            // One that can't be read is no message.
            let read: Vec<Option<Saved>> = lines.iter().map(|l| serde_json::from_slice(l).ok()).collect();
            let stays = before(read.iter().map(|s| s.as_ref().map_or((0, Kind::Info, ""), |s| (s.at, s.kind, s.text.as_str()))), look, text);
            let kept: Vec<&[u8]> = lines.into_iter().zip(stays).filter_map(|(l, stays)| stays.then_some(l)).collect();
            self.add_history(&kept.concat())?;
            let images = old.join(IMAGES);
            if images.is_dir() {
                cube_dirs::make_private(&dir.join(IMAGES))?;
                for f in fs::read_dir(images)? {
                    let f = f?;
                    if f.path().extension().is_some_and(|e| e == "jpg") {
                        fs::copy(f.path(), dir.join(IMAGES).join(f.file_name()))?;
                    }
                }
            }
        }
        if !self.images.is_empty() {
            self.try_save_images()?;
        }
        self.try_checkpoint(transcript, state)
    }

    /// The newest activity in the history on disk, as `open` gives it.
    pub(crate) fn past(&self) -> Vec<Entry> {
        self.dir.as_ref().filter(|_| self.saves()).and_then(|d| tail(&d.join(HISTORY)).ok()).unwrap_or_default()
    }

    /// Where all that was logged is, to read it without the lock (`edits_in`).
    /// None: it isn't all on disk.
    pub(crate) fn past_lines(&self) -> Option<Past> {
        let path = self.dir.as_ref().filter(|_| self.on && !self.failed)?.join(HISTORY);
        if !self.made {
            return Some(Past::Waiting(self.waiting.concat()));
        }
        let len = fs::metadata(&path).ok()?.len();
        Some(Past::File(path, len))
    }

    /// You asked for another session, which the engine opens once it is free.
    pub(crate) fn leave(&mut self) {
        self.leaving = true;
    }

    pub(crate) fn leaving(&self) -> bool {
        self.leaving
    }

    /// That one can't be opened: what you sent meanwhile is for this one.
    pub(crate) fn stay(&mut self) {
        self.leaving = false;
        if let Some((_, first)) = self.sent.first() {
            if self.meta.title.is_empty() {
                self.meta.title = title_of(first);
            }
            self.make();
        }
        for (at, e) in std::mem::take(&mut self.later) {
            self.log_at(&e, at);
        }
    }

    /// The end of the session here: everything saved, the lock let go. What
    /// was sent for another session is handed back.
    pub(crate) fn close(&mut self, transcript: &Value, state: State) -> Vec<(u64, String)> {
        let sent = if self.leaving { std::mem::take(&mut self.sent) } else { vec![] };
        if self.on && self.made {
            // The disk may have room again: a whole checkpoint makes up for what is missing.
            // Nor has anything been saved if no engine ran since it was opened.
            let closed = if self.failed || self.files.base == 0 && !transcript.is_null() {
                self.try_checkpoint(transcript, state)
            } else {
                self.save(vec![], state);
                Ok(())
            };
            let closed = closed.and_then(|()| self.add_context(&line(json!({"t": "closed"}), clock::now_ms()))).and_then(|()| self.write_meta());
            if let Err(e) = closed {
                eprintln!("Could not save the session: {e}");
            }
        }
        // Dropping the files lets the lock go. What is logged after this is nowhere.
        *self = Self::default();
        sent
    }
}

/// Open a file of lines to add to, past a last line cut short.
fn open_lines(path: &Path) -> io::Result<File> {
    let mut f = lock_file(path)?;
    if f.metadata()?.len() > 0 {
        f.seek(SeekFrom::End(-1))?;
        let mut last = [0];
        f.read_exact(&mut last)?;
        if last != *b"\n" {
            f.write_all(b"\n")?;
        }
    }
    Ok(f)
}

fn image_file(dir: &Path, n: u32) -> PathBuf {
    dir.join(IMAGES).join(format!("{n}.jpg"))
}

/// The highest number of an image saved in `dir`; 0 without any.
fn last_image(dir: &Path) -> u32 {
    let files = fs::read_dir(dir.join(IMAGES)).into_iter().flatten().flatten();
    files.filter_map(|f| f.file_name().to_str()?.strip_suffix(".jpg")?.parse().ok()).max().unwrap_or(0)
}

/// Read the session's context file.
fn load(dir: &Path) -> Result<Loaded, String> {
    let (transcript, mut state, mut last, damaged) = read_context::<State>(dir, Ttl::Hour, |state, at, v| {
        state.sent.push((at, v["text"].as_str().ok_or("no text")?.into()));
        Ok(())
    })?;
    if last == 0 {
        last = fs::metadata(dir.join(CONTEXT)).and_then(|m| m.modified()).map_or_else(|_| read_meta(dir).used, clock::ms_of);
    }
    let sent = std::mem::take(&mut state.sent);
    state.unread.extend(sent);
    Ok(Loaded { transcript, state, log: vec![], last, damaged })
}

/// What a line for something sent does to the state.
type Sent<S> = fn(&mut S, u64, &Value) -> Result<(), String>;

/// Read a context file: the checkpoint, and the changes since made again.
/// Also when it was last added to (0: never), and what couldn't be read.
fn read_context<S: Serialize + DeserializeOwned + Default>(dir: &Path, ttl: Ttl, sent: Sent<S>) -> Result<(Transcript, S, u64, Option<String>), String> {
    let bytes = match fs::read(dir.join(CONTEXT)) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => vec![],
        Err(e) => return Err(e.to_string()),
    };
    let mut transcript = Transcript::new("", ttl);
    let mut state = S::default();
    let (mut last, mut damaged) = (0, None);
    for (n, text) in bytes.split_inclusive(|b| *b == b'\n').enumerate() {
        let read = match serde_json::from_slice::<Value>(text) {
            Ok(v) if v["v"].as_u64().is_some_and(|v| v > VERSION) => return Err(NEWER.into()),
            Ok(v) => replay(&v, ttl, &mut transcript, &mut state, sent).map(|()| last = v["at"].as_u64().unwrap_or(last)),
            Err(e) => Err(e.to_string()),
        };
        if let Err(e) = read {
            // Cube stopped while it wrote this. The first line is never
            // written in place, so there it is damage.
            if n > 0 && !text.ends_with(b"\n") {
                break;
            }
            damaged = Some(format!("line {} of {CONTEXT} is damaged ({e})", n + 1));
            break;
        }
    }
    Ok((transcript, state, last, damaged))
}

/// Do again what one line says; an Err changes nothing.
fn replay<S: Serialize + DeserializeOwned + Default>(v: &Value, ttl: Ttl, transcript: &mut Transcript, state: &mut S, sent: Sent<S>) -> Result<(), String> {
    let read = |v: &Value| S::deserialize(v).map_err(|e| e.to_string());
    match v["t"].as_str().unwrap_or("") {
        "checkpoint" => (*transcript, *state) = (Transcript::restore(&v["transcript"], ttl)?, read(&v["state"])?),
        "state" => {
            let mut all = serde_json::to_value(&*state).map_err(|e| e.to_string())?;
            for (k, new) in v["state"].as_object().ok_or("no state")? {
                all[k] = new.clone();
            }
            *state = read(&all)?;
        }
        "sent" => sent(state, v["at"].as_u64().unwrap_or(0), v)?,
        "closed" => {}
        _ => transcript.apply(v)?,
    }
    Ok(())
}

/// The history of a session, as far as it went.
pub(crate) enum Past {
    File(PathBuf, u64),
    Waiting(Vec<u8>),
}

/// Its entries with a diff.
pub(crate) fn edits_in(past: Past) -> Vec<Entry> {
    let of = |line: &[u8]| {
        let has = line.windows(7).any(|w| w == b"\"diff\":");
        has.then(|| serde_json::from_slice::<Saved>(line).ok()).flatten().filter(|s| s.diff.is_some()).map(Saved::entry)
    };
    match past {
        Past::Waiting(lines) => lines.split(|b| *b == b'\n').filter_map(of).collect(),
        Past::File(path, len) => {
            let Ok(f) = File::open(path) else { return vec![] };
            // Line by line: a long session's is larger than what is in it here.
            io::BufRead::split(io::BufReader::new(f.take(len)), b'\n').map_while(Result::ok).filter_map(|l| of(&l)).collect()
        }
    }
}

/// The newest `LOG_KEPT` entries of the history, with a line where the day
/// changes. Lines that can't be read are left out: the file only grows, so
/// nothing after them is lost.
fn tail(path: &Path) -> io::Result<Vec<Entry>> {
    const CHUNK: u64 = 1 << 16;
    let mut f = File::open(path)?;
    let mut at = f.metadata()?.len();
    let mut chunks: Vec<Vec<u8>> = vec![];
    let mut lines = 0;
    // One more than kept: the first may be half a line.
    while at > 0 && lines <= LOG_KEPT {
        let size = at.min(CHUNK);
        at -= size;
        f.seek(SeekFrom::Start(at))?;
        let mut chunk = vec![0; size as usize];
        f.read_exact(&mut chunk)?;
        lines += chunk.iter().filter(|b| **b == b'\n').count();
        chunks.push(chunk);
    }
    chunks.reverse();
    let bytes = chunks.concat();
    let saved: Vec<Saved> = bytes.split(|b| *b == b'\n').filter_map(|l| serde_json::from_slice(l).ok()).collect();
    let mut day = clock::date(clock::now_ms());
    let mut log = vec![];
    for s in saved.into_iter().rev().take(LOG_KEPT).collect::<Vec<_>>().into_iter().rev() {
        let on = clock::date(s.at);
        if on != day {
            log.push(Entry { restored: true, at: s.at, ..Entry::new(clock::time(s.at), Kind::Info, on.clone()) });
            day = on;
        }
        log.push(s.entry());
    }
    Ok(log)
}

impl Saved {
    /// As it was logged, but no news any more.
    fn entry(self) -> Entry {
        Entry { expression: self.expression, more: self.more, diff: self.diff.map(Arc::new), agent: self.agent, restored: true, at: self.at, ..Entry::new(clock::time(self.at), self.kind, self.text) }
    }
}

/// What the hub knows of an agent besides its conversation. Written when it
/// changes, whole.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct AgentMeta {
    pub v: u64,
    pub name: String,
    pub task: String,
    /// The agent that started it. Empty: the main one.
    pub by: String,
    /// Where its first command starts.
    pub folder: Option<String>,
    /// The top of the git worktree it works in.
    pub worktree: Option<String>,
    pub status: Status,
    /// When that began, in ms since 1970.
    pub since: u64,
    /// What the main agent hasn't read: the agent's messages, its results unless
    /// they went to the one that started it, and those it left unread itself.
    pub unread: Vec<String>,
    /// The id the provider knows the agent by (`Client::session`).
    pub route: String,
}

/// What an agent keeps besides the transcript.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct AgentState {
    /// What it hasn't read.
    pub inbox: Vec<Message>,
    /// Where its next shell command starts.
    pub folder: Option<String>,
    /// Its turns so far, each with a look of that number.
    pub turns: usize,
    /// The looks that showed it the screen.
    pub shown: Vec<usize>,
    /// The turn it last acted on screen in. 0: never.
    pub acted_on_screen: usize,
    /// Images it opened.
    pub images: u32,
    pub cost: f64,
}

/// A message to an agent.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Message {
    pub at: u64,
    /// The agent who sent it. Empty: the main one.
    pub from: String,
    pub text: String,
    /// It is what came of `from`. If its reader ends first, it goes further up.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub result: bool,
}

/// An agent read back.
pub(crate) struct LoadedAgent {
    pub n: usize,
    pub meta: AgentMeta,
    pub state: AgentState,
    pub transcript: Transcript,
    pub log: Vec<Entry>,
    pub store: AgentStore,
    /// When something was last saved.
    pub last: u64,
}

/// An agent's folder, for as long as the session is saved. As with the
/// session, a failure stops nothing: the agent goes on in memory.
#[derive(Default)]
pub(crate) struct AgentStore {
    dir: Option<PathBuf>,
    files: Files,
    trouble: Option<String>,
}

impl AgentStore {
    /// The folder `n` in `agents` (`Store::agents`), made if it isn't there.
    pub(crate) fn new(agents: Option<&Path>, n: usize) -> Self {
        let mut s = Self::default();
        if let Some(dir) = agents.map(|a| a.join(n.to_string())) {
            let made = cube_dirs::make_private(dir.parent().unwrap_or(&dir)).and_then(|()| cube_dirs::make_private(&dir));
            s.dir = Some(dir);
            s.did(made);
        }
        s
    }

    fn did(&mut self, result: io::Result<()>) {
        if let Err(e) = result {
            self.dir = None;
            self.trouble = Some(e.to_string());
        }
    }

    /// Why saving stopped, once.
    pub(crate) fn trouble(&mut self) -> Option<String> {
        self.trouble.take()
    }

    pub(crate) fn saves(&self) -> bool {
        self.dir.is_some()
    }

    /// A part of its conversation couldn't be read: until it is saved whole,
    /// what is added is lost.
    pub(crate) fn damaged(&self) -> bool {
        self.files.damaged
    }

    pub(crate) fn work(&self) -> Option<PathBuf> {
        self.dir.as_ref().map(|d| d.join(WORK))
    }

    pub(crate) fn write_meta(&mut self, meta: &AgentMeta) {
        let Some(dir) = &self.dir else { return };
        let written = save_meta(dir, &AgentMeta { v: VERSION, ..meta.clone() });
        self.did(written);
    }

    pub(crate) fn log(&mut self, e: &Entry) {
        let Some(dir) = self.dir.clone().filter(|_| e.kind != Kind::Thought) else { return };
        let added = self.files.add_history(&dir, &saved_line(e, e.at));
        self.did(added);
    }

    /// Save what changed in the state; the transcript is with the agent.
    pub(crate) fn save_state(&mut self, state: &AgentState) {
        let Some(dir) = self.dir.clone() else { return };
        let saved = self.files.save(&dir, vec![], fields(state));
        self.did(saved);
    }

    /// Save what changed since the last time; `whole` after a summary.
    pub(crate) fn save(&mut self, transcript: &mut Transcript, state: &AgentState, whole: bool) {
        let Some(dir) = self.dir.clone() else { return };
        let saved = if whole || self.files.wants_checkpoint() {
            self.files.checkpoint(&dir, &transcript.checkpoint(), fields(state))
        } else {
            self.files.save(&dir, transcript.take_changes(), fields(state))
        };
        self.did(saved);
    }
}

/// The highest number of an agent in `agents`, readable or not; 0 without any.
pub(crate) fn last_agent(agents: &Path) -> usize {
    numbered(agents).last().map_or(0, |(n, _)| *n)
}

/// The agents saved in `agents`, oldest first, and why some can't be read.
pub(crate) fn load_agents(agents: &Path) -> (Vec<LoadedAgent>, Vec<String>) {
    let (mut all, mut damaged) = (vec![], vec![]);
    for (n, dir) in numbered(agents) {
        let meta: AgentMeta = match fs::read(dir.join(META)).map_err(|e| e.to_string()).and_then(|b| serde_json::from_slice(&b).map_err(|e| e.to_string())) {
            Ok(meta) => meta,
            Err(e) => {
                damaged.push(format!("Agent {n} of this session could not be read: {e}"));
                continue;
            }
        };
        let none: Sent<AgentState> = |_, _, _| Err("not a line of an agent".into());
        let (transcript, state, last, hurt) = match read_context(&dir, Ttl::Short, none) {
            Ok(read) => read,
            Err(e) => {
                damaged.push(format!("Agent {} could not be read: {e}", meta.name));
                continue;
            }
        };
        let files = Files { damaged: hurt.is_some(), ..Files::default() };
        damaged.extend(hurt.map(|e| format!("Only part of agent {}'s conversation could be read: {e}. The damaged file is kept in its folder.", meta.name)));
        let log = tail(&dir.join(HISTORY)).unwrap_or_default();
        let last = if last == 0 { meta.since } else { last };
        all.push(LoadedAgent { n, meta, state, transcript, log, store: AgentStore { dir: Some(dir), files, trouble: None }, last });
    }
    (all, damaged)
}

/// Name a session no Cube has open.
pub(crate) fn rename(root: &Path, id: &str, title: &str) -> Result<(), String> {
    let dir = folder(root, id)?;
    let mut meta = read_meta(&dir);
    if meta.v > VERSION {
        return Err(NEWER.into());
    }
    let _lock = hold(&dir)?;
    meta.title = title_of(title);
    save_meta(&dir, &meta).map_err(|e| e.to_string())
}

/// Delete a session no Cube has open. The files its shell commands left go
/// to `keep`, if given.
pub(crate) fn delete(root: &Path, id: &str, keep: Option<&Path>) -> Result<(), String> {
    let dir = folder(root, id)?;
    let lock = hold(&dir)?;
    for (name, work) in keep.iter().flat_map(|_| works(&dir)) {
        let keep = keep.expect("just checked");
        let to = if name.is_empty() { keep.to_path_buf() } else { keep.join(name) };
        cube_dirs::make_private(to.parent().unwrap_or(&to)).map_err(|e| e.to_string())?;
        fs::rename(&work, &to).map_err(|e| format!("its files couldn’t be moved to {}: {e}", to.display()))?;
    }
    // On a Mac they are somewhere else.
    for d in numbered(&dir.join(AGENTS)).into_iter().map(|(_, d)| d).chain([dir.clone()]) {
        let private = crate::access::private(&d.join(WORK));
        if private.is_dir() {
            remove(&private).map_err(|e| e.to_string())?;
        }
    }
    // Held until it is gone, so no Cube opens it meanwhile. But Windows
    // deletes no open file.
    let lock = (!cfg!(windows)).then_some(lock);
    let deleted = remove(&dir).map_err(|e| e.to_string());
    drop(lock);
    deleted
}

/// Remove a folder that commands wrote in: they, and overlays, can leave
/// folders in it that nobody may look into.
fn remove(dir: &Path) -> std::io::Result<()> {
    let first = fs::remove_dir_all(dir);
    #[cfg(unix)]
    if first.is_err() && dir.is_dir() {
        use std::os::unix::fs::PermissionsExt;
        let mut dirs = vec![dir.to_path_buf()];
        while let Some(d) = dirs.pop() {
            let _ = fs::set_permissions(&d, fs::Permissions::from_mode(0o700));
            dirs.extend(fs::read_dir(&d).into_iter().flatten().flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir())).map(|e| e.path()));
        }
        return fs::remove_dir_all(dir);
    }
    first
}

/// Make a session of what an older Cube kept: the messages, and why the
/// conversation ended. Its id, once it has been read back.
pub(crate) fn import(root: &Path, said: &Said, ended: Option<String>, at: u64) -> Result<String, String> {
    let mut store = Store::new(root, true);
    let id = store.id.clone();
    let first = said.first().map_or("", |(_, text)| text);
    store.meta.title = title_of(first);
    store.make();
    let state = State { earlier: said.clone(), ended, closed: Some(at), ..State::default() };
    store.checkpoint(&Transcript::new("", Ttl::Hour).checkpoint(), state.clone());
    let trouble = store.trouble();
    drop(store);
    let back = trouble.map_or_else(|| load(&root.join(&id)), Err);
    match back {
        Ok(l) if l.damaged.is_none() && l.state == state => Ok(id),
        r => {
            let _ = fs::remove_dir_all(root.join(&id));
            Err(r.err().unwrap_or_else(|| "it didn't read back the same".into()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Temp;

    fn unread(text: &str) -> State {
        State { unread: vec![(5, text.into())], ..State::default() }
    }

    #[test]
    fn a_rewound_title_says_so_once_and_fits() {
        assert_eq!(rewound("Mail"), "Mail (rewound)");
        assert_eq!(rewound(&rewound("Mail")), "Mail (rewound)");
        assert_eq!(rewound("Mail · rewound"), "Mail (rewound)", "from a title an older Cube saved");
        let long = rewound(&title_of(&"x".repeat(200)));
        assert_eq!((long.chars().count(), long.ends_with("… (rewound)"), rewound(&long)), (TITLE, true, long.clone()));
    }

    /// At the message, wherever else it says the same; else at the look.
    #[test]
    fn activity_ends_at_the_message() {
        let log = [(1, Kind::User, "go on"), (3, Kind::Tell, "ok"), (4, Kind::User, "go on"), (6, Kind::User, "stop"), (9, Kind::Tell, "stopped"), (9, Kind::User, "go on")];
        let stays = |look, text| {
            let stays = before(log.iter().copied(), look, text);
            log.iter().zip(stays).filter(|(_, s)| *s).map(|((at, ..), _)| *at).collect::<Vec<_>>()
        };
        assert_eq!((stays(5, "go on"), stays(7, "stop"), stays(2, "go on")), (vec![1, 3], vec![1, 3, 4], vec![]));
        assert_eq!((stays(7, "like [Image 2]"), stays(20, "like [Image 2]").len()), (vec![1, 3, 4, 6], 6));
        // Sent during the look before: its reply came after, and stays.
        let busy = [(1, Kind::User, "mail?"), (3, Kind::User, "and news?"), (4, Kind::User, "quick"), (5, Kind::Tell, "no mail"), (8, Kind::Tell, "no news")];
        assert_eq!(before(busy.iter().copied(), 6, "and news?"), [true, false, false, true, false]);
    }

    fn note(text: &str) -> Value {
        json!({"t": "next", "text": text})
    }

    fn whole(t: &mut Transcript) -> String {
        t.checkpoint().to_string()
    }

    /// A session with a checkpoint and two changes, closed as by a crash.
    fn crashed(root: &Path) -> (String, PathBuf) {
        let mut s = Store::new(root, true);
        s.sent(5, "tidy my desktop");
        s.took();
        assert!(s.wants_checkpoint());
        s.checkpoint(&Transcript::new("", Ttl::Hour).checkpoint(), unread("tidy my desktop"));
        assert!(!s.wants_checkpoint());
        s.save(vec![note("one")], unread("tidy my desktop"));
        s.save(vec![note("two")], State { ended: Some("done".into()), ..unread("tidy my desktop") });
        assert_eq!(s.trouble(), None);
        (s.id.clone(), root.join(&s.id))
    }

    #[test]
    fn an_unused_session_leaves_nothing() {
        let root = Temp::new("cube-sessions-unused");
        let mut s = Store::new(&root, true);
        s.log(&Entry::new("", Kind::Info, "Send a message to start watching"));
        s.save(vec![note("x")], State::default());
        assert!(s.close(&Value::Null, State::default()).is_empty());
        assert!(!root.exists());
        // Nor does one that isn't to be saved.
        let mut s = Store::new(&root, false);
        s.sent(5, "hello");
        s.log(&Entry::new("", Kind::User, "hello"));
        assert!(s.work().is_none() && !root.exists());
        // Turned on, it is.
        s.set_on(true);
        assert!(s.wants_checkpoint() && list(&root)[0].title == "hello");
    }

    #[test]
    fn a_message_is_kept_from_the_moment_it_is_sent() {
        let root = Temp::new("cube-sessions-sent");
        let mut s = Store::new(&root, true);
        s.log(&Entry::new("", Kind::Info, "before"));
        s.log(&Entry::status("", Kind::Info, "about this run"));
        s.sent(5, "one\n  two");
        s.log(&Entry::status("", Kind::Error, "about this run"));
        s.log(&Entry::new("", Kind::Thought, "reasoning"));
        let id = s.id.clone();
        drop(s);
        let (mut s, l) = Store::open(&root, &id, true).unwrap();
        assert_eq!((l.state, s.title()), (unread("one\n  two"), "one two"));
        assert_eq!(l.log.iter().map(|e| e.text.as_str()).collect::<Vec<_>>(), ["before"]);
        // The engine reads it back as unread, and saves; another comes and is taken in.
        s.checkpoint(&Transcript::new("", Ttl::Hour).checkpoint(), unread("one"));
        s.sent(6, "three");
        s.took();
        let both = State { unread: vec![(5, "one".into()), (6, "three".into())], ..State::default() };
        s.save(vec![], both.clone());
        drop(s);
        assert_eq!(Store::open(&root, &id, true).unwrap().1.state, both, "each once");
    }

    #[test]
    fn a_line_cut_short_anywhere_still_loads() {
        let root = Temp::new("cube-sessions-torn");
        let (_, dir) = crashed(&root);
        let path = dir.join(CONTEXT);
        let bytes = fs::read(&path).unwrap();
        let start = bytes[..bytes.len() - 1].iter().rposition(|b| *b == b'\n').unwrap() + 1;
        for cut in start..bytes.len() {
            fs::write(&path, &bytes[..cut]).unwrap();
            let mut l = load(&dir).unwrap();
            assert_eq!(l.damaged, None, "cut at {cut}");
            let saved = whole(&mut l.transcript);
            assert!(saved.contains("one") && saved.contains("two"), "cut at {cut}: {saved}");
            assert!(l.state.unread.len() == 1 && l.last > 0);
            // Whole but for its newline, it counts.
            assert_eq!(l.state.ended.is_some(), cut == bytes.len() - 1, "cut at {cut}");
        }
    }

    #[test]
    fn a_damaged_line_ends_the_loading_and_stays_on_disk() {
        let root = Temp::new("cube-sessions-damaged");
        let (id, dir) = crashed(&root);
        let path = dir.join(CONTEXT);
        let text = fs::read_to_string(&path).unwrap().replace("\"two\"", "\"two");
        fs::write(&path, &text).unwrap();
        let (mut s, mut l) = Store::open(&root, &id, true).unwrap();
        let why = l.damaged.unwrap();
        assert!(why.contains("line 3 of"), "{why}");
        let saved = whole(&mut l.transcript);
        assert!(saved.contains("one") && !saved.contains("two"));
        assert_eq!(fs::read_to_string(&path).unwrap(), text, "untouched");
        assert!(s.wants_checkpoint());
        s.checkpoint(&l.transcript.checkpoint(), l.state);
        assert_eq!(s.trouble(), None);
        let kept = fs::read_dir(&dir).unwrap().flatten().find(|e| e.file_name().to_string_lossy().starts_with("context-damaged")).unwrap();
        assert_eq!(fs::read_to_string(kept.path()).unwrap(), text);
        assert!(load(&dir).unwrap().damaged.is_none());
    }

    #[test]
    fn a_checkpoint_that_was_being_written_changes_nothing() {
        let root = Temp::new("cube-sessions-replaced");
        let (id, dir) = crashed(&root);
        fs::write(dir.join("context.tmp"), "{\"v\":1,\"t\":\"checkpo").unwrap();
        let (mut s, l) = Store::open(&root, &id, true).unwrap();
        assert_eq!((l.damaged, l.state.ended), (None, Some("done".into())));
        s.checkpoint(&Transcript::new("later", Ttl::Hour).checkpoint(), State::default());
        assert_eq!((s.trouble(), load(&dir).unwrap().transcript.head.as_str()), (None, "later"));
    }

    /// A session of the version before, as that one wrote it, opens and goes on.
    #[test]
    fn a_session_from_before_replies_of_several_calls_opens() {
        let root = Temp::new("cube-sessions-v3");
        let dir = root.join("old");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(META), r#"{"v":3,"title":"old","created":1,"used":1,"model":"m","route":"r"}"#).unwrap();
        let turn = |id: u64| {
            json!({"id": id, "preface": "", "text": "Now.", "zoomed": false, "number": null, "gone": false,
                "reply": {"role": "assistant", "content": "", "tool_calls": [{"id": format!("c{id}"), "type": "function", "function": {"name": "shell", "arguments": "{}"}}]},
                "reply_chars": 100, "by": ["http://x", "m"], "call_id": format!("c{id}"), "call": "shell", "result": [], "done": id == 1})
        };
        let mut second = turn(2);
        (second["t"], second["v"], second["at"]) = ("turn".into(), 3.into(), 6.into());
        let lines = [
            json!({"t": "checkpoint", "transcript": {"head": "", "earlier": {"lines": [], "omitted": 0}, "turns": [turn(1)], "next": [], "calls": 1}, "state": {}, "v": 3, "at": 5}),
            second,
            json!({"t": "result", "text": "ran", "user": false, "turns": 1, "v": 3, "at": 7}),
        ]
        .map(|l| l.to_string());
        fs::write(dir.join(CONTEXT), lines.join("\n") + "\n").unwrap();
        let (_, l) = Store::open(&root, "old", true).unwrap();
        assert_eq!(l.damaged, None);
        assert_eq!(l.transcript.unfinished(), Some("shell"));
        let client = cube_llm::Client::new("http://x", "", "m");
        let m = l.transcript.messages(&client, "", &cube_llm::transcript::Look::default());
        let results: Vec<_> = m.iter().filter(|m| m["role"] == "tool").map(|m| (m["tool_call_id"].as_str().unwrap(), m["content"].as_str().unwrap())).collect();
        assert_eq!(results, [("c1", "(no result)"), ("c2", "ran")]);
    }

    #[test]
    fn a_newer_session_is_refused_and_left_alone() {
        let root = Temp::new("cube-sessions-newer");
        let (id, dir) = crashed(&root);
        let path = dir.join(CONTEXT);
        let old = fs::read_to_string(&path).unwrap();
        let newer = old.clone() + &format!("{{\"v\":{},\"at\":1,\"t\":\"hologram\"}}\n", VERSION + 1);
        fs::write(&path, &newer).unwrap();
        assert!(Store::open(&root, &id, true).err().unwrap().contains("newer"));
        assert_eq!(fs::read_to_string(&path).unwrap(), newer);
        fs::write(&path, &old).unwrap();
        let _ = fs::remove_file(dir.join("lock"));
        fs::write(dir.join(META), format!(r#"{{"v":{},"title":"t"}}"#, VERSION + 1)).unwrap();
        assert!(Store::open(&root, &id, true).err().unwrap().contains("newer"));
        assert!(rename(&root, &id, "x").is_err() && !dir.join("lock").exists());
    }

    #[test]
    fn one_cube_at_a_time_has_a_session() {
        let root = Temp::new("cube-sessions-lock");
        let (id, _) = crashed(&root);
        let (mut s, l) = Store::open(&root, &id, true).unwrap();
        assert!(Store::open(&root, &id, true).err().unwrap().contains("another Cube"));
        assert!(delete(&root, &id, None).is_err() && rename(&root, &id, "x").is_err());
        s.rename("Desktop").unwrap();
        s.close(&Value::Null, l.state);
        rename(&root, &id, " My   desktop ").unwrap();
        assert_eq!(Store::open(&root, &id, true).unwrap().0.title(), "My desktop");
        for bad in ["", "..", "../x", "a/b", "nope"] {
            assert!(Store::open(&root, bad, true).is_err() && delete(&root, bad, None).is_err(), "{bad:?}");
        }
    }

    /// Wait for a lock let go of: a process another test starts just then has
    /// a copy of it for a moment.
    fn released(dir: &Path) -> bool {
        (0..200).any(|_| !held(dir) || { std::thread::sleep(Duration::from_millis(5)); false })
    }

    #[test]
    fn others_see_the_command_that_runs() {
        let root = Temp::new("cube-sessions-running");
        let (id, dir) = crashed(&root);
        let (s, _) = Store::open(&root, &id, true).unwrap();
        s.running(Some("cargo test"));
        assert_eq!(runs(&root, &id).as_deref(), Some("cargo test"));
        s.running(None);
        assert_eq!(runs(&root, &id), None);
        // Killed while it ran: nothing runs.
        s.running(Some("cargo test"));
        drop(s);
        assert!(released(&dir));
        assert_eq!(runs(&root, &id), None);
        assert!(Store::open(&root, &id, true).is_ok() && !dir.join(RUNNING).exists());
    }

    #[test]
    fn a_session_moves_to_the_cube_that_asks() {
        let root = Temp::new("cube-sessions-take");
        let (id, dir) = crashed(&root);
        let (mut s, l) = Store::open(&root, &id, true).unwrap();
        assert!(held(&dir) && list(&root)[0].held && !s.asked_for());
        // It saves what it has and lets go: the other one has all of it.
        let mut state = Some(State { ended: Some("done".into()), ..l.state });
        let let_go = || {
            assert!(s.asked_for());
            s.close(&Value::Null, state.take().unwrap());
            true
        };
        let (mut s, l) = Store::take(&root, &id, true, let_go).unwrap();
        assert_eq!(l.state.ended.as_deref(), Some("done"));
        assert!(held(&dir) && !dir.join(TAKE).exists());
        // One that is only in memory can't move, and says so.
        s.set_on(false);
        let refuse = || !s.asked_for();
        assert!(Store::take(&root, &id, true, refuse).err().unwrap().contains("can't hand it over"));
        // Given up: nothing is left that asks.
        s.set_on(true);
        assert_eq!(Store::take(&root, &id, true, || false).err().unwrap(), HELD);
        assert!(!s.asked_for() && !dir.join(TAKE).exists());
        // Finding out who has a session never keeps it from being opened.
        drop(s);
        assert!(released(&dir) && Store::open(&root, &id, true).is_ok());
    }

    #[test]
    fn pasted_images_come_back() {
        let root = Temp::new("cube-sessions-images");
        let mut s = Store::new(&root, true);
        assert_eq!(s.next_image(), 1);
        s.sent(5, "like [Image 1]");
        let one: Arc<[u8]> = Arc::from(*b"one");
        assert_eq!(s.add_images("like [Image 1]", vec![(1, one.clone())]), "like [Image 1]");
        // Written in another session, where these numbers were free.
        let two = vec![(1, Arc::from(*b"two")), (2, Arc::from(*b"three"))];
        assert_eq!(s.add_images("[Image 1] or [Image 2]", two), "[Image 3] or [Image 2]");
        assert_eq!((s.trouble(), s.next_image()), (None, 4));
        s.checkpoint(&Transcript::new("", Ttl::Hour).checkpoint(), State::default());
        let id = s.id.clone();
        drop(s);
        let (s, _) = Store::open(&root, &id, true).unwrap();
        assert_eq!((s.next_image(), s.image(1), s.image(3).as_deref()), (4, Some(one.clone()), Some(&b"two"[..])));
        assert_eq!(s.image(4), None);
        // Not saved: in memory only.
        let root = Temp::new("cube-sessions-no-images");
        let mut s = Store::new(&root, false);
        s.sent(5, "[Image 1]");
        s.add_images("[Image 1]", vec![(1, one.clone())]);
        assert_eq!(s.image(1), Some(one));
        assert!(!root.exists());
    }

    #[test]
    fn deleting_can_keep_the_files() {
        // Not in the temporary folder, where sessions never are.
        let root = Temp(std::env::current_exe().unwrap().with_file_name(format!("cube-sessions-delete-{}", std::process::id())));
        let (id, dir) = crashed(&root);
        fs::create_dir_all(dir.join("work/sub")).unwrap();
        fs::write(dir.join("work/sub/notes.txt"), "hi").unwrap();
        // Theirs is somewhere else on a Mac.
        let private = crate::access::private(&dir.join("work"));
        assert_eq!(private.starts_with(&*root), !cfg!(target_os = "macos"));
        fs::create_dir_all(private.join("tmp")).unwrap();
        fs::write(private.join("tmp/made.txt"), "hi").unwrap();
        let listed = list(&root);
        assert_eq!((listed.len(), listed[0].files, listed[0].title.as_str()), (1, 2, "tidy my desktop"));
        assert!(listed[0].bytes > 2 && listed[0].used > 0);
        let keep = root.join("kept/files");
        delete(&root, &id, Some(&keep)).unwrap();
        assert_eq!(fs::read_to_string(keep.join("sub/notes.txt")).unwrap(), "hi");
        assert_eq!(fs::read_to_string(keep.join("tmp/made.txt")).unwrap(), "hi");
        assert!(!dir.exists() && !private.exists() && list(&root).is_empty());
    }

    #[test]
    fn a_full_disk_is_told_once() {
        let root = Temp::new("cube-sessions-full");
        // A file where the folder should be.
        fs::write(&*root, "").unwrap();
        let mut s = Store::new(&root, true);
        s.sent(5, "hello");
        s.log(&Entry::new("", Kind::User, "hello"));
        s.save(vec![note("x")], unread("hello"));
        assert!(s.trouble().is_some());
        s.sent(6, "more");
        assert_eq!((s.trouble(), s.work()), (None, None));
        s.close(&Value::Null, State::default());
        fs::remove_file(&*root).unwrap();
    }

    #[test]
    fn what_you_send_while_leaving_is_for_the_other_session() {
        let root = Temp::new("cube-sessions-leaving");
        let mut s = Store::new(&root, true);
        s.sent(5, "first");
        s.took();
        s.save(vec![], unread("first"));
        s.leave();
        s.log(&Entry::new("", Kind::Look, "still here"));
        s.sent(6, "second");
        s.log(&Entry::new("", Kind::User, "second"));
        let dir = root.join(&s.id);
        let texts = |dir: &Path| tail(&dir.join(HISTORY)).unwrap().into_iter().map(|e| e.text).collect::<Vec<_>>();
        assert_eq!(texts(&dir), ["still here"]);
        // It can't be opened after all.
        s.stay();
        s.save(vec![], unread("first"));
        assert_eq!(texts(&dir), ["still here", "second"]);
        assert_eq!(load(&dir).unwrap().state.unread, [(5, "first".to_string()), (6, "second".to_string())]);
        s.leave();
        s.sent(7, "third");
        assert_eq!(s.close(&Value::Null, unread("first")), [(6, "second".to_string()), (7, "third".to_string())]);
        assert_eq!(load(&dir).unwrap().state, unread("first"));
    }

    #[test]
    fn the_newest_history_comes_back_marked() {
        let root = Temp::new("cube-sessions-history");
        fs::create_dir_all(&*root).unwrap();
        let path = root.join(HISTORY);
        let now = clock::now_ms();
        let entry = |n: u64, at: u64| line(json!({"kind": "tell", "text": format!("{n} {}", "x".repeat(300))}), at);
        let mut bytes: Vec<u8> = (0..700).flat_map(|n| entry(n, now - 3 * 86_400_000)).collect();
        bytes.extend(b"{\"v\":1,\"at\":3,\"ki\n");
        bytes.extend(entry(700, now));
        bytes.extend(b"{\"v\":1,\"at\"");
        fs::write(&path, bytes).unwrap();
        let log = tail(&path).unwrap();
        assert_eq!(log.len(), LOG_KEPT + 2, "and a line for each of two days");
        assert!(log.iter().all(|e| e.restored));
        assert_eq!((log[0].kind, log[0].text.as_str()), (Kind::Info, clock::date(now - 3 * 86_400_000).as_str()));
        assert!(log[1].text.starts_with("201 ") && log.last().unwrap().text.starts_with("700 "));
        // What is added next starts on a line of its own.
        let mut f = open_lines(&path).unwrap();
        f.write_all(&entry(701, now)).unwrap();
        assert!(tail(&path).unwrap().last().unwrap().text.starts_with("701 "));
        assert!(tail(&root.join("none")).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn only_you_can_read_it() {
        use crate::testing::mode;
        let root = Temp::new("cube-sessions-private");
        let (id, dir) = crashed(&root);
        Store::open(&root, &id, true).unwrap().0.log(&Entry::new("", Kind::Tell, "x"));
        assert_eq!((mode(&root), mode(&dir)), (0o700, 0o700));
        for f in [CONTEXT, HISTORY, "meta.json", "lock"] {
            assert_eq!(mode(&dir.join(f)), 0o600, "{f}");
        }
    }

    #[test]
    fn an_older_cubes_messages_become_a_session() {
        let root = Temp::new("cube-sessions-import");
        let said = vec![("14:02:11".to_string(), "watch my mail".to_string()), ("14:03:00".into(), "and be brief".into())];
        let id = import(&root, &said, Some("done".into()), 1_766_000_000_000).unwrap();
        let (s, l) = Store::open(&root, &id, true).unwrap();
        assert_eq!((s.title(), l.state.earlier, l.state.ended, l.state.closed), ("watch my mail", said.clone(), Some("done".into()), Some(1_766_000_000_000)));
        drop(s);
        assert_eq!(last(&root), Some(id));
        let blocked = root.join("file");
        fs::write(&blocked, "").unwrap();
        assert!(import(&blocked, &said, None, 0).is_err());
    }
}
