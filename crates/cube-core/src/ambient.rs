//! Always-on mode: no task, only what you tell Cube. It works beside you, and
//! on the screen in your quiet moments, while you keep using the computer.
//!
//! Cube has no screen until the model calls `computer` or you run something
//! (`Sight`, lab 83): nothing is captured, and no window title is sent. It
//! gives the screen back with its next other tool, unless it watches (`idle`
//! with `watch`), and with your next message. In Active window it is also shown,
//! once, the first window you go to after you write (`Sight::Shown`): what you
//! wrote may be about it. While it has the screen, it looks only
//! at the window it works in: one you move to yourself isn't captured (except
//! in Displays). With `computer` off it never has it. Without a look, a
//! model call is a chat (below).
//!
//! The user and Cube share one screen, cursor and keyboard focus, so "the
//! user touched something" can't mean pause here (it would mean always
//! paused). Instead:
//!
//! - **Yield** (automatic, constant): Cube only acts after `quiet_secs`
//!   with no input from you, and drops the rest of a batch the moment you
//!   click or type. Your input always wins; Cube looks again later.
//! - **Hold** (automatic, resumes by itself): screen locked or asleep,
//!   secure input on (a password field), Cube's own terminal in front, a
//!   security rule's text on screen, no window, the hourly budget spent, an
//!   approval waiting, nothing said yet. Nothing is captured or sent while held,
//!   with one exception: what you write while Cube's own window is in front
//!   or it doesn't have the screen is answered at once, without a screenshot
//!   and without acting on screen (a chat). Shell commands need no screen: with
//!   the tool on, a chat runs them as a look does, and another chat reads
//!   what they gave. A wake that comes due is a chat there too.
//! - **Pause** (only you, until you resume): Esc in the TUI, a double tap
//!   of right Option anywhere, or Esc *while Cube is acting* (any other Esc
//!   belongs to your app). Nothing is captured or sent while paused; Cube
//!   only keeps noting which app and window you're in, for a run.
//!
//! Pausing takes effect at once, whatever Cube is doing: it is a switch
//! (`Pause`), not a message the engine reads when it gets to it. Whoever
//! takes your request flips it, and everything that waits reads it: a model
//! call or its retry ends (the look is dropped; what you said waits for the
//! next one), an open approval or question closes, a batch stops before its
//! next step, nothing is sent after a slow capture. The engine catches up
//! within a moment (log, state); the TUI shows the switch as soon as you
//! press the key. On resume the model is told it was paused.
//!
//! You talk to Cube at any time, paused or not: `Handle::say` logs a message the
//! moment you send it, stamped with that time, and its `Cmd::Say` puts it
//! in the inbox when the engine is next free, whoever sent it. There is no separate brief: what you say
//! is the brief. The next look reads it first and makes a look due right
//! away; afterwards it stays in the conversation, so an instruction keeps
//! applying, and when its look is dropped it moves to the conversation's head.
//!
//! All of it is a session, kept on disk (`sessions`): it can be opened again
//! and goes on where it ended, paused (`Session` says which one opens). The
//! engine saves when it takes in a message, after each model call and before
//! what it calls for runs, and after that. A call Cube stopped during is
//! never run again: the model hears that what it did is unknown.
//!
//! What the model decided before it read your message doesn't run: a call is
//! held back, a batch stops before its next step. A shell command that is
//! running goes on (`Engine::job`) while the model answers you (lab 70).
//!
//! To have something done now rather than answered, you *run* it
//! (`Handle::run`, Ctrl+R in the TUI): Cube skips the chat, brings back the
//! last app you were in that it may act on (`Shared::target`) and looks at
//! once. A chat whose answer is to act does the same, unless you're typing.
//! In Displays Cube brings nothing forward: it looks at the display as it is,
//! also with its own window in front, and the model clicks the app it wants
//! and stays there. Keys are refused while they would go to Cube's window.
//! With `computer` off there is nothing to do in that app: it stays where it
//! is, and a run from Cube's own window is answered like any message.
//!
//! The conversation (`Transcript`, lab 32) keeps every look, the model's
//! call with its reasoning, and what came of the call.
//!
//! With `agents` on, the model can hand off tasks to background agents
//! (`subagent`). Their results and messages come to it as a finished command's
//! output does. Everyone waits while the provider serves nobody (`holds`).
//!
//! While it watches, Cube looks when the view changes. It goes on too when you
//! write, and when the model's own timer comes due: `idle` and `computer` take an optional `wake` (minutes,
//! what to check), so a request in progress, like music
//! playing, is checked later. One wake at a time; a new one replaces it.
//!
//! After a reply, once nothing but you can move things on, the model is asked
//! in the same conversation for the message you may want to send next
//! (`Engine::suggest`). The TUI shows it in the empty message box.
//!
//! What the model writes is what you read (`words`): beside a call it goes on,
//! and in words alone it hands the turn to you. Nothing else is needed to
//! write to you, so it has no tool for that. Only where the request forces a
//! call (`Options::must_call`) does `TELL` carry the words.
//!
//! Nothing ends a conversation: once the work is done, words hand the turn to
//! you, end a watch, and Cube looks and spends nothing until you write or a
//! wake, command or agent brings the model back. A `wake` in 0 minutes cancels
//! the one that is set.

use std::cell::OnceCell;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::path::PathBuf;
use std::sync::Weak;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cube_llm::{Client, Piece};
use cube_llm::transcript::{Image, Look, Transcript, Write};
use platform::screen::{self, Frame};
use platform::{ax, input, overlay, session, watch};
use serde_json::{Value, json};

use crate::access::{self, Access};
use crate::sessions::{self, Loaded, Store};
use crate::diff::Edits;
use crate::edit::EDIT;
use crate::tools::Job;
use crate::agent::{self, BatchEnd, Ctx, DeadSpots, Observation, OnInput, Plan, Scope};
use crate::calls;
use crate::clock::{self, now_ms};
use crate::config::{Config, Role};
use crate::desk::{Acting, Who};
use crate::holds::Holds;
use crate::mentions::Attached;
use crate::images::{self, Pasted};
use crate::secrets;
use crate::repeats::{Circles, Repeats};
use crate::subagent::{self, AgentLog, Hub, Where};
use crate::worktree::{self, Made};

#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Info,
    /// What the model thought before it answered. Only for the TUI: not
    /// saved, nor sent to apps.
    Thought,
    Look,
    Idle,
    /// A batch of desktop actions.
    Act,
    Step,
    /// A shell command.
    Shell,
    /// What a shell command changed in the project it worked in, or the model
    /// with the edit tool.
    Edit,
    /// The other files it touched.
    Files,
    Tell,
    /// Why the model ended the conversation, in sessions from when it could.
    End,
    Yield,
    Hold,
    Pause,
    /// A background agent started, wrote or ended.
    Agent,
    /// Something you said to Cube.
    User,
    Error,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Thought => "thought",
            Self::Look | Self::Idle => "look",
            Self::Act => "actions",
            Self::Step => "step",
            Self::Shell => "shell",
            Self::Edit => "edits",
            Self::Files => "files",
            Self::Tell => "reply",
            Self::End => "ended",
            Self::Yield => "skip",
            Self::Hold => "hold",
            Self::Pause => "pause",
            Self::Agent => "agent",
            Self::User => "you",
            Self::Error => "error",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub clock: String,
    /// The same in ms since 1970.
    pub at: u64,
    pub kind: Kind,
    pub text: String,
    /// The face the character makes while saying it: one its pet listed.
    pub expression: Option<String>,
    /// What the TUI adds under the text once you open the entry.
    pub more: Option<String>,
    /// What `Kind::Edit` is about, line by line. The TUI has it in place of
    /// `more`.
    pub diff: Option<Arc<Edits>>,
    /// The background agent that did it. None: Cube itself.
    pub agent: Option<String>,
    /// From before this session was opened here: shown, but no news. It isn't
    /// spoken or sent to apps.
    pub restored: bool,
    /// About this run of Cube, not the conversation: shown, but not saved with
    /// the session, where every start would add it again.
    pub status: bool,
}

impl Entry {
    pub fn new(clock: impl Into<String>, kind: Kind, text: impl Into<String>) -> Self {
        Self { clock: clock.into(), at: now_ms(), kind, text: text.into(), expression: None, more: None, diff: None, agent: None, restored: false, status: false }
    }

    /// An entry about this run of Cube (`status`).
    pub fn status(clock: impl Into<String>, kind: Kind, text: impl Into<String>) -> Self {
        Self { status: true, ..Self::new(clock, kind, text) }
    }
}

/// What the model thinks while it answers, as far as it came. It becomes an
/// activity entry once that call ends.
#[derive(Default)]
pub struct Thinking(Option<Entry>);

impl Thinking {
    pub fn add(&mut self, piece: &str) {
        self.0.get_or_insert_with(|| Entry::new(clock(), Kind::Thought, "")).text.push_str(piece);
    }

    /// None while there is nothing to read.
    pub fn entry(&self) -> Option<&Entry> {
        self.0.as_ref().filter(|e| !e.text.trim().is_empty())
    }

    /// The call ended, or is sent again: what it thought, if anything.
    /// `whole`: the reasoning of the reply, which not every server streams.
    pub(crate) fn end(&mut self, whole: Option<&str>) -> Option<Entry> {
        if let Some(w) = whole.filter(|w| !w.trim().is_empty()) {
            self.0.get_or_insert_with(|| Entry::new(clock(), Kind::Thought, "")).text = w.into();
        }
        self.0.take().filter(|e| !e.text.trim().is_empty())
    }
}

#[derive(Clone, PartialEq, Debug, Default)]
pub enum State {
    #[default]
    Starting,
    Unavailable(String),
    WaitingForApp(String),
    /// Cube is bringing this app forward for a run.
    Switching(String),
    /// Paused by you; the reason says how.
    Paused(String),
    /// Only shown: you paused, and the engine is still ending what it was doing.
    Pausing,
    /// Only shown: you resumed, and the engine hasn't yet.
    Resuming,
    /// Held automatically; resumes when the reason goes away.
    Held(String),
    /// Cube doesn't see the screen, for this reason, and needs nothing from
    /// you: what you write is answered.
    Ready(String),
    /// Held until something in particular happens: why, and what it waits for.
    HeldUntil { why: String, until: String },
    /// The conversation stopped, for this reason: no looks until you write.
    /// You rewound it, or the model ended it when it still could.
    Ended(String),
    /// Nothing new on screen, or waiting for the next look.
    Watching,
    /// Watching, but the next look can't come before this (`min_look_secs`).
    Spacing(Instant),
    /// You're using the computer: Cube waits for a quiet moment.
    Yielding(IfBusy),
    /// A look: one model call with a screenshot of the view, as opposed to
    /// the small local captures that only check for changes.
    Looking(&'static str),
    /// A model call without a new screenshot, to read what you wrote in
    /// Cube's own window or what a command gave. What comes of it, a reply
    /// or another command, isn't known yet.
    Thinking,
    Approval,
    Question(String),
    /// Taking desktop actions.
    Acting,
    /// Running this shell command.
    Running(String),
}

/// What Cube does if the quiet moment it waits for doesn't come.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum IfBusy {
    /// It goes on waiting to look.
    Waits,
    /// It checks the screen at this time.
    ChecksAt(Instant),
    /// It looks as soon as the screen changes.
    LooksOnChange,
    /// It has steps to do, and drops them after a while.
    DropsSteps,
}

/// What Cube shows: the engine writes it, and the TUI, `cube ambient`'s
/// printer, the voice and the app socket read it, through `Board`.
#[derive(Default)]
pub struct Shared {
    pub state: State,
    pub front: String,
    /// Where a run goes (`Handle::run`): the last app you were in that Cube
    /// may act on. Empty until there is one, and in Displays.
    pub target: String,
    pub note: String,
    /// What the model thinks now, while Cube waits for its call.
    pub thinking: Thinking,
    /// The activity log: only added to, through `push_log`.
    log: VecDeque<Entry>,
    /// How many entries fell off the front of `log`: `log[i]` is entry
    /// number `log_dropped + i` for as long as it stays.
    log_dropped: u64,
    pub spent_hour: f64,
    pub spent_total: f64,
    /// The last call's endpoint didn't report its cost.
    pub cost_unknown: bool,
    /// Model calls with a screenshot.
    pub looks: usize,
    /// Shell commands started.
    pub commands: usize,
    /// The shell command that goes on while Cube does what `state` says: you
    /// wrote while it ran.
    pub background: Option<String>,
    /// Where the next shell command starts. None while the shell is off.
    pub folder: Option<PathBuf>,
    pub action_batches: usize,
    /// Tokens in the conversation now, and how many it may hold. None
    /// before the first look.
    pub context: Option<(u64, u64)>,
    /// An approval question waiting for y / s / n.
    pub pending: Option<Approval>,
    /// Those that wait for their turn, one shown at a time (`queue`).
    waiting: VecDeque<Approval>,
    /// The background agents, in the order they were started.
    pub agents: Vec<subagent::Shown>,
    /// Who has the computer, while an agent has it or waits for it.
    pub computer: Option<subagent::Computer>,
    pub input_closed: bool,
    /// What you told Cube that it still keeps, oldest first.
    pub said: crate::config::Said,
    /// How many of the last `said` Cube hasn't read yet.
    pub unread: usize,
    /// Where the conversation can go back to (`Handle::rewind`), oldest first.
    pub rewind_points: Vec<RewindPoint>,
    /// What you sent that the engine hasn't taken in yet, oldest first:
    /// it comes after `said`, and is unread too.
    pub sent: crate::config::Said,
    pub model: String,
    /// The model's pending wake: (clock time it's due, what to check).
    pub wake: Option<(String, String)>,
    /// The pause switch: the TUI flips it on Esc, without waiting for the engine.
    pub pause: Arc<Pause>,
    /// What the microphone is doing; cube-cli's voice writes it.
    pub hearing: Hearing,
    /// Cube's words are being said aloud.
    pub speaking: bool,
    /// A next message the model wrote for you, to take or leave: Cube waits
    /// for you to write. Gone once you do.
    pub suggestion: Option<String>,
    /// A message box is there to show `suggestion`: without one none is made.
    pub suggests: bool,
    /// Who the latest replies are from: a connected pet's character, by
    /// name. None: Cube itself.
    pub character: Option<String>,
    /// The session open: it saves the log as it grows.
    store: Arc<Mutex<Store>>,
}

/// A look that read something from you, and is still in the conversation:
/// it can go back to before that. Messages read together go together.
#[derive(Clone, Debug, PartialEq)]
pub struct RewindPoint {
    /// Names the look, by its time (ms since 1970).
    pub look: u64,
    /// When you sent the first of them, with the date unless it was today.
    pub clock: String,
    pub texts: Vec<String>,
}

/// What the microphone is doing.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Hearing {
    #[default]
    Off,
    /// About to listen, or downloading Whisper the first time.
    Preparing,
    /// Recording until you pause.
    Listening,
    /// Turning what you said into text.
    Transcribing,
}

impl Hearing {
    pub fn label(self) -> &'static str {
        match self {
            Hearing::Off => "off",
            Hearing::Preparing => "preparing",
            Hearing::Listening => "listening",
            Hearing::Transcribing => "transcribing",
        }
    }
}

impl Shared {
    /// Add to the activity log, keeping the newest `LOG_KEPT` entries.
    pub fn push_log(&mut self, e: Entry) {
        self.store().log(&e);
        self.log.push_back(e);
        self.trim_log();
    }

    /// The model's reasoning ended (`Thinking::end`): it goes in the log.
    fn end_thinking(&mut self, whole: Option<&str>) {
        if let Some(e) = self.thinking.end(whole) {
            self.push_log(e);
        }
    }

    /// The session open. Never lock `Shared` while holding this.
    fn store(&self) -> std::sync::MutexGuard<'_, Store> {
        self.store.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Where the session's agents are kept, if it is saved.
    pub(crate) fn agents_dir(&self) -> Option<PathBuf> {
        self.store().agents()
    }

    /// Ask this once it is its turn: `first`, or after those that wait.
    pub(crate) fn queue(&mut self, a: Approval, first: bool) {
        if first { self.waiting.push_front(a) } else { self.waiting.push_back(a) }
        self.next_approval();
    }

    /// The approval `id` is answered, or no longer wanted.
    pub(crate) fn withdraw(&mut self, id: u64) {
        self.waiting.retain(|a| a.id != id);
        if self.pending.as_ref().is_some_and(|a| a.id == id) {
            self.pending = None;
        }
        self.next_approval();
    }

    /// Whether an answer would reach a question. On the way to another session
    /// it wouldn't: what you send then is for that one.
    fn question_open(&self) -> bool {
        matches!(self.state, State::Question(_)) && !self.store().leaving()
    }

    /// Cube's own question comes before any approval: one that is shown goes
    /// back in line, and none comes until the question is closed.
    fn next_approval(&mut self) {
        if matches!(self.state, State::Question(_)) {
            if let Some(a) = self.pending.take() {
                self.waiting.push_front(a);
            }
        } else if self.pending.is_none() {
            self.pending = self.waiting.pop_front();
        }
    }

    /// The id and title of the session open. The title is empty until you say something.
    pub fn session(&self) -> (String, String) {
        let store = self.store();
        (store.id().into(), store.title().into())
    }

    /// Whether nothing was said in the session open now.
    pub fn is_new(&self) -> bool {
        self.said.is_empty() && self.sent.is_empty() && self.session().1.is_empty()
    }

    fn trim_log(&mut self) {
        while self.log.len() > LOG_KEPT {
            self.log.pop_front();
            self.log_dropped += 1;
        }
    }

    /// The activity log, oldest first: `log()[i]` is entry number `log_dropped() + i`.
    pub fn log(&self) -> &VecDeque<Entry> {
        &self.log
    }

    /// How many entries fell off the front of the log.
    pub fn log_dropped(&self) -> u64 {
        self.log_dropped
    }

    /// Drop the oldest entry, as if newer ones pushed it out: for tests of
    /// what numbers the log.
    #[doc(hidden)]
    pub fn drop_oldest(&mut self) {
        if self.log.pop_front().is_some() {
            self.log_dropped += 1;
        }
    }

    /// Show another session: its log, `restored`, then the entries from `from`
    /// on, which came after it was asked for. What was spent still counts.
    /// Numbers only go up, so readers miss nothing new.
    fn show_session(&mut self, restored: Vec<Entry>, from: u64) {
        let from = from.max(self.log_dropped).min(self.log_end());
        let kept = self.log.split_off((from - self.log_dropped) as usize);
        // With nothing before them, the kept entries keep their numbers.
        self.log_dropped = if restored.is_empty() { from } else { from + kept.len() as u64 };
        self.log = restored.into_iter().chain(kept).collect();
        self.trim_log();
        self.note.clear();
        self.thinking = Thinking::default();
        self.suggestion = None;
        (self.looks, self.commands, self.action_batches, self.context) = (0, 0, 0, None);
    }

    /// Where the entries of a session asked for at entry `asked` start: with
    /// the first thing you sent since.
    fn sent_since(&self, asked: u64) -> u64 {
        self.entries_from(asked).find(|(_, e)| e.kind == Kind::User).map_or(self.log_end(), |(n, _)| n)
    }

    /// The number the next log entry gets.
    pub fn log_end(&self) -> u64 {
        self.log_dropped + self.log.len() as u64
    }

    /// The entries numbered `from` on that are still in the log, numbered.
    pub fn entries_from(&self, from: u64) -> impl Iterator<Item = (u64, &Entry)> {
        let skip = from.saturating_sub(self.log_dropped) as usize;
        self.log.iter().enumerate().skip(skip).map(|(i, e)| (self.log_dropped + i as u64, e))
    }

    /// The state as you see it: a pause or resume shows the moment you ask,
    /// before the engine catches up.
    pub fn shown_state(&self) -> State {
        match (self.pause.is_on(), &self.state) {
            (true, State::Paused(_) | State::Unavailable(_) | State::Starting) => self.state.clone(),
            (true, _) => State::Pausing,
            (false, State::Paused(_)) => State::Resuming,
            // A background agent's: Cube itself may be busy with something else.
            (false, _) if self.pending.is_some() => State::Approval,
            (false, _) if self.agents.iter().any(|a| a.doing == subagent::Doing::Acting) => State::Acting,
            (false, st) => st.clone(),
        }
    }
}

/// How many activity entries `Shared` keeps.
pub(crate) const LOG_KEPT: usize = 500;

/// `Shared` behind its lock, counting the changes made to it: every write
/// through `lock` counts, so each reader (the TUI, the app socket, the
/// voice, `cube ambient`'s printer) tells what changed by comparing
/// `version` with the last one it saw.
pub struct Board {
    shared: Mutex<Shared>,
    version: AtomicU64,
    /// `Shared::pause`: switched without the lock, counted all the same.
    pause: Arc<Pause>,
}

impl Default for Board {
    fn default() -> Self {
        Self::new(Shared::default())
    }
}

impl Board {
    pub fn new(shared: Shared) -> Self {
        let pause = shared.pause.clone();
        Self { shared: Mutex::new(shared), version: AtomicU64::new(1), pause }
    }

    /// Read or change what Cube shows. A thread that panicked holding it
    /// left it readable: what it shows is still the best there is.
    pub fn lock(&self) -> Guard<'_> {
        Guard { shared: self.shared.lock().unwrap_or_else(|e| e.into_inner()), version: &self.version, wrote: false }
    }

    /// Counts up with each change, pausing and resuming included.
    pub fn version(&self) -> u64 {
        self.version.load(Ordering::SeqCst) + self.pause.flips.load(Ordering::SeqCst)
    }

    /// Count a change without making one: everything shown again.
    pub fn touch(&self) {
        self.version.fetch_add(1, Ordering::SeqCst);
    }
}

/// `Shared`, locked. Taking it mutably counts as a change once it's let go.
pub struct Guard<'a> {
    shared: std::sync::MutexGuard<'a, Shared>,
    version: &'a AtomicU64,
    wrote: bool,
}

impl std::ops::Deref for Guard<'_> {
    type Target = Shared;
    fn deref(&self) -> &Shared {
        &self.shared
    }
}

impl std::ops::DerefMut for Guard<'_> {
    fn deref_mut(&mut self) -> &mut Shared {
        self.wrote = true;
        &mut self.shared
    }
}

impl Drop for Guard<'_> {
    fn drop(&mut self) {
        // Still locked here: a reader that sees the new version sees the change.
        if self.wrote {
            self.version.fetch_add(1, Ordering::SeqCst);
        }
    }
}

/// How Cube was paused when it starts paused.
const STARTUP: &str = "startup";
/// And when you open an older session.
const OPENED: &str = "session opened";
/// Why nothing happens after going back, until you write.
const REWOUND: &str = "Rewound. Write to go on.";
/// How a pause by a security rule's Stop is marked.
pub const SECURITY_PAUSE: &str = "a security rule";

/// Why nothing is compacted while paused: that takes a model call.
pub const COMPACT_PAUSED: &str = "Resume Cube first, then /compact";

/// What a model call answers when pausing ended it.
const LOOK_PAUSED: &str = "Model request stopped: Cube was paused, or its session opened in another Cube";

/// How often the engine's side looks whether another Cube asks for the session.
const TAKE_POLL: Duration = Duration::from_millis(250);

/// How often the gesture thread reads the gesture's counter.
const GESTURE_POLL: Duration = Duration::from_millis(20);

/// Pause, as you set it. Any thread flips it the moment you ask (the TUI on
/// Esc, the gesture thread, the engine on Esc during actions); the engine
/// reads it wherever it waits.
#[derive(Default)]
pub struct Pause {
    pub(crate) on: Arc<AtomicBool>,
    /// How it was last switched: "Esc in Cube", the gesture, …
    how: Mutex<String>,
    /// How many times it was switched: part of `Board::version`, so what
    /// shows the switch redraws at once, before the engine catches up.
    pub(crate) flips: AtomicU64,
}

impl Pause {
    pub fn is_on(&self) -> bool {
        self.on.load(Ordering::SeqCst)
    }

    pub fn how(&self) -> String {
        self.how.lock().unwrap().clone()
    }

    /// Switch it on or off; false if it already was.
    pub fn set(&self, on: bool, how: &str) -> bool {
        let mut h = self.how.lock().unwrap();
        let changed = self.on.swap(on, Ordering::SeqCst) != on;
        if changed {
            *h = how.into();
            self.flips.fetch_add(1, Ordering::SeqCst);
        }
        changed
    }

    /// Pause, or resume; true if now paused.
    pub fn toggle(&self, how: &str) -> bool {
        let mut h = self.how.lock().unwrap();
        *h = how.into();
        // Switched first: whoever sees the new count sees the new state.
        let on = !self.on.fetch_xor(true, Ordering::SeqCst);
        self.flips.fetch_add(1, Ordering::SeqCst);
        on
    }
}

/// Turn the pause gesture into the switch, for as long as it is in use.
fn follow_gesture(pause: Weak<Pause>) {
    let mut seen = watch::pause_taps();
    loop {
        std::thread::sleep(GESTURE_POLL);
        let Some(p) = pause.upgrade() else { return };
        let taps = watch::pause_taps();
        if taps.wrapping_sub(seen) % 2 == 1 {
            p.toggle(crate::os::PAUSED_BY_GESTURE);
        }
        seen = taps;
    }
}

/// Tell the engine when another Cube is to open the session, for as long as
/// anyone can tell it something.
fn follow_takers(shared: Weak<Board>, tx: Weak<Sender<Cmd>>, wanted: Arc<AtomicBool>) {
    loop {
        std::thread::sleep(TAKE_POLL);
        let (Some(shared), Some(tx)) = (shared.upgrade(), tx.upgrade()) else { return };
        notice_taker(&shared, &tx, &wanted);
    }
}

/// If another Cube asks for the session, what is going on in it ends (`wanted`),
/// what you send from now on is for a new one, and the engine hands it over.
fn notice_taker(shared: &Board, tx: &Sender<Cmd>, wanted: &AtomicBool) {
    let s = shared.lock();
    let mut store = s.store();
    // Being left, it is let go anyway.
    if store.leaving() || !store.asked_for() {
        return;
    }
    store.leave();
    wanted.store(true, Ordering::SeqCst);
    let _ = tx.send(Cmd::HandOver { id: store.id().into(), asked: s.log_end() });
}

#[derive(Clone, PartialEq, Eq)]
pub struct Approval {
    /// Answers name it: one for an approval that has closed is dropped.
    pub id: u64,
    pub scope: ApprovalScope,
    /// It names the agent too, if it is one's.
    pub question: String,
    /// The background agent that asks. None: Cube itself.
    pub agent: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ApprovalScope {
    /// A command, or an image to show the model, where nothing limits commands.
    ShellCommand,
    /// A command, an image or an agent's folder that needs more than is open.
    Access,
    /// A host that a command which is running wants to reach. Its answer goes
    /// to the hub, whoever's command it is: the engine is waiting for that.
    Network,
    /// A command that names what `secrets` hid, and all else it needs. Each one
    /// asks, whatever you allowed for the session.
    Secret,
}

/// The answers to an approval: the key, and what it does.
pub const CHOICES: [(char, &str); 3] = [('y', "Allow once"), ('s', "Allow all this session"), ('n', "Decline")];

impl ApprovalScope {
    /// The answers it takes.
    pub fn choices(self) -> &'static [(char, &'static str)] {
        const ONCE: [(char, &str); 2] = [CHOICES[0], CHOICES[2]];
        if self == Self::Secret { &ONCE } else { &CHOICES }
    }

    /// `choice` as one of its keys, in any case; None if it isn't one.
    pub fn key(self, choice: char) -> Option<char> {
        let c = choice.to_ascii_lowercase();
        self.choices().iter().any(|&(k, _)| k == c).then_some(c)
    }
}

/// Why Cube stays in its folder (`Handle::work_in`).
pub const NOT_NEW: &str = "The folder can only change in a new session. Type /clear to start one.";

pub const APPROVAL_TIMEOUT: Duration = Duration::from_secs(120);

/// What a `Handle` sends the engine. Pausing isn't a command: it's
/// `Pause`, switched where you ask.
pub enum Cmd {
    Quit,
    Config(Box<Config>),
    /// Reply to the approval with this id, if it's still open.
    Answer(u64, char),
    Reply(String, Vec<Pasted>),
    /// Something the user tells Cube: what to do, a correction, a question;
    /// when it was sent (ms since 1970); and the images it mentions that
    /// aren't in the session yet. Made by `Handle::say`, which logs it.
    Say(String, u64, Vec<Pasted>),
    /// Do it now (`Handle::run`): what the user wrote, if anything, and
    /// when; then back to the app they were in, and a look.
    Run(Option<String>, Instant, Vec<Pasted>),
    /// Start a new session; and the number the next log entry had when
    /// asked. What the user sent since is for the new one.
    New(u64),
    /// The same with the session of this id.
    Open(String, u64),
    /// Go on in a new session from before this look, one of
    /// `Shared::rewind_points`; and the number the next log entry had.
    Rewind { look: u64, asked: u64 },
    /// Work in this folder, as if Cube had been started there. Only in a
    /// session nothing was said in.
    WorkIn(PathBuf),
    /// Summarize the conversation now, keeping this in particular.
    Compact(Option<String>),
    /// Delete the session open now, for a new one; and where to move the
    /// files its commands left, to keep them.
    Delete { id: String, keep: Option<PathBuf>, asked: u64 },
    /// Another Cube is to open the session `id`: save it, let it go, and go
    /// on in a new one; and the number the next log entry had.
    HandOver { id: String, asked: u64 },
}

/// What a connected app shows the user itself: Cube doesn't notify for it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Notice {
    /// What the model writes to you.
    Reply,
    Question,
    Approval,
}

/// Who Cube is to the user while a pet that brings one is connected. It is
/// how Cube writes to them, never what it does or when it looks.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Character {
    pub name: String,
    /// Who they are and how they talk, in the pet author's words.
    pub persona: String,
    /// The faces the pet can make: the model picks one for each message.
    /// None listed: it isn't asked to.
    pub expressions: Vec<String>,
}

impl Character {
    /// The face a message starts with ("[glad] Hi."), as the pet spells it,
    /// and the message without it. Other brackets are the message's own.
    fn face<'a>(&self, text: &'a str) -> (Option<String>, &'a str) {
        let tag = text.trim_start().strip_prefix('[').and_then(|t| t.split_once(']'));
        match tag.and_then(|(said, rest)| Some((self.listed(said)?, rest.trim_start()))) {
            Some((face, rest)) if !rest.is_empty() => (Some(face), rest),
            _ => (None, text),
        }
    }

    /// The expression in a question's arguments.
    fn expression(&self, args: &Value) -> Option<String> {
        self.listed(args["expression"].as_str()?)
    }

    /// This expression as the pet spells it. None for one it didn't list:
    /// models leave it out or make one up (lab 66).
    fn listed(&self, said: &str) -> Option<String> {
        self.expressions.iter().find(|e| e.eq_ignore_ascii_case(said.trim())).cloned()
    }
}

/// What the model hears when someone else writes to the user from now on.
/// Without it, it goes on in the voice of its earlier replies (lab 66).
fn takeover(was: Option<&Character>, now: Option<&Character>) -> Option<String> {
    let (was, now) = (was.map(|c| c.name.as_str()), now.map(|c| c.name.as_str()));
    if was == now {
        return None;
    }
    let change = match (was, now) {
        (Some(w), Some(n)) => format!("{n} has taken over from {w}"),
        (Some(w), None) => format!("{w} has left"),
        (None, n) => format!("{} is here", n.unwrap_or_default()),
    };
    Some(format!("{change}: from now on you write to the user as {}.", now.unwrap_or("Cube")))
}

/// An app connected to Cube (a pet, a voice loop). Its windows count as
/// Cube's own: left out of captures and actions, and Cube holds while one
/// has focus, as for its terminal.
#[derive(Clone, Debug, Default)]
pub struct Frontend {
    /// Unique while connected, to remove it when it goes.
    pub id: u64,
    pub pid: Option<i32>,
    pub shows: Vec<Notice>,
    /// Who Cube writes to the user as while this app is connected.
    pub character: Option<Character>,
    /// It says Cube's replies aloud itself: Cube's own voice stays quiet.
    pub speaks: bool,
}

/// What every frontend holds (the TUI, `cube ambient`, the voice, each
/// connected app): what Cube shows, and the ways to tell it something.
/// Whoever asks, the same rules apply here: an answer only to the open
/// approval and with one of its keys, a reply only to an open question.
#[derive(Clone)]
pub struct Handle {
    pub shared: Arc<Board>,
    tx: Arc<Sender<Cmd>>,
    /// The same switch as `Shared::pause`: flip it where the user asks.
    pub pause: Arc<Pause>,
    /// The apps connected now, the last to say hello last.
    pub frontends: Arc<Mutex<Vec<Frontend>>>,
    abort: Arc<AtomicBool>,
    agents: Arc<Hub>,
}

/// A new `Handle`, and the commands it sends for `Link::new`.
pub fn channel() -> (Handle, Receiver<Cmd>) {
    let (tx, rx) = std::sync::mpsc::channel();
    let shared = Arc::new(Board::default());
    let pause = shared.lock().pause.clone();
    let (frontends, abort): (Arc<Mutex<Vec<Frontend>>>, Arc<AtomicBool>) = Default::default();
    let agents = Hub::new(shared.clone(), pause.clone(), abort.clone(), frontends.clone());
    (Handle { shared, tx: Arc::new(tx), pause, frontends, abort, agents }, rx)
}

impl Handle {
    fn send(&self, cmd: Cmd) -> Result<(), String> {
        self.tx.send(cmd).map_err(|_| "Cube has stopped".to_string())
    }

    /// What you wrote, before anything else has it: its secrets hidden
    /// (`secrets`), and those of `images` that it mentions put in the session, so
    /// a crash doesn't lose them; the text has their numbers there. On the way
    /// to another session they go with the message instead (`Engine::hear`).
    fn keep(&self, text: &str, images: &[Pasted]) -> (String, Vec<Pasted>) {
        let text = &secrets::hide(text).0;
        let numbers = images::mentioned(text);
        let images: Vec<_> = images.iter().filter(|(n, _)| numbers.contains(n)).cloned().collect();
        let s = self.shared.lock();
        let mut store = s.store();
        if store.leaving() { (text.into(), images) } else { (store.add_images(text, images), vec![]) }
    }

    /// Something you tell Cube, as you send it: it goes in the activity log
    /// at once, stamped with now, while the engine may be busy with a call
    /// or a plan; the engine takes it in when it is next free. False for
    /// blank text.
    pub fn say(&self, text: &str) -> Result<bool, String> {
        self.say_with(text, &[])
    }

    /// The number the next image pasted gets, for its `images::marker`.
    pub fn next_image(&self) -> u32 {
        self.shared.lock().store().next_image()
    }

    /// `say`, with the images whose markers are in the text.
    pub fn say_with(&self, text: &str, images: &[Pasted]) -> Result<bool, String> {
        let text = text.trim();
        if text.is_empty() {
            return Ok(false);
        }
        let (text, images) = self.keep(text, images);
        let at = self.show_sent(&text);
        self.send(Cmd::Say(text, clock::ms_at(at), images))?;
        Ok(true)
    }

    /// Have it done now: as `say`, but with no answer from Cube's window
    /// first. Cube brings back the app you were in (`Shared::target`) and
    /// looks at once. Blank text runs what you said before. False if
    /// nothing was ever said. With `computer` off, Cube's window is answered
    /// in after all, and no app is brought back.
    pub fn run(&self, text: &str) -> Result<bool, String> {
        self.run_with(text, &[])
    }

    /// `run`, with the images whose markers are in the text.
    pub fn run_with(&self, text: &str, images: &[Pasted]) -> Result<bool, String> {
        let text = text.trim();
        if text.is_empty() {
            let s = self.shared.lock();
            if s.said.is_empty() && s.sent.is_empty() {
                return Ok(false);
            }
            drop(s);
            self.agents.you_wrote();
            self.send(Cmd::Run(None, Instant::now(), vec![]))?;
            return Ok(true);
        }
        let (text, images) = self.keep(text, images);
        let at = self.show_sent(&text);
        self.send(Cmd::Run(Some(text), at, images))?;
        Ok(true)
    }

    /// Log what you sent and show it as sent, stamped with now, which it returns.
    fn show_sent(&self, text: &str) -> Instant {
        self.agents.you_wrote();
        let at = Instant::now();
        let e = Entry::new(clock_at(at), Kind::User, text);
        let mut s = self.shared.lock();
        s.sent.push((e.clock.clone(), e.text.clone()));
        s.store().sent(clock::ms_at(at), text);
        s.push_log(e);
        s.suggestion = None;
        at
    }

    /// Whether a connected app says Cube's replies aloud.
    pub fn app_speaks(&self) -> bool {
        self.frontends.lock().unwrap().iter().any(|f| f.speaks)
    }

    /// Whether Cube is asking you a question now.
    pub fn question_open(&self) -> bool {
        self.shared.lock().question_open()
    }

    /// Answer Cube's open question; empty declines it. Only to an open
    /// question: a reply queued meanwhile would answer the next one.
    pub fn reply(&self, text: &str) -> Result<(), String> {
        self.reply_with(text, &[])
    }

    /// `reply`, with the images whose markers are in the text.
    pub fn reply_with(&self, text: &str, images: &[Pasted]) -> Result<(), String> {
        const CLOSED: &str = "no question is open";
        if !self.question_open() {
            return Err(CLOSED.into());
        }
        let (text, images) = self.keep(text.trim(), images);
        // Sent under the lock that closes the question: what is taken here,
        // `put_question` still reads.
        let s = self.shared.lock();
        if !s.question_open() {
            return Err(CLOSED.into());
        }
        self.send(Cmd::Reply(text, images))
    }

    /// What you typed or said, where it belongs: the answer to an open
    /// question, else a message.
    pub fn input(&self, text: &str) -> Result<(), String> {
        // It may close just now: then it is a message.
        if self.question_open() && self.reply(text).is_ok() { Ok(()) } else { self.say(text).map(drop) }
    }

    /// Answer the approval `id` with `choice`, one of its keys (any case).
    /// Only the open approval: an answer can't wait for the next one, or
    /// stand for a choice it doesn't offer.
    pub fn answer(&self, id: u64, choice: char) -> Result<(), String> {
        let open = self.shared.lock().pending.clone().filter(|a| a.id == id);
        let Approval { scope, agent, .. } = open.ok_or_else(|| format!("approval {id} isn't open"))?;
        let key = scope.key(choice).ok_or_else(|| {
            let keys: Vec<String> = scope.choices().iter().map(|(k, _)| format!("{k:?}")).collect();
            format!("the choice must be one of {}", keys.join(", "))
        })?;
        self.agents.you_wrote();
        if agent.is_some() || scope == ApprovalScope::Network {
            self.agents.answer(id, key);
            return Ok(());
        }
        self.send(Cmd::Answer(id, key))
    }

    /// Stop a background agent. Its conversation is kept, and Cube hears that
    /// you did.
    pub fn stop_agent(&self, name: &str) -> Result<(), String> {
        self.agents.stop_for_user(name)
    }

    /// All that was changed in this session, by Cube and its agents: the
    /// entries with a diff, oldest first. From disk where the session is
    /// saved, as the log keeps only the newest. With the number of the next
    /// log entry, which isn't among them.
    pub fn edits(&self) -> (Vec<Entry>, u64) {
        let (past, next, kept) = {
            let s = self.shared.lock();
            let past = s.store().past_lines();
            // Only then: it copies them.
            let kept = past.is_none().then(|| s.log().iter().filter(|e| e.diff.is_some()).cloned().collect());
            (past, s.log_end(), kept)
        };
        (kept.unwrap_or_else(|| past.map(sessions::edits_in).unwrap_or_default()), next)
    }

    /// What a background agent did: the newest `LOG_KEPT` entries, less those
    /// you had. `had`: which log that was (`AgentLog::of`) and the number of the
    /// next entry in it; (0, 0) for all.
    pub fn agent_log(&self, name: &str, had: (u64, u64)) -> AgentLog {
        self.agents.log_of(name, had)
    }

    /// Summarize the conversation now, not once it is too long; with `focus`,
    /// keeping that in particular. The log says what came of it.
    pub fn compact(&self, focus: Option<&str>) -> Result<(), String> {
        self.send(Cmd::Compact(focus.map(|f| secrets::hide(f).0)))
    }

    /// Work in `folder` (`folders::resolve`), as if Cube had been started
    /// there, in this session and those after it. Only before anything is
    /// said in this one: the model is told once where it works.
    pub fn work_in(&self, folder: &std::path::Path) -> Result<(), String> {
        if !self.shared.lock().is_new() {
            return Err(NOT_NEW.into());
        }
        self.send(Cmd::WorkIn(folder.into()))
    }

    /// Start a new session. The one open now is kept, if sessions are saved.
    pub fn new_session(&self) -> Result<(), String> {
        let asked = self.leave();
        self.send(Cmd::New(asked))
    }

    /// Open the session `id` instead of this one, paused. If another Cube has
    /// it open, that one saves it and lets it go first. If it can't be opened, Cube stays in this one and says why in the log.
    pub fn open_session(&self, id: &str) -> Result<(), String> {
        if self.session().0 == id {
            return Ok(());
        }
        let asked = self.leave();
        self.send(Cmd::Open(id.into(), asked))
    }

    /// Go back to before the messages of this look (`Shared::rewind_points`),
    /// in a new session: the one open now stays as it is, if sessions are
    /// saved. Only the conversation goes back, not what was done. Cube then
    /// waits for you to write. If it can't be done, Cube stays in this one
    /// and says why in the log.
    pub fn rewind(&self, look: u64) -> Result<(), String> {
        let asked = self.leave();
        self.send(Cmd::Rewind { look, asked })
    }

    /// What you send from now on is for another session.
    fn leave(&self) -> u64 {
        let s = self.shared.lock();
        s.store().leave();
        s.log_end()
    }

    /// See `Shared::session`.
    pub fn session(&self) -> (String, String) {
        self.shared.lock().session()
    }

    /// The saved sessions, last used first. It reads the disk.
    pub fn sessions(&self) -> Vec<sessions::Listed> {
        sessions::list(&self.sessions_root())
    }

    fn sessions_root(&self) -> PathBuf {
        self.shared.lock().store().root()
    }

    /// The shell command that another Cube runs in the session `id` now:
    /// opening the session here stops it.
    pub fn runs_elsewhere(&self, id: &str) -> Option<String> {
        let (open, root) = (self.session().0, self.sessions_root());
        if open == id { None } else { sessions::runs(&root, id) }
    }

    pub fn rename_session(&self, id: &str, title: &str) -> Result<(), String> {
        if title.trim().is_empty() {
            return Err("a session needs a title".into());
        }
        let title = &secrets::hide(title).0;
        let root = {
            let s = self.shared.lock();
            let mut store = s.store();
            if store.id() == id {
                return store.rename(title);
            }
            store.root()
        };
        sessions::rename(&root, id, title)
    }

    /// Delete a session; the one open now gives way to a new one. With
    /// `keep`, the files its shell commands left are moved, to the folder
    /// this returns.
    pub fn delete_session(&self, id: &str, keep: bool) -> Result<Option<PathBuf>, String> {
        let root = self.sessions_root();
        let keep = keep.then(|| root.with_file_name("work").join(id));
        if self.session().0 == id {
            let asked = self.leave();
            self.send(Cmd::Delete { id: id.into(), keep: keep.clone(), asked })?;
        } else {
            sessions::delete(&root, id, keep.as_deref())?;
        }
        Ok(keep)
    }

    /// Changed settings, for the engine to take.
    pub fn configure(&self, cfg: Config) -> Result<(), String> {
        self.send(Cmd::Config(Box::new(cfg)))
    }

    /// Keep what you wrote and didn't send, with the images it mentions, for
    /// whoever opens the session next. Only with `new` does it start a
    /// session on disk where there is none yet.
    pub fn keep_draft(&self, text: &str, images: &[Pasted], new: bool) {
        if text.trim().is_empty() || self.shared.lock().store().leaving() {
            return;
        }
        let (text, _) = self.keep(text, images);
        self.shared.lock().store().keep_draft(&text, new);
    }

    /// What `keep_draft` kept in this session, once.
    pub fn take_draft(&self) -> Option<String> {
        self.shared.lock().store().take_draft()
    }

    /// Quit: the engine ends what it may be waiting on (a model call, a
    /// desktop dialog) and reads this at once.
    pub fn quit(&self) {
        let _ = self.send(Cmd::Quit);
        self.abort.store(true, Ordering::SeqCst);
        session::cancel_waits();
    }
}

/// The engine's side of its frontends: state it writes, commands it reads.
pub struct Link {
    shared: Arc<Board>,
    rx: Receiver<Cmd>,
    /// Commands that arrived while an approval was open, or while there
    /// was no engine.
    deferred: Mutex<Vec<Cmd>>,
    /// Set by `Handle::quit`: the engine's model calls end at once.
    abort: Arc<AtomicBool>,
    /// The same switch as `Shared::pause`.
    pause: Arc<Pause>,
    /// The apps connected now.
    frontends: Arc<Mutex<Vec<Frontend>>>,
    /// The open session's conversation while no engine has it.
    parked: Mutex<Option<Parked>>,
    /// Another Cube waits for the session: model calls end at once.
    wanted: Arc<AtomicBool>,
    /// The models whose provider isn't serving you, for every agent.
    holds: Arc<Holds>,
    /// The background agents.
    pub(crate) agents: Arc<Hub>,
}

/// A conversation between two engines: read from disk, or left by one that
/// stopped for settings it can't run with.
struct Parked {
    transcript: Transcript,
    state: sessions::State,
}

impl Parked {
    /// One read from disk: what was going on when Cube stopped is over.
    fn revive(l: Loaded) -> Self {
        let Loaded { mut transcript, mut state, last, .. } = l;
        // These may have done something; what else was called did nothing.
        if let Some("computer" | "ask" | crate::tools::NAME | EDIT) = transcript.unfinished() {
            transcript.note(STOPPED_DURING);
        }
        transcript.finish();
        if let Some(at) = state.job.take() {
            transcript.note_next(format!("The shell command from {at} was still running when Cube stopped. What it did is unknown: check before repeating it."));
        }
        if !transcript.is_empty() || !state.earlier.is_empty() || !state.unread.is_empty() {
            state.closed.get_or_insert(last);
        }
        Self { transcript, state }
    }
}

/// The result of a call that hadn't ended when Cube did. It is never run again.
pub(crate) const STOPPED_DURING: &str = "Cube stopped during this call. What it did is unknown: check before repeating it.";

/// How a run starts.
#[derive(Clone, Debug)]
pub struct Start {
    /// Paused, if there is anything to go on with.
    pub paused: bool,
    pub session: Session,
    /// Where sessions are kept: `sessions` in the settings folder.
    pub root: PathBuf,
}

impl Default for Start {
    fn default() -> Self {
        Self { paused: false, session: Session::Last, root: sessions::root() }
    }
}

/// The session to start in.
#[derive(Clone, Debug, Default)]
pub enum Session {
    /// The last one, or a new one if there is none.
    #[default]
    Last,
    New,
    Id(String),
}

impl Link {
    /// The engine's end of `channel`. Follows the pause gesture from now.
    pub fn new(handle: &Handle, rx: Receiver<Cmd>) -> Self {
        let gesture = Arc::downgrade(&handle.pause);
        std::thread::spawn(move || follow_gesture(gesture));
        let link = Self::without_gesture(handle, rx);
        let (shared, tx, wanted) = (Arc::downgrade(&handle.shared), Arc::downgrade(&handle.tx), link.wanted.clone());
        std::thread::spawn(move || follow_takers(shared, tx, wanted));
        link
    }

    pub(crate) fn without_gesture(handle: &Handle, rx: Receiver<Cmd>) -> Self {
        Self {
            shared: handle.shared.clone(),
            rx,
            deferred: Mutex::new(vec![]),
            abort: handle.abort.clone(),
            pause: handle.pause.clone(),
            frontends: handle.frontends.clone(),
            parked: Mutex::new(None),
            wanted: Arc::default(),
            holds: handle.agents.holds.clone(),
            agents: handle.agents.clone(),
        }
    }

    /// Another Cube waits for the session.
    fn wanted(&self) -> bool {
        self.wanted.load(Ordering::SeqCst)
    }

    /// Open a saved session, from another Cube if one has it open. Should one
    /// ask for the session open here meanwhile, the wait ends, and `crossed` is set.
    fn take(&self, root: &std::path::Path, id: &str, on: bool, crossed: &mut bool) -> Result<(Store, Loaded), String> {
        Store::take(root, id, on, || {
            overlay::pump(0.05);
            *crossed = self.store(|s| s.asked_for());
            !self.abort.load(Ordering::SeqCst) && !*crossed
        })
    }

    /// Change the open session. Lock `shared` first if you need both.
    fn store<T>(&self, change: impl FnOnce(&mut Store) -> T) -> T {
        change(&mut self.shared.lock().store())
    }

    /// Open the session Cube starts in. Whatever goes wrong with a saved one,
    /// there is one: a new one.
    pub(crate) fn open(&self, cfg: &Config, start: &Start) {
        let root = &start.root;
        if cfg.save_sessions {
            self.import_older(cfg, root);
        }
        let id = match &start.session {
            Session::New => None,
            Session::Id(id) => Some(id.clone()),
            // With saving off a conversation is over once Cube quits.
            Session::Last => sessions::last(root).filter(|_| cfg.save_sessions),
        };
        // Only one you name is taken from another Cube.
        let named = matches!(start.session, Session::Id(_));
        let opened = id.map(|id| if named { self.take(root, &id, cfg.save_sessions, &mut false) } else { Store::open(root, &id, cfg.save_sessions) });
        let (store, loaded, failed) = match opened {
            Some(Ok((store, loaded))) => (store, Some(loaded), None),
            Some(Err(e)) => (Store::new(root, cfg.save_sessions), None, Some(e)),
            None => (Store::new(root, cfg.save_sessions), None, None),
        };
        let parked = self.enter(store, loaded, 0, |old| old.close(&Value::Null, Default::default()));
        *self.parked.lock().unwrap() = Some(parked);
        match failed {
            Some(e) if !named && e == sessions::HELD => self.log_status(Kind::Info, "New session: another Cube has your last one open. To go on with that one here, open it from the list of sessions."),
            Some(e) => self.log(Kind::Error, format!("Couldn’t open the session: {e}. This is a new one.")),
            None => {}
        }
    }

    /// Show `store` instead of the session open now, which `close` ends, and
    /// give it the entries from `from` on and what was sent for it.
    fn enter(&self, store: Store, loaded: Option<Loaded>, from: u64, close: impl FnOnce(&mut Store) -> Vec<(u64, String)>) -> Parked {
        let mut loaded = loaded.unwrap_or_else(|| Loaded { transcript: Transcript::new("", cube_llm::Ttl::Hour), state: Default::default(), log: vec![], last: 0, damaged: None });
        let (log, last, damaged) = (std::mem::take(&mut loaded.log), loaded.last, loaded.damaged.take());
        let title = store.title().to_string();
        self.show(store, log, from, close);
        if last > 0 {
            self.log_status(Kind::Info, format!("Session “{title}”, last used {}", clock::stamp(last)));
        }
        if let Some(why) = damaged {
            self.log(Kind::Error, format!("Only part of the session could be read: {why}. The damaged file is kept in its folder."));
        }
        Parked::revive(loaded)
    }

    /// The part of `enter` that changes what is shown and saved: `log` is
    /// the new session's.
    fn show(&self, mut store: Store, log: Vec<Entry>, from: u64, close: impl FnOnce(&mut Store) -> Vec<(u64, String)>) {
        let mut s = self.shared.lock();
        s.show_session(log, from);
        let mut now = s.store();
        now.leave();
        for (at, text) in close(&mut now) {
            store.sent(at, &text);
        }
        s.log.iter().for_each(|e| store.log(e));
        *now = store;
        // That was about the one before.
        self.wanted.store(false, Ordering::SeqCst);
    }

    /// Make `folder` the process's own, so all that asks where Cube was started
    /// gets it, also after an update. Only for a `new` session. Whether it did.
    fn move_to(&self, folder: &std::path::Path, new: bool) -> bool {
        let moved = if new { std::env::set_current_dir(folder).map_err(|e| e.to_string()) } else { Err(NOT_NEW.into()) };
        let shown = crate::files::shown(folder);
        match &moved {
            Ok(()) => self.log_status(Kind::Info, format!("Working in {shown}")),
            Err(e) => self.log_status(Kind::Error, format!("Not working in {shown}: {e}")),
        }
        moved.is_ok()
    }

    /// Whether the Cube that asked for the session still waits, and it can go:
    /// saving may have failed, or been turned off. If not, it stays here.
    fn still_wanted(&self) -> bool {
        let s = self.shared.lock();
        let mut store = s.store();
        let wanted = store.asked_for();
        if !wanted {
            store.stay();
            self.wanted.store(false, Ordering::SeqCst);
        }
        wanted
    }

    /// Say where the session `title` went.
    fn handed_over(&self, title: &str) {
        self.log_status(Kind::Info, format!("“{title}” was opened in another Cube and goes on there. This is a new session."));
    }

    /// `Cmd::HandOver` while no engine runs: what waits for one goes along.
    fn hand_over_parked(&self, id: &str, asked: u64) {
        if self.store(|s| s.id() != id) || !self.still_wanted() {
            return;
        }
        let Some(Parked { mut transcript, mut state }) = self.parked.lock().unwrap().take() else { return };
        for c in std::mem::take(&mut *self.deferred.lock().unwrap()) {
            let (text, at, images) = match c {
                Cmd::Say(text, at, images) => (text, at, images),
                Cmd::Run(Some(text), at, images) => (text, clock::ms_at(at), images),
                _ => continue,
            };
            let mut s = self.shared.lock();
            if !s.sent.is_empty() {
                s.sent.remove(0);
            }
            let mut store = s.store();
            state.unread.push((at, store.add_images(&text, images)));
            store.took();
        }
        let (title, root, on) = self.store(|s| (s.title().to_string(), s.root(), s.saves()));
        let from = self.shared.lock().sent_since(asked);
        let whole = transcript.checkpoint();
        let parked = self.enter(Store::new(&root, on), None, from, |old| old.close(&whole, state));
        *self.parked.lock().unwrap() = Some(parked);
        self.handed_over(&title);
    }

    /// End the session: Cube quits.
    fn close(&self) {
        if let Some(mut p) = self.parked.lock().unwrap().take() {
            let whole = p.transcript.checkpoint();
            self.store(|s| s.close(&whole, p.state));
        }
    }

    /// What Cube kept before it had sessions becomes one, once.
    fn import_older(&self, cfg: &Config, root: &std::path::Path) {
        // Beside the sessions: the settings folder.
        let dir = root.parent().unwrap_or(root);
        let mut older = match crate::config::older(dir) {
            Some(o) => o,
            None if sessions::last(root).is_some() => return,
            // From an older config still: its brief is the first thing you said.
            None => {
                let said = cfg.legacy_brief.iter().filter(|b| !b.trim().is_empty()).map(|b| (clock(), b.trim().to_string())).collect();
                crate::config::Older { said, ended: None, at: now_ms() }
            }
        };
        older.said.drain(..older.said.len().saturating_sub(USER_KEPT));
        let imported = if older.said.is_empty() { Ok(()) } else { sessions::import(root, &older.said, older.ended, older.at).map(drop) };
        match imported {
            Ok(()) => crate::config::remove_older(dir),
            Err(e) => self.log(Kind::Error, format!("Couldn’t make a session of your earlier messages: {e}. They stay in said.json.")),
        }
    }

    /// The processes of the connected apps.
    fn app_pids(&self) -> Vec<i32> {
        self.frontends.lock().unwrap().iter().filter_map(|f| f.pid).collect()
    }

    /// Whether an app is connected, to answer questions if stdin can't.
    fn apps_connected(&self) -> bool {
        !self.frontends.lock().unwrap().is_empty()
    }

    /// Whether a connected app shows this to the user.
    fn shown_by_app(&self, n: Notice) -> bool {
        self.frontends.lock().unwrap().iter().any(|f| f.shows.contains(&n))
    }

    /// Who Cube writes to the user as now: the character of the app that
    /// said hello last, of those that brought one.
    fn character(&self) -> Option<Character> {
        self.frontends.lock().unwrap().iter().rev().find_map(|f| f.character.clone())
    }

    /// A model client that ends its calls when Cube quits or pauses.
    fn client(&self, cfg: &Config) -> Client {
        let (paused, wanted) = (self.pause.on.clone(), self.wanted.clone());
        let halt = move || paused.load(Ordering::SeqCst) || wanted.load(Ordering::SeqCst);
        let shared = self.shared.clone();
        let hear = move |thought: Option<&str>| match thought {
            Some(piece) => shared.lock().thinking.add(piece),
            None => shared.lock().end_thinking(None),
        };
        let mut client = cfg.client().with_abort(self.abort.clone()).with_halt(halt, LOOK_PAUSED).with_thoughts(hear);
        // The provider that holds the session's cache is found by it again.
        client.session = self.store(|s| s.route().to_string());
        client
    }

    fn log(&self, kind: Kind, text: impl Into<String>) {
        self.shared.lock().push_log(Entry::new(clock(), kind, text));
    }

    /// Log something about this run of Cube, not the conversation (`Entry::status`).
    fn log_status(&self, kind: Kind, text: impl Into<String>) {
        self.shared.lock().push_log(Entry::status(clock(), kind, text));
    }

    /// A message to the user, and the face that goes with it.
    fn tell(&self, text: &str, expression: Option<String>) {
        self.shared.lock().push_log(Entry { expression, ..Entry::new(clock(), Kind::Tell, text) });
    }

    /// The work the state names has ended: back to watching.
    fn settle_state(&self) {
        let mut s = self.shared.lock();
        if matches!(s.state, State::Looking(_) | State::Thinking | State::Acting | State::Running(_) | State::Switching(_)) {
            s.state = State::Watching;
        }
    }

    fn set_state(&self, st: State) {
        let mut s = self.shared.lock();
        if s.state != st {
            s.state = st;
        }
    }

    /// Show the choices for this request and return the answer: one of
    /// `scope`'s keys, 'n' for anything else. None: no answer within
    /// `APPROVAL_TIMEOUT`, or you paused, quit or left the session instead.
    fn ask(&self, scope: ApprovalScope, question: &str, notify: bool) -> Option<char> {
        let before = self.shared.lock().state.clone();
        let id = self.agents.next_approval();
        {
            let mut s = self.shared.lock();
            // Before those of the agents: you are talking to this one.
            s.queue(Approval { id, scope, question: question.to_string(), agent: None }, true);
            s.state = State::Approval;
        }
        let mut shown: Option<Instant> = None;
        let answer = loop {
            // Pausing, quitting or leaving while asked runs nothing.
            if self.pause.is_on() || self.leaving() || shown.is_some_and(|t| t.elapsed() >= APPROVAL_TIMEOUT) {
                break None;
            }
            // An agent's may be open: its time starts once it is shown.
            if shown.is_none() && self.shared.lock().pending.as_ref().is_some_and(|a| a.id == id) {
                shown = Some(Instant::now());
                if notify {
                    session::notify("Cube requests approval", question.lines().next().unwrap_or(question));
                }
            }
            match self.rx.recv_timeout(Duration::from_millis(50)) {
                Ok(Cmd::Answer(to, c)) if to == id => break Some(scope.key(c).unwrap_or('n')),
                // For one that has closed.
                Ok(Cmd::Answer(..)) => {}
                Ok(c @ Cmd::Quit) => {
                    self.deferred.lock().unwrap().push(c);
                    break None;
                }
                Ok(c) => self.deferred.lock().unwrap().push(c),
                Err(RecvTimeoutError::Disconnected) => break None,
                Err(RecvTimeoutError::Timeout) => overlay::pump(0.01),
            }
        };
        let mut s = self.shared.lock();
        s.state = before;
        s.withdraw(id);
        answer
    }

    /// `ask` for a call of the shell's: 'n' and `unanswered` when no answer came.
    fn approval<'a>(&'a self, notify: bool, unanswered: &'a std::cell::Cell<bool>) -> impl Fn(ApprovalScope, &str) -> char + 'a {
        move |scope, q: &str| {
            self.ask(scope, q, notify).unwrap_or_else(|| {
                unanswered.set(true);
                'n'
            })
        }
    }

    /// You wrote something the engine hasn't taken in, or asked for another
    /// session: what the model decided is from before it.
    fn wrote(&self) -> bool {
        !self.shared.lock().sent.is_empty() || self.leaving()
    }

    /// You asked for another session.
    fn leaving(&self) -> bool {
        self.store(|s| s.leaving())
    }

    fn next_cmd(&self) -> Option<Cmd> {
        let mut d = self.deferred.lock().unwrap();
        if !d.is_empty() {
            return Some(d.remove(0));
        }
        drop(d);
        match self.rx.try_recv() {
            Ok(c) => Some(c),
            Err(TryRecvError::Empty) => None,
            // Every `Handle` is gone: no one can see or steer Cube any more.
            Err(TryRecvError::Disconnected) => Some(Cmd::Quit),
        }
    }
}

/// Run the engine for as long as Cube runs. When it can't start (no API
/// key, say), show why and start again with the next settings; what the
/// user says meanwhile waits for the engine, as `Handle::say` showed it
/// would. Returns once the user quits or every `Handle` is gone.
pub fn run_until_quit(mut cfg: Config, link: &Link, start: &Start) {
    secrets::use_rules(&cfg.rules());
    link.open(&cfg, start);
    let mut shown = String::new();
    while let Err(e) = run_engine(cfg.clone(), link, start.paused) {
        {
            let mut s = link.shared.lock();
            s.state = State::Unavailable(e.clone());
            if e != shown {
                s.push_log(Entry::status(clock(), Kind::Error, e.clone()));
                shown = e;
            }
        }
        let changed = loop {
            match link.rx.recv() {
                Ok(Cmd::Config(c)) => break Some(*c),
                Ok(Cmd::Quit) | Err(_) => break None,
                Ok(c @ (Cmd::Say(..) | Cmd::Run(..) | Cmd::New(_) | Cmd::Open(..) | Cmd::Rewind { .. } | Cmd::Compact(_) | Cmd::Delete { .. })) => link.deferred.lock().unwrap().push(c),
                Ok(Cmd::HandOver { id, asked }) => link.hand_over_parked(&id, asked),
                Ok(Cmd::WorkIn(folder)) => {
                    let new = link.parked.lock().unwrap().as_ref().is_none_or(|p| p.transcript.is_empty() && p.state.folder.is_none());
                    link.move_to(&folder, new);
                }
                // Nothing is open to answer.
                Ok(Cmd::Answer(..) | Cmd::Reply(..)) => {}
            }
        };
        let Some(c) = changed else { break };
        if c.save_sessions != cfg.save_sessions {
            link.store(|s| s.set_on(c.save_sessions));
        }
        cfg = c;
        link.shared.lock().state = State::Starting;
    }
    link.close();
}

/// Run the engine once: an Err says why it can't start or go on.
pub fn run(cfg: Config, link: &Link, start: &Start) -> Result<(), String> {
    link.open(&cfg, start);
    let ran = run_engine(cfg, link, start.paused);
    link.close();
    ran
}

/// Local wall-clock time, HH:MM:SS.
pub fn clock() -> String {
    clock_at(Instant::now())
}

/// Local wall-clock time of `at`, past or future, HH:MM:SS.
pub fn clock_at(at: Instant) -> String {
    clock::time(clock::ms_at(at))
}

/// Always-on decisions use the current view and message history. The tool
/// schemas supply the action names, arguments and limits; the prompt names
/// only the tools that are on (`on`, as `tools` takes it). A character comes
/// last: how to write to the user, after all that says what to do.
fn system_prompt(on: &[&str], scope: Scope, character: Option<&Character>) -> String {
    let has = |t: &str| on.contains(&t);
    let mut lines = vec![format!("You are Cube on the user's {}.", crate::os::COMPUTER)];
    if has("computer") {
        lines.push(match scope {
            Scope::Displays => format!("Work on the display shown. Click another app only to reach a requested target. Keys, typing and menus go to the front app, which changes on click. While Cube's terminal or a connected app is in front they are refused: click the app you want first. {}", agent::display_view()),
            Scope::Auto => "Work in the front window. Use window to switch to a listed window, even in a chat without a screenshot. You'll see it on the next look.".into(),
            Scope::Window => "Stay in the front window. Never switch apps.".into(),
        });
        lines.push("You see the screen only from your call of computer until you use another tool. Take it only when the task needs it: the user's other work is private.".into());
        if scope == Scope::Window {
            lines.push("You are also shown, once, the first window the user goes to after writing: “this” or “these files” may mean what is in it.".into());
        }
    }
    lines.push("Read FROM THE USER first. Follow earlier requests until changed. Answer and act on each event once.".into());
    if has(TELL) {
        lines.push(format!("{} {}", agent::RULES, calls::rule(on)));
        lines.push("Use tell for everything you write to the user: answers, requested findings, blockers. It hands the turn to them, so finish the work first.".into());
    } else {
        lines.push(format!("Each look, call a tool or reply in words. The user reads all you write outside tools. {}", calls::rule(on)));
        lines.push("To say something and keep working, write it beside your next calls. Words alone hand the turn to the user: reply that way once the work is done or blocked. A result or timer you wait for still brings you back.".into());
    }
    if has("ask") {
        lines.push(agent::ASK.into());
    }
    if has("computer") {
        lines.push(agent::POINTING.into());
    }
    if has("idle") {
        lines.push("Use idle to wait for an event, or when a look needs neither words nor action.".into());
        if has("computer") {
let words = if has(TELL) { "" } else { ", reply in words alone" };
            lines.push(format!("To wait for something on screen, call idle with watch true: you then see the window again whenever it changes, until you use another tool{words} or the user writes. To report something and keep watching, write it beside idle with watch true."));
        }
    }
    let waking: Vec<_> = ["idle", "computer"].into_iter().filter(|t| has(t)).collect();
    if has(subagent::TOOL) {
        lines.push(subagent::PROMPT.into());
    }
    if !waking.is_empty() {
        lines.push(format!("On {}, you can set wake to check later even if the screen stays still. A new wake replaces the previous one, and minutes 0 cancels it. Cancel a wake once its purpose is met.", waking.join(" or ")));
    }
    if let Some(Character { name, persona, expressions }) = character {
        lines.push(format!("\nSpeak to the user as {name}. This character affects only your wording. The rules above still determine what to do and when to speak.\n\n{name}:\n{persona}"));
        if !expressions.is_empty() {
            let faces = expressions.iter().map(|e| format!("[{e}]")).collect::<Vec<_>>().join(" ");
            lines.push(format!("\nStart each message to the user with {name}'s face while saying it, one of: {faces}"));
        }
    }
    lines.join("\n")
}

/// The tool that carries the model's words where the request forces a call
/// (`Options::must_call`). Everywhere else they need none, and it isn't there.
const TELL: &str = "tell";

/// Calls that do something or ask you: they wait while Cube is paused, and for
/// what you wrote.
fn acts(name: &str) -> bool {
    matches!(name, "computer" | "ask") || crate::tools::with_shell(name) || subagent::ours(name)
}

/// What a reply says to the user, as one message: its words, alone or beside
/// a call, and those `TELL` carries.
fn words(call: &cube_llm::ToolCall) -> Option<String> {
    let text = call.text.trim();
    let told = calls::plan(call).into_iter().zip(call.calls()).find_map(|(not, (name, args))| (not.is_none() && name == TELL && !call.cut_off).then_some(args));
    let carried = told.and_then(|args| args["message"].as_str()).unwrap_or("").trim();
    let parts: Vec<&str> = [text, carried].into_iter().filter(|s| !s.is_empty()).collect();
    match parts[..] {
        [] => None,
        [a, b] if a == b => Some(a.into()),
        _ => Some(parts.join("\n\n")),
    }
}

/// The schemas of the tools in `on` (names from `config::TOOLS`), in that
/// list's order, and `TELL` if it is there; `computer` has `window` only in
/// Auto window, and a question takes one of the character's expressions, if it has any.
/// `work` is the shell's folder for temporary files, `access` what it may do.
fn tools(on: &[&str], scope: Scope, character: Option<&Character>, work: &std::path::Path, access: &Access) -> Value {
    let mut out: Vec<Value> = crate::config::TOOLS.iter().filter(|(name, _)| on.contains(name) && *name != subagent::TOOL).map(|&(name, _)| match name {
        "computer" => agent::computer_tool(agent::Navigation::ambient(scope == Scope::Auto)),
        "ask" => agent::ask_tool(),
        "idle" => json!({"type":"function","function":{"name":"idle","description":"Wait without acting.",
            "parameters":{"type":"object","required":["note"],"properties":{"note":{"type":"string","description":"One brief observation."}}}}}),
        crate::tools::NAME => crate::tools::schema(&crate::tools::launched().unwrap_or_else(|| work.into()), work, access),
        _ => unreachable!("missing schema for {name}"),
    }).collect();
    if on.contains(&TELL) {
        out.push(json!({"type":"function","function":{"name":TELL,"description":"Write to the user and hand them the turn.",
            "parameters":{"type":"object","required":["message"],"properties":{"message":{"type":"string","minLength":1}}}}}));
    }
    if on.contains(&crate::tools::NAME) {
        out.extend(crate::tools::beside_shell(access));
    }
    if on.contains(&subagent::TOOL) {
        out.extend(subagent::main_tools(on, scope));
    }
    // A timer the model sets on its own call (lab 24: as a separate tool
    // it lost to `idle`; as a field Haiku set it whenever it mattered).
    let wake = json!({"type":"object","required":["minutes","check"],
        "properties":{"minutes":{"type":"number","description":"0.1–120 minutes. 0 cancels the wake"},"check":{"type":"string","description":"what to check or do then"}}});
    for tool in &mut out {
        if matches!(tool["function"]["name"].as_str(), Some("computer" | "idle")) {
            tool["function"]["parameters"]["properties"]["wake"] = wake.clone();
        }
    }
    if on.contains(&"computer")
        && let Some(idle) = out.iter_mut().find(|t| t["function"]["name"] == "idle")
    {
        let p = &mut idle["function"]["parameters"];
        p["properties"]["watch"] = json!({"type":"boolean","description":"true only while the request needs you to see the screen change"});
        p["required"] = json!(["note", "watch"]);
    }
    if let Some(c) = character.filter(|c| !c.expressions.is_empty()) {
        for tool in &mut out {
            let f = &mut tool["function"];
            if f["name"] == "ask" {
                f["parameters"]["properties"]["expression"] = json!({"type":"string","enum":c.expressions,"description":format!("{}'s face while saying it", c.name)});
                f["parameters"]["required"].as_array_mut().expect("it names what it needs").push("expression".into());
            }
        }
    }
    Value::Array(out)
}

/// What the user said in looks no longer in the conversation: the newest
/// this many are kept at its head.
const USER_KEPT: usize = 10;

/// Reject malformed user-facing calls before they can prompt or notify.
fn missing_text(name: &str, args: &Value) -> Option<&'static str> {
    let key = match name {
        "ask" => "question",
        TELL => "message",
        _ => return None,
    };
    args[key].as_str().is_none_or(|s| s.trim().is_empty()).then_some(key)
}

/// Repeated refusals of the same kind before Cube holds.
const REFUSALS: u32 = 3;
/// What `refused` counts for a `computer` call whose steps were malformed.
const MALFORMED: &str = "computer steps";
const MISSING_TEXT: &str = "missing text";
/// And for steps that ran too often already (`Repeats`).
const LOOPING: &str = "the same steps";
/// And for a reply that ended at its length limit inside a call.
const CUT_OFF: &str = "cut off";
/// And, at once, for calls that go in circles (`Circles`), and for replies
/// that do (`Client::went_in_circles`).
const CIRCLING: &str = "the same calls";
const RAMBLING: &str = "the same words";

/// Count a call for a tool that's off: how many in a row for this tool.
fn count_refusal(refused: &mut Option<(String, u32)>, name: &str) -> u32 {
    let n = match refused.take() {
        Some((last, n)) if last == name => n + 1,
        _ => 1,
    };
    *refused = Some((name.into(), n));
    n
}

/// How much of the window must differ for a new look (0.2%).
const CHANGED: f64 = 0.002;
/// The same while the model watches for something: one line of text that
/// changes on a whole display is 0.13%, a clock 0.003% (lab 83).
const CHANGED_WATCHING: f64 = 0.0005;
/// A plan is dropped if this much of the window changed before acting.
const STALE: f64 = 0.25;

// Capture pacing (lab note 14). Watching compares small captures; the full
// 1440 px frame is taken only when a look is due.
/// Long side of the frames compared to tell whether the window changed.
pub(crate) const THUMB_SIDE: usize = 720;
/// Capture this often while the window keeps changing…
const CHECK_MIN: Duration = Duration::from_millis(700);
/// …backing off to this while it stays the same.
const CHECK_MAX: Duration = Duration::from_secs(3);
/// Never spend more than about 1/COST_SHARE of the time capturing (spectacle
/// takes ~0.5 s a shot: then a capture every ~6 s at most).
const COST_SHARE: u32 = 12;
/// Lock, password field, window in front, budget: checked this often while waiting.
const CHEAP_CHECKS: Duration = Duration::from_millis(300);

/// Motion since the last check controls pacing. Change since the last look
/// controls model calls, so many individually tiny updates still add up.
fn watch_change(seen: Option<&Frame>, looked: Option<&Frame>, thumb: &Frame, enough: f64) -> (bool, bool) {
    let Some(prev) = seen else { return (true, true) };
    if prev.width == thumb.width && prev.height == thumb.height && prev.rgba() == thumb.rgba() {
        // The previous check already compared these exact pixels against
        // the model's baseline. A reset (e.g. a new message) still forces a look.
        return (false, looked.is_none());
    }
    let moved = screen::changed_more_than(prev, thumb, CHANGED);
    let changed = looked.is_none_or(|last| screen::changed_more_than(last, thumb, enough));
    (moved, changed)
}

/// A change outside the crop can matter too, for example a new dialog.
/// `moving` (in the crop, in the whole view) counts as unchanged: what moves
/// by itself, such as a game or a video (lab 55).
fn plan_change(planned: &Frame, fresh: &Frame, whole: Option<(&Frame, &Frame)>, moving: [Option<&screen::Moving>; 2]) -> f64 {
    if planned.zoom.is_some() != fresh.zoom.is_some() {
        return 1.0;
    }
    let local = screen::changed_share(planned, fresh, moving[0]);
    whole.map_or(local, |(old, new)| local.max(screen::changed_share(old, new, moving[1])))
}

/// What a plan is checked against right before it runs.
pub(crate) struct Fresh {
    /// The share of the view that changed since the look.
    moved: f64,
    pub(crate) frame: Frame,
    /// The capture right before, with no input since the look: the two tell
    /// the batch's checks what moves by itself.
    pub(crate) before: Frame,
}

impl Fresh {
    /// Why the plan can't run any more.
    pub(crate) fn stale(&self) -> Option<String> {
        (self.moved > STALE).then(|| format!("{:.0}% of the captured view changed", self.moved * 100.0))
    }
}

impl Ctx {
    /// Capture again before a plan made on `planned` runs. While zoomed, both
    /// the picture used to aim and the whole view count: `baseline` is that
    /// one, small, as of the look.
    pub(crate) fn recheck(&mut self, planned: &Frame, baseline: Option<&Frame>) -> Result<Fresh, String> {
        let zoomed = self.zoomed();
        let display = self.display.clone();
        let baseline = baseline.filter(|_| zoomed);
        let grab = |ctx: &mut Self| -> Result<(Frame, Option<Frame>), String> {
            if !zoomed {
                return Ok((ctx.grab()?, None));
            }
            let (thumb, frame) = ctx.grab_watch(display.clone(), THUMB_SIDE, |_| true, |_| true)?;
            Ok((frame.expect("requested a look"), Some(thumb)))
        };
        let change = |frame: &Frame, thumb: Option<&Frame>, moving| match (baseline, thumb) {
            (Some(old), Some(thumb)) => plan_change(planned, frame, Some((old, thumb)), moving),
            _ if zoomed => 1.0,
            _ => plan_change(planned, frame, None, moving),
        };
        let (before, thumb) = grab(self)?;
        let moved = change(&before, thumb.as_ref(), [None, None]);
        if moved <= STALE || zoomed && baseline.is_none() {
            return Ok(Fresh { moved, frame: before.clone(), before });
        }
        // Before giving up, leave out what moves by itself: changed since
        // the look and again a moment later (lab 55).
        overlay::pump(agent::MOVING_GAP.as_secs_f64());
        let (later, later_thumb) = grab(self)?;
        let local = screen::Moving::between((planned, &before), (&before, &later));
        let whole = match (baseline, &thumb, &later_thumb) {
            (Some(old), Some(t), Some(t2)) => screen::Moving::between((old, t), (t, t2)),
            _ => None,
        };
        Ok(Fresh { moved: change(&later, later_thumb.as_ref(), [local.as_ref(), whole.as_ref()]), frame: later, before })
    }
}

/// Change tracking for one view: the window (window mode) or one display.
#[derive(Default)]
struct Watch {
    /// Small capture from the last check.
    seen: Option<Frame>,
    /// Small capture as of the last look (None: look at the next check).
    looked: Option<Frame>,
    /// `looked` was scaled here from a full capture. macOS scales a small
    /// capture its own way, so the two can differ with nothing changed.
    scaled: bool,
    /// When Cube last looked at it.
    last_look: Option<Instant>,
    /// That look came because the view changed (not a forced look).
    by_change: bool,
}

impl Watch {
    /// The baseline of a look at the full capture `frame`.
    fn look_at(&mut self, frame: &Frame) {
        let thumb = frame.scaled(THUMB_SIDE);
        (self.seen, self.looked, self.scaled) = (Some(thumb.clone()), Some(thumb), true);
    }

    /// Whether the full capture `frame` shows a change, scaled as the baseline was.
    fn confirms(&self, frame: &Frame, enough: f64) -> bool {
        !self.scaled || self.looked.as_ref().is_none_or(|l| screen::changed_more_than(l, &frame.scaled(THUMB_SIDE), enough))
    }
}

/// Shortest wake the model can set, in minutes (lab 30: Sonnet asked for
/// the old 0.5 floor, or less, 13 times in 16 while a reply was streaming).
const WAKE_MIN: f64 = 0.1;

// Settle look (lab 30). A view that changed across two looks in a row is
// doing something (a reply streaming, a page loading): the last look may
// have caught it still changing, or just finished without the model telling.
// Once it stops, look once more, even though nothing changed since.
/// Looks this close together count as one stretch of change.
const BURST_GAP: Duration = Duration::from_secs(20);
/// How long after such a look, with no other look, the view counts as settled.
const SETTLE: Duration = Duration::from_secs(3);

/// Whether a look comes in the middle of a stretch of change: it and the
/// one before on this view both came because the view changed, close together.
fn in_burst(by_change: bool, prev_by_change: bool, prev_look: Option<Instant>) -> bool {
    by_change && prev_by_change && prev_look.is_some_and(|t| t.elapsed() < BURST_GAP)
}

/// Whether a look may happen now: something `wanted` one, and the last is at
/// least `min` seconds ago. Cube's own step that worked doesn't wait for that:
/// what it changed is what the model asked to see.
fn may_look(wanted: bool, since: f64, min: f64, follow_up: bool) -> bool {
    wanted && (since >= min || follow_up)
}

/// What Cube does while you stay busy: the last look was at `last`, and the next
/// may come `every` so many seconds (None: not until you pause).
fn if_busy(last: Option<Instant>, every: Option<f64>, now: Instant) -> IfBusy {
    let Some(every) = every else { return IfBusy::Waits };
    let Some(last) = last else { return IfBusy::LooksOnChange };
    match secs_after(last, every) {
        Some(at) if at > now => IfBusy::ChecksAt(at),
        Some(_) => IfBusy::LooksOnChange,
        None => IfBusy::Waits,
    }
}

/// None: further off than a clock can tell, as a settings file may ask for.
fn secs_after(t: Instant, secs: f64) -> Option<Instant> {
    t.checked_add(Duration::try_from_secs_f64(secs).ok()?)
}

/// Window mode's one view in `Engine::watches`.
const WINDOW: u32 = 0;

/// Where `Engine::watches` keeps a view: the display's id, or `WINDOW`.
fn view_key(display: Option<&screen::Display>) -> u32 {
    display.map_or(WINDOW, |d| d.id)
}

/// How many failed looks in a row are tried again while a message waits;
/// after that, the next change on screen or the next message tries.
const FAILED_LOOK_RETRIES: u32 = 2;

/// What the model calls cost, where the endpoint says.
#[derive(Default)]
pub(crate) struct Spending {
    /// The past hour's calls: when, and their cost.
    recent: VecDeque<(Instant, f64)>,
    pub(crate) total: f64,
}

impl Spending {
    pub(crate) fn add(&mut self, cost: Option<f64>) {
        let cost = cost.unwrap_or(0.0);
        self.recent.push_back((Instant::now(), cost));
        self.total += cost;
    }

    /// Spent in the past hour.
    pub(crate) fn hour(&mut self) -> f64 {
        while self.recent.front().is_some_and(|(t, _)| t.elapsed() > Duration::from_secs(3600)) {
            self.recent.pop_front();
        }
        self.recent.iter().map(|(_, c)| c).sum()
    }
}

struct Engine<'a> {
    cfg: Config,
    link: &'a Link,
    ctx: Ctx,
    client: Client,
    /// The system prompt and tools of the last look this model answered. A
    /// summary sends them as they were, also if the settings changed since:
    /// it reads the conversation from the prompt cache, which they begin.
    sent: Option<(String, Value)>,
    /// Paused, as far as the engine has caught up with `link.pause`.
    paused: bool,
    /// Since when, and how (clock time, how).
    paused_at: Option<(String, String)>,
    quit: bool,
    /// Why the engine stopped for settings it can't run with.
    stopped: Option<String>,
    /// The terminal the TUI runs in.
    home: Option<i32>,
    held: Option<String>,
    /// What the hold `follow_front` just reported waits for, if it has an end to name.
    until: Option<String>,
    /// A security rule holds: why, and since when. Looks still come as the
    /// screen changes, and the first that passes ends it.
    secured: Option<(String, Instant)>,
    /// The conversation: looks, the model's calls, what came of them.
    transcript: Transcript,
    /// The user's instructions for the project Cube was started in
    /// (`read_project`): kept at the conversation's head. None until this
    /// session has looked for them, empty when there are none to follow.
    project: Option<String>,
    /// What the user said (clock time, words) in looks no longer in the
    /// conversation, or before this run: kept at its head too.
    earlier: Vec<(String, String)>,
    /// What the user said in looks still in the conversation, by look id.
    heard: Vec<(u128, String, String)>,
    /// What the user said since the last look, and when (ms since 1970).
    inbox: Vec<(u64, String)>,
    /// Images in answers to questions, and those the model opened, for the
    /// next look: a call's result holds only text.
    answered: Vec<u32>,
    /// Per view (`WINDOW`, or each display id in screen mode): what was seen and looked at.
    watches: std::collections::HashMap<u32, Watch>,
    /// Screen mode: the display your front window is on.
    here: Option<screen::Display>,
    sight: Sight,
    /// Cube's terminal is on no desktop (SSH), and none can be used from
    /// here: what you write is answered without one.
    no_desktop: bool,
    /// The view of the last look (dead spots belong to it).
    last_view: Option<u32>,
    last_look: Option<Instant>,
    /// Cube's last steps changed the view, and it hasn't looked since.
    follow_up: bool,
    /// Cube acted and hasn't looked since: the look waits for the view to
    /// hold still (lab 52). Whether the steps changed it, and their last
    /// capture while it can still stand for the view.
    after_batch: Option<(bool, Option<BatchFrame>)>,
    /// What held up the look at a batch's result, for its saved timing.
    since_batch: Option<SinceBatch>,
    /// Calls in a row for the same tool that's off, and its name: at
    /// `REFUSALS` Cube holds until you write or change settings.
    refused: Option<(String, u32)>,
    /// When the next check is due.
    next_check: Instant,
    every: Duration,
    /// Said once per endpoint: its calls don't report what they cost.
    warned_cost: bool,
    dead: DeadSpots,
    repeats: Repeats,
    turn: usize,
    /// Model calls failed in a row.
    failed_looks: u32,
    /// What came of a shell command that the model hasn't read. In Cube's
    /// own window, where no look comes, it makes a chat due.
    unread_result: bool,
    /// Whether the next call of the same reply runs (`calls`).
    rest: calls::Rest,
    /// A refused call of this reply is in `refused` already.
    counted: bool,
    /// What the model saw when it ran that command: while the view stays
    /// so, it reads the result without a new screenshot (lab 68).
    ran_at: Option<Shot>,
    /// A command still running since you wrote during it, and when it
    /// started (clock time). One at a time.
    job: Option<(String, Job)>,
    /// Where shell commands were when the shell was turned off.
    folder: Option<PathBuf>,
    /// The session's folder for their temporary files.
    work: PathBuf,
    /// The session was closed then, and the model hasn't heard.
    closed: Option<u64>,
    /// The conversation is from disk: before its first request it is fitted
    /// to the model in use.
    refit: bool,
    /// The model's timer: look again then, changed or not. One at a time.
    wake: Option<Wake>,
    /// A wake that came due; the next successful look reads it.
    woke: Option<Wake>,
    /// Settle look: (view, when), armed by a look in a stretch of change;
    /// any other look first disarms it.
    settle: Option<(u32, Instant)>,
    /// The conversation stopped, for this reason (`State::Ended`): hold until you write.
    ended: Option<String>,
    /// Where a run goes: the last app you were in that Cube may act on (pid, name).
    target: Option<(i32, String)>,
    /// Its window you were last in: the one a run raises, not just any of
    /// the app's (two Firefox windows: activation picks its own).
    target_win: Option<u32>,
    /// A run waiting for its look.
    run: Option<Run>,
    /// What it is for, for an agent that has the computer then.
    run_why: String,
    /// Agents have had the computer since then: their names.
    lent: Option<(String, Vec<String>)>,
    /// Auto window: where Cube works. None when you write: wherever you are
    /// when it next looks.
    place: Option<Place>,
    /// You are in another window than that, by your own doing.
    left: bool,
    /// The model has seen no window since you wrote: in Active window it is
    /// shown the first one you go to.
    show_next: bool,
    /// Who Cube wrote to the user as in the last model call.
    character: Option<Character>,
    /// The model replied to you, and no next message was suggested since.
    replied: bool,
    /// One was, since the model last did anything: this ends the call that
    /// writes it.
    suggesting: Option<Arc<AtomicBool>>,
}

/// The window Cube works in: the one you were in after you last wrote, then
/// any it acts in or brings to the front. Times are on the input watch's clock.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Place {
    /// (pid, window id).
    pub(crate) window: (i32, u32),
    /// When it was last seen in front.
    pub(crate) seen: u64,
    /// When Cube last began to act (0: not since you wrote).
    pub(crate) acted: u64,
}

/// The pid of an app in front that nobody knows (Linux: one without
/// accessibility on GNOME). All such apps look like one.
const UNKNOWN: i32 = 0;

/// How long the background agents get to stop: when you quit, which waits for
/// little, and when Cube goes on without them.
const QUITTING: Duration = Duration::from_millis(1000);
const LEAVING: Duration = Duration::from_secs(8);

/// An app you start can take this long (ms) to show its window.
const OPENS_WITHIN: u64 = 10_000;

impl Place {
    /// Whether, with `window` in front now, you moved there or use it
    /// yourself. You did if you used the mouse or keyboard (`input_since`
    /// that time) after Cube last acted, up to `OPENS_WITHIN` before its own
    /// window was last in front. Otherwise a step of Cube's or the app itself
    /// opened it, like a dialog.
    pub(crate) fn left_for(&self, window: (i32, u32), input_since: impl Fn(u64) -> bool) -> bool {
        self.window != window && input_since(self.acted.max(self.seen.saturating_sub(OPENS_WITHIN)))
    }
}

/// A run (`Handle::run`, or a chat that called `computer`), until a look
/// takes it: no chat meanwhile, and the look comes as soon as you're in an app.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Run {
    /// Bring the target forward, if Cube's own window is in front before then.
    Switch(Instant),
    /// The same, but not before you're still: the model asked for the screen
    /// while you were busy in Cube's own window.
    WhenStill(Instant),
    /// Switched, or couldn't: look once you're in an app.
    Look,
}

/// What becomes of a run that waits until you're still, `by` then at the latest.
fn once_still(by: Instant, now: Instant, still: bool) -> Option<Run> {
    if now > by {
        None
    } else if still {
        Some(Run::Switch(by))
    } else {
        Some(Run::WhenStill(by))
    }
}

/// How long after you ask for a run Cube may still bring the app forward:
/// later (Cube was busy, or paused) it would take the screen by surprise.
pub(crate) const SWITCH_WITHIN: Duration = Duration::from_secs(10);

/// What a look captured and found on it; a chat has none.
struct Shot {
    /// The view it is of (`view_key`).
    view: u32,
    frame: Frame,
    seen: agent::Observation,
    /// The look the model saw it in (`Look::id`).
    look: u128,
}

/// Whether Cube has the screen (lab 83). Without it nothing is captured, and
/// the model works from the conversation (`Engine::chat`).
#[derive(Clone, Copy, PartialEq, Debug)]
enum Sight {
    Off,
    /// You went to a window after you wrote (`Engine::went_to`): for one look,
    /// unless the model goes on with `computer`.
    Shown,
    /// The model called `computer`, or you ran it: until it uses another tool.
    Working,
    /// The model watches (`idle` with `watch`): until it says otherwise.
    Watching,
}

/// Reasons for no look in which what you write is answered at once
/// (`Engine::chat`): Cube's own window in front, no screen taken, or you left
/// the window Cube works in.
const NO_SCREEN: &str = "Cube doesn’t have the screen";
pub const AWAY: &str = "Another window than the one Cube works in is in front";
const TERMINAL_IN_FRONT: &str = "Cube’s terminal has focus";
const APP_IN_FRONT: &str = "An app connected to Cube has focus";

/// How `State::Ready`'s reason starts while a background agent has the computer.
pub const LENT: &str = "Agent ";

/// Whether a hold is only for a look: a chat goes on.
fn chats(why: &str) -> bool {
    [NO_SCREEN, AWAY, TERMINAL_IN_FRONT, APP_IN_FRONT].contains(&why)
}

/// A look the model asked for (`wake`).
struct Wake {
    /// In ms since 1970: it holds while Cube is closed.
    due: u64,
    check: String,
    /// It came due while Cube was closed.
    late: bool,
}

impl Wake {
    /// What the model reads once it is due.
    fn says(&self) -> String {
        let late = if self.late { "came due while Cube was closed, so it is late" } else { "is due" };
        format!("Your wake for {} {late}: {}", self.at(), self.check)
    }

    /// `due` as a clock time, as the model and the TUI see it.
    fn at(&self) -> String {
        clock::time_or_date(self.due)
    }
}

fn run_engine(cfg: Config, link: &Link, start_paused: bool) -> Result<(), String> {
    // Without a key or a model nothing would work: don't start capture (and
    // its screen-sharing dialog) for that.
    if let Some(e) = cfg.not_ready() {
        return Err(e);
    }
    let client = link.client(&cfg);
    let home = agent::home_pid();
    if !watch::start() {
        link.log_status(Kind::Error, "Input monitoring is unavailable. Check desktop setup.");
    }
    crate::ahead::warm();
    link.agents.configure(&cfg, home);
    let Some(parked) = link.parked.lock().unwrap().take() else { return Err("no session is open".into()) };
    link.shared.lock().model = client.model.clone();
    let mut e = Engine::new(cfg, link, client, home);
    if let Some(cmd) = session::capture_fix() {
        link.log_status(Kind::Error, format!("To let Cube capture windows directly, run: {cmd}"));
    }
    e.install(parked);
    // With nothing said yet there's nothing to pause: Cube holds until you speak.
    let said = !e.said().is_empty();
    if start_paused && said {
        link.pause.set(true, STARTUP);
    }
    e.paused = link.pause.is_on();
    e.paused_at = e.paused.then(|| (clock(), link.pause.how()));
    e.report_rules();
    e.report_access();
    e.report_scope();
    if e.paused {
        let how = link.pause.how();
        link.set_state(State::Paused(how.clone()));
        let resume = format!("Resume with {}", crate::os::PAUSE_SHORT);
        link.log_status(Kind::Pause, if how == STARTUP { format!("Started paused. {resume}.") } else { format!("paused ({how}). {resume}.") });
    } else if !said && !link.deferred.lock().unwrap().iter().any(|c| matches!(c, Cmd::Say(..) | Cmd::Run(..))) {
        link.log_status(Kind::Info, "Send a message to start watching");
    } else {
        link.log_status(Kind::Info, format!("watching with model {}", e.client.model));
    }
    e.main_loop();
    link.shared.lock().folder = None;
    e.stop_agents(if e.stopped.is_some() { "Cube can't go on with the settings as they are" } else { "Cube quit" }, QUITTING);
    e.stop_job("Cube quit");
    e.ctx.release_cursor();
    if let Some(g) = e.ctx.ghost.as_mut() {
        g.hide();
    }
    if e.stopped.is_some() {
        e.hand_back_unread();
    }
    e.save();
    let state = e.state();
    *link.parked.lock().unwrap() = Some(Parked { transcript: e.transcript, state });
    e.stopped.map_or(Ok(()), Err)
}

/// The settings' options. Shell commands start where the user started Cube,
/// and have `work` for temporary files. `agent`: whose they are, if not Cube's.
pub(crate) fn options(cfg: &Config, work: &std::path::Path, hub: &Arc<Hub>, agent: Option<&Arc<subagent::Agent>>) -> agent::Options {
    let code = cfg.tool_on(crate::tools::NAME).then(|| {
        let access = Access { session: access::session_of(work), ask_host: Some(hub.asks_hosts(agent)), ..cfg.access(hub.granted()) };
        crate::tools::Tools::later(work.into(), false).with(access).starting_in(crate::tools::launched())
    });
    agent::Options { allow_cursor: cfg.allow_cursor, human_cursor: cfg.human_cursor, code, scope: cfg.scope, guard: Arc::new(crate::security::Guard::new(&cfg.rules())) }
}

/// The folder for shell commands' temporary files: the session's, or one of
/// its own for a session that isn't saved.
fn work_dir(link: &Link) -> PathBuf {
    link.store(|s| s.work()).unwrap_or_else(|| crate::config::dir().join(format!("work/{}", now_ms())))
}

impl<'a> Engine<'a> {
    fn new(cfg: Config, link: &'a Link, client: Client, home: Option<i32>) -> Self {
        let work = work_dir(link);
        let ctx = Ctx::new(home, options(&cfg, &work, &link.agents, None), true, Arc::new(agent::Terminal { home }));
        Self {
            cfg,
            link,
            ctx,
            client,
            sent: None,
            paused: false,
            paused_at: None,
            quit: false,
            stopped: None,
            home,
            held: None,
            until: None,
            secured: None,
            transcript: Transcript::new("", cube_llm::Ttl::Hour),
            project: None,
            earlier: vec![],
            heard: vec![],
            inbox: vec![],
            answered: vec![],
            watches: Default::default(),
            here: None,
            sight: Sight::Off,
            show_next: false,
            no_desktop: false,
            last_view: None,
            last_look: None,
            follow_up: false,
            after_batch: None,
            since_batch: None,
            refused: None,
            next_check: Instant::now(),
            every: CHECK_MIN,
            warned_cost: false,
            dead: vec![],
            repeats: Repeats::default(),
            turn: 0,
            failed_looks: 0,
            unread_result: false,
            rest: Ok(()),
            counted: false,
            ran_at: None,
            job: None,
            folder: None,
            work,
            closed: None,
            refit: false,
            wake: None,
            woke: None,
            settle: None,
            ended: None,
            target: None,
            target_win: None,
            run: None,
            run_why: String::new(),
            lent: None,
            place: None,
            left: false,
            character: None,
            replied: false,
            suggesting: None,
        }
    }
}

impl Engine<'_> {
    fn main_loop(&mut self) {
        while !self.quit {
            self.handle_cmds();
            if self.quit {
                break;
            }
            self.publish_folder();
            self.report_trouble();
            self.collect_job();
            self.collect_agents();
            self.link.agents.you_are_in(self.target.as_ref().map(|(pid, _)| (*pid, self.target_win)));
            let now = Instant::now();
            // The model can't say it: Cube does.
            if let Some(why) = self.link.holds.to_tell(now)
                && self.cfg.notify
                && !self.cube_in_front()
            {
                session::notify("Cube is on hold", &why);
            }
            if self.sync_pause() {
                // Still note the app and window you're in (no capture), so
                // a run after resuming goes where you were, not where you
                // paused.
                if now >= self.next_check {
                    self.next_check = now + CHEAP_CHECKS;
                    self.track_target();
                }
                overlay::pump(0.05);
                continue;
            }
            if self.project.is_none()
                && let Some(folder) = crate::tools::launched()
            {
                self.read_project(&folder);
            }
            if now < self.next_check {
                overlay::pump((self.next_check - now).as_secs_f64().min(0.05));
                continue;
            }
            self.next_check = now + CHEAP_CHECKS; // tick() may push it further
            let ticked = self.tick();
            self.link.agents.main_decided();
            if let Err(e) = ticked {
                self.ctx.release_cursor();
                self.link.log(Kind::Error, e);
                // What failed is over.
                self.link.settle_state();
                self.next_check = Instant::now() + Duration::from_secs(1);
            }
            self.suggest();
        }
    }

    fn handle_cmds(&mut self) {
        while let Some(c) = self.link.next_cmd() {
            match c {
                // Nothing after it counts, and with every `Handle` gone it would come again.
                Cmd::Quit => {
                    self.quit = true;
                    break;
                }
                Cmd::Answer(..) | Cmd::Reply(..) => {}
                Cmd::Config(cfg) => {
                    self.apply(*cfg);
                    // Settings it can't run with: what follows waits for the next start.
                    if self.quit {
                        break;
                    }
                }
                Cmd::Say(text, at, images) => self.hear(text, at, images),
                Cmd::Run(text, at, images) => self.go(text, at, images),
                Cmd::New(asked) => self.switch(None, asked),
                Cmd::Open(id, asked) => self.switch(Some(&id), asked),
                Cmd::Rewind { look, asked } => self.rewind(look, asked),
                Cmd::WorkIn(folder) => self.move_to(&folder),
                Cmd::Compact(focus) => self.compact_now(focus.as_deref()),
                Cmd::HandOver { id, asked } => {
                    if self.link.store(|s| s.id() == id) {
                        // All of it is on disk before it goes.
                        self.save();
                        if self.link.still_wanted() {
                            let title = self.link.store(|s| s.title().to_string());
                            self.switch(None, asked);
                            self.link.handed_over(&title);
                        } else {
                            self.save();
                            self.relook();
                        }
                    }
                }
                Cmd::Delete { id, keep, asked } => {
                    let root = self.link.store(|s| s.root());
                    if self.link.store(|s| s.id() == id) {
                        self.switch(None, asked);
                    }
                    // One never saved has nothing to delete.
                    if root.join(&id).exists()
                        && let Err(e) = sessions::delete(&root, &id, keep.as_deref())
                    {
                        self.link.log(Kind::Error, format!("Couldn’t delete the session: {e}"));
                    }
                }
            }
        }
    }

    /// Move to `folder` (`Handle::work_in`). The project's instructions are
    /// read there once you write.
    fn move_to(&mut self, folder: &std::path::Path) {
        // Rewound to its start, a session has nothing said, but a past.
        let new = self.transcript.is_empty() && self.said().is_empty() && self.state().folder.is_none();
        if self.link.move_to(folder, new) {
            self.ctx.opts = options(&self.cfg, &self.work, &self.link.agents, None);
            self.project = None;
            self.set_head();
        }
    }

    fn apply(&mut self, cfg: Config) {
        // No key or no model now: stop rather than send requests that can't
        // work (`run_until_quit` shows why and starts again with the next settings).
        if let Some(why) = cfg.not_ready() {
            self.stopped = Some(why);
            self.quit = true;
            return;
        }
        let changed = cfg.allow_cursor != self.cfg.allow_cursor || cfg.human_cursor != self.cfg.human_cursor || cfg.tool_on(crate::tools::NAME) != self.cfg.tool_on(crate::tools::NAME) || !cfg.same_access(&self.cfg) || cfg.scope != self.cfg.scope;
        if !cfg.same_access(&self.cfg) {
            // Your new choice counts, not what you allowed under the old one.
            self.link.agents.ask_again();
        }
        let opts = changed.then(|| options(&cfg, &self.work, &self.link.agents, None));
        if [Role::Cube, Role::Agents].iter().any(|r| cfg.line(*r) != self.cfg.line(*r)) {
            // What was refused may not be now.
            self.link.holds.clear();
        }
        // Nor may its replies end like those.
        if cfg.line(Role::Cube) != self.cfg.line(Role::Cube) && self.refused.as_ref().is_some_and(|r| r.0 == CUT_OFF || r.0 == RAMBLING) {
            self.refused = None;
        }
        if !cfg.same_endpoint(&self.cfg) {
            // A new endpoint or key: what was learned about the old one goes.
            self.client = self.link.client(&cfg);
            self.sent = None;
            self.warned_cost = false;
            // Looks that failed on the old endpoint or key say nothing about this one.
            self.failed_looks = 0;
            self.link.shared.lock().model = self.client.model.clone();
            self.link.log(Kind::Info, format!("endpoint: {}, model: {}", self.client.endpoint, self.client.model));
        } else if cfg.model() != self.client.model {
            self.failed_looks = 0;
            self.sent = None;
            self.client.model = cfg.model();
            self.link.shared.lock().model = self.client.model.clone();
        }
        self.client.options = cfg.options();
        self.link.store(|s| s.set_model(&self.client.model));
        if let Some(mut o) = opts {
            // The conversation goes on, and the model takes commands to start
            // where the last one ended, also once the shell is back on.
            if let Some(t) = &self.ctx.opts.code {
                self.folder = t.left_in().map(PathBuf::from);
            }
            if let Some(t) = &mut o.code && let Some(folder) = self.folder.take() {
                t.go_to(folder);
            }
            self.ctx.opts = o;
        }
        if cfg.rules() != self.cfg.rules() {
            secrets::use_rules(&cfg.rules());
            self.ctx.opts.guard = Arc::new(crate::security::Guard::new(&cfg.rules()));
            self.report_rules();
        }
        if cfg.scope != self.cfg.scope {
            // Look again from scratch at the new view.
            self.link.shared.lock().target = self.target.as_ref().filter(|_| cfg.scope != Scope::Displays).map(|t| t.1.clone()).unwrap_or_default();
            self.ctx.leave_zoom("the view setting changed");
            self.ctx.display = None;
            self.here = None;
            self.watches.clear();
            self.ctx.pid = 0;
            self.settle_in();
            self.report_scope();
        }
        if !cfg.tool_on(crate::tools::NAME) {
            self.stop_job("the user turned the shell off");
        }
        // The project's instructions come and go with the shell.
        if cfg.tool_on(crate::tools::NAME) != self.cfg.tool_on(crate::tools::NAME) {
            self.project = None;
            self.set_head();
        }
        if !cfg.tool_on("computer") {
            self.set_sight(Sight::Off);
        }
        if cfg.tools != self.cfg.tools {
            self.refused = None;
        }
        if !cfg.suggest {
            self.drop_suggestion();
        }
        self.link.agents.configure(&cfg, self.home);
        if !cfg.tool_on(subagent::TOOL) && self.cfg.tool_on(subagent::TOOL) {
            self.stop_agents("the user turned agents off", LEAVING);
        }
        if cfg.save_sessions != self.cfg.save_sessions {
            self.link.store(|s| s.set_on(cfg.save_sessions));
            self.save();
            self.link.agents.save_or_not();
        }
        let news = !cfg.same_access(&self.cfg);
        self.cfg = cfg;
        if news {
            self.report_access();
        }
        self.link.log(Kind::Info, "settings applied");
    }

    /// Read the user's instructions for `folder`, once the shell is on and
    /// they have written: before the first look that needs them.
    fn read_project(&mut self, folder: &std::path::Path) {
        let written = !(self.inbox.is_empty() && self.heard.is_empty() && self.earlier.is_empty());
        let Some(shell) = &self.ctx.opts.code else { return };
        if self.project.is_some() || !written {
            return;
        }
        let read = crate::project::read(folder, &self.ctx.opts.guard, &|p| shell.access.may_read(p, &self.work));
        for note in read.notes {
            self.link.log(Kind::Info, note);
        }
        self.project = Some(read.text);
        self.set_head();
    }

    /// What the conversation starts with, and keeps through a summary.
    fn set_head(&mut self) {
        let parts = [self.project.clone().unwrap_or_default(), head(&self.earlier)];
        self.transcript.head = parts.into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join("\n\n");
    }

    /// Queue a message for the next look, and make that look due now.
    /// `say` logged it when it was sent, at `at`.
    fn hear(&mut self, text: String, at: u64, images: Vec<Pasted>) {
        let text = self.link.store(|s| s.add_images(&text, images));
        let text = self.mark_images(&text);
        // A message to answer: a run before it doesn't hold the chat back.
        self.run = None;
        self.refused = None;
        self.repeats.clear();
        self.failed_looks = 0;
        self.link.holds.try_now(Instant::now());
        self.inbox.push((at, text));
        self.reopen();
        // Each message starts without the screen.
        if self.sight == Sight::Watching {
            self.transcript.note_next("You stopped watching the screen as the user wrote. Call idle with watch to go on.");
        }
        self.set_sight(Sight::Off);
        self.show_next = true;
        {
            // Taken in: from now on `said` has it.
            let mut s = self.link.shared.lock();
            if !s.sent.is_empty() {
                s.sent.remove(0);
            }
            s.store().took();
        }
        self.publish_said();
        self.save();
        self.look_now(self.here_key());
    }

    /// Stopping for settings it can't run with: what you said that no look
    /// has read goes back to being sent, so the next start takes it in again
    /// (else it would come back as already read).
    fn hand_back_unread(&mut self) {
        let shown = self.unread();
        let inbox = std::mem::take(&mut self.inbox);
        if inbox.is_empty() {
            return;
        }
        self.publish_said();
        {
            let mut s = self.link.shared.lock();
            s.sent.splice(0..0, shown);
            s.store().hand_back(inbox.iter().cloned());
        }
        self.link.deferred.lock().unwrap().splice(0..0, inbox.into_iter().map(|(t, m)| Cmd::Say(m, t, vec![])));
    }

    /// Run: take in what you wrote, if anything, then bring back the app
    /// you were in and look (`Run`). Asked at `at`.
    fn go(&mut self, text: Option<String>, at: Instant, images: Vec<Pasted>) {
        self.run_why = text.clone().unwrap_or_else(|| "the user asked for it now".into());
        match text {
            Some(t) => self.hear(t, clock::ms_at(at), images),
            None => {
                self.refused = None;
                self.repeats.clear();
                self.link.holds.try_now(Instant::now());
                self.reopen();
                self.save();
                self.look_now(self.here_key());
            }
        }
        if self.cfg.tool_on("computer") && self.sight == Sight::Off {
            self.set_sight(Sight::Working);
        }
        self.run = Some(Run::Switch(at + SWITCH_WITHIN));
        if self.on_displays() && self.cfg.tool_on("computer") {
            self.run_on_display();
        }
    }

    /// Displays: the model sees all of one and goes where it wants by itself.
    fn on_displays(&self) -> bool {
        self.ctx.opts.scope == Scope::Displays
    }

    /// A run in Displays: look at the display as it is, and bring nothing forward.
    fn run_on_display(&mut self) {
        self.run = Some(Run::Look);
        let why = std::mem::take(&mut self.run_why);
        self.link.agents.main_acts(&why);
        self.next_check = Instant::now();
    }

    /// Take the screen, or give it back: then nothing is left to look at.
    fn set_sight(&mut self, to: Sight) {
        let from = std::mem::replace(&mut self.sight, to);
        if (from == Sight::Off) == (to == Sight::Off) {
            return;
        }
        // Tells a hold from being ready: the next check shows which it is now.
        self.held.take_if(|w| chats(w));
        self.watches.clear();
        if to == Sight::Off {
            self.ctx.release_cursor();
            self.ctx.leave_zoom("you gave the screen back");
            self.ctx.drop_settled();
            self.left = false;
            self.link.agents.main_done();
            (self.after_batch, self.since_batch, self.settle, self.secured) = (None, None, None, None);
        }
    }

    /// The view you're in: the window, or the display it is on.
    fn here_key(&self) -> u32 {
        view_key(self.here.as_ref())
    }

    /// Look at the view you're in at the next check, changed or not.
    fn relook(&mut self) {
        self.relook_view(self.here_key());
    }

    /// Look at this view at the next check, changed or not.
    fn relook_view(&mut self, key: u32) {
        if let Some(w) = self.watches.get_mut(&key) {
            w.looked = None;
        }
    }

    /// The same, without waiting for the check to come due.
    fn look_now(&mut self, key: u32) {
        self.relook_view(key);
        self.next_check = Instant::now();
    }

    /// What you wrote or a command's result waits to be read, and is read at
    /// once: it takes one model call now or later, so waiting saves nothing
    /// (lab 69). After a failed call it waits as a look does.
    fn unread_due(&self) -> bool {
        (self.unread_result || !self.inbox.is_empty()) && self.failed_looks == 0
    }

    /// The model's call can't run: it hears `why` at once, in a new look, sooner
    /// than the time between looks allows. The same failure again and again
    /// (`what`) stops until you step in.
    fn refuse(&mut self, what: &str, why: &str, view: u32) {
        // Once for a reply: the model hasn't heard of the first yet.
        let counted = std::mem::replace(&mut self.counted, true) && self.refused.is_some();
        let n = if counted { 0 } else { count_refusal(&mut self.refused, what) };
        if n >= REFUSALS {
            self.ctx.release_cursor();
            self.transcript.note(format!("{why} Cube now waits for the user."));
            return;
        }
        self.transcript.note(why);
        self.went(true);
        self.follow_up = true;
        self.unread_result |= self.sight == Sight::Off;
        self.look_now(view);
    }

    /// Keep track of a call and its result: the model hears when it goes in
    /// circles, and then Cube waits until you step in.
    fn circles(&mut self, name: &str, args: &Value, result: impl std::hash::Hash, took: Duration) {
        match self.repeats.called(name, args, result, took) {
            Some(Circles::Stop(n)) => {
                self.transcript.note(format!("You made the same calls with the same results {n} times in a row. Cube now waits for the user."));
                self.rest = Err(calls::AFTER);
                self.wait_for_you(CIRCLING, "Cube made the same calls over and over and stopped. Write to go on.");
            }
            Some(c) => {
                let on = self.tools_on();
                let wait = if on.contains(&"idle") { "idle with a wake, or wait longer in one command" } else { "wait longer in one command" };
                let stuck = if on.contains(&"ask") { ", or use ask if you need the user" } else { "" };
                self.transcript.note(agent::in_circles(c, wait, stuck));
            }
            None => {}
        }
    }

    /// Nothing more until you step in. You may be away and count on Cube.
    fn wait_for_you(&mut self, what: &str, says: &str) {
        self.refused = Some((what.into(), REFUSALS));
        self.ctx.release_cursor();
        if self.notify(Notice::Question) {
            session::notify("Cube is waiting for you", says);
        }
    }

    /// A planned batch doesn't run: say so, and tell the model why.
    fn skip(&mut self, shown: impl Into<String>, why: impl Into<String>) -> Result<(), String> {
        let shown = shown.into();
        audit(json!({"turn": self.turn, "skipped": shown}));
        self.link.log(Kind::Yield, shown);
        self.transcript.note(why);
        Ok(())
    }

    /// Go to another session, `id` or a new one. What the user sent since the
    /// log entry `asked` is for that one. If it can't be opened, stay here.
    fn switch(&mut self, id: Option<&str>, asked: u64) {
        if id.is_some_and(|id| self.link.store(|s| s.id() == id)) {
            self.link.store(|s| s.stay());
            return self.save();
        }
        self.link.store(|s| s.leave());
        let (root, on) = (self.link.store(|s| s.root()), self.cfg.save_sessions);
        let opened = match id {
            None => Ok((Store::new(&root, on), None)),
            Some(id) => {
                let mut crossed = false;
                let mut taken = self.link.take(&root, id, on, &mut crossed);
                if crossed && taken.is_err() {
                    self.save();
                    // Two Cubes that ask for each other's session would both
                    // wait: this one lets go first, then asks again. The other
                    // may have done the same, and no longer ask.
                    if self.link.store(|s| s.saves()) {
                        self.let_go(&root, asked);
                        taken = self.link.take(&root, id, on, &mut false);
                        if taken.is_err() {
                            self.link.store(|s| s.set_on(on));
                        }
                    }
                }
                taken.map(|(s, l)| (s, Some(l)))
            }
        };
        let (store, loaded) = match opened {
            Ok(o) => o,
            Err(e) => return self.stay(format!("Couldn’t open the session: {e}")),
        };
        let (whole, state) = self.leave_as_is();
        let from = self.link.shared.lock().sent_since(asked);
        // Paused before it shows: an old request never acts on today's screen by itself.
        if loaded.is_some() {
            self.link.pause.set(true, OPENED);
        }
        let parked = self.link.enter(store, loaded, from, |old| old.close(&whole, state));
        self.install(parked);
    }

    /// Close this session for the Cube that asks for it, on the way to another.
    /// What the user sent since the log entry `asked` waits in one that isn't
    /// on disk.
    fn let_go(&mut self, root: &std::path::Path, asked: u64) {
        let (whole, state) = self.leave_as_is();
        let from = self.link.shared.lock().sent_since(asked);
        let parked = self.link.enter(Store::new(root, false), None, from, |old| old.close(&whole, state));
        self.install(parked);
        self.link.store(|s| s.leave());
    }

    /// The session asked for can't be had: go on in this one, and say why.
    fn stay(&mut self, why: String) {
        self.link.store(|s| s.stay());
        self.save();
        self.link.log(Kind::Error, why);
    }

    /// End what goes on in this session, and save it: what `Store::close` takes.
    fn leave_as_is(&mut self) -> (Value, sessions::State) {
        self.stop_job("the user left this session");
        // What they say of it stays with them until this session is open again.
        self.stop_agents("the user left this session", LEAVING);
        self.link.agents.leave();
        self.save();
        (self.transcript.checkpoint(), self.state())
    }

    /// Go on in a new session, with the conversation from before `look`
    /// (`Handle::rewind`). What the user sent since the log entry `asked` is
    /// for that one. If it can't be made, stay here.
    fn rewind(&mut self, look: u64, asked: u64) {
        self.link.store(|s| s.leave());
        // Until the new one is there, nothing happens to this one.
        let (store, parked, log, clock) = match self.fork(look, asked) {
            Ok(f) => f,
            Err(e) => return self.stay(format!("Couldn’t go back: {e}")),
        };
        let (whole, state) = self.leave_as_is();
        let from = self.link.shared.lock().sent_since(asked);
        // Nothing of it was cut short, and it was never closed: no `Parked::revive`.
        self.link.show(store, log, from, |old| old.close(&whole, state));
        self.install(parked);
        // Saved after the one it came from: the next start opens it.
        let (whole, state) = (self.transcript.checkpoint(), self.state());
        self.link.store(|s| s.checkpoint(&whole, state));
        self.link.log(Kind::Info, format!("Went back to before your message of {clock}. Files, windows and anything sent are as they were."));
    }

    /// The session for `rewind`, its conversation and its log, and when the
    /// message it goes back to was sent.
    fn fork(&mut self, look: u64, asked: u64) -> Result<(Store, Parked, Vec<Entry>, String), String> {
        const GONE: &str = "that message is no longer in the conversation, only in its summary";
        let (_, clock, text) = self.heard.iter().find(|(id, ..)| *id == u128::from(look)).cloned().ok_or(GONE)?;
        // The checkpoint takes the changes not saved yet.
        self.save();
        let mut transcript = Transcript::restore(&self.transcript.checkpoint(), cube_llm::Ttl::Hour)?;
        if !transcript.rewind_to(look.into()) {
            return Err(GONE.into());
        }
        transcript.load_images(|n| self.link.store(|s| s.image(n)));
        let now = self.state();
        // What the turns that stay say of a wake, a running command and the
        // folder may no longer be so.
        let folder = now.folder.as_ref().map(|f| format!(" The next shell command starts in {f}.")).unwrap_or_default();
        transcript.note_next(format!(
            "The user rewound this conversation to before their message of {}. Some of what you did is no longer shown here, such as everything after that message, but it did happen. \
             Check the current state before relying on earlier results or repeating an action. \
             No wake is set now, and no result of an earlier shell command or agent is still to come: one shown as running has ended or was stopped.{folder}",
            dated(look, &clock)
        ));
        let kept = |id: u64| transcript.looks().any(|l| l.id == u128::from(id));
        let state = sessions::State {
            heard: now.heard.into_iter().filter(|(id, ..)| kept(*id)).collect(),
            earlier: now.earlier,
            folder: now.folder,
            ended: Some(REWOUND.into()),
            ..Default::default()
        };
        let store = self.link.store(|s| s.fork(look, &text, &mut transcript, state.clone()))?;
        let mut log: Vec<Entry> = {
            let s = self.link.shared.lock();
            let until = asked.saturating_sub(s.log_dropped()) as usize;
            let shown = s.log.iter().take(until);
            let stays = sessions::before(shown.clone().map(|e| (e.at, e.kind, e.text.as_str())), look, &text);
            shown.zip(stays).filter(|(_, stays)| *stays).map(|(e, _)| Entry { restored: true, ..e.clone() }).collect()
        };
        // The point is older than what is shown.
        if log.is_empty() {
            log = store.past();
        }
        Ok((store, Parked { transcript, state }, log, clock))
    }

    /// Go on with this conversation, and with nothing from the one before.
    fn install(&mut self, p: Parked) {
        let Parked { transcript, state } = p;
        self.refused = None;
        self.repeats.clear();
        self.follow_up = false;
        self.failed_looks = 0;
        self.unread_result = false;
        self.ran_at = None;
        self.set_sight(Sight::Off);
        self.dead.clear();
        self.settle = None;
        self.run = None;
        self.woke = None;
        self.drop_suggestion();
        self.transcript = transcript;
        self.transcript.keep_changes();
        self.refit = !self.transcript.is_empty();
        // Read again: the files may have changed since.
        self.project = None;
        self.earlier = state.earlier;
        self.set_head();
        self.heard = state.heard.into_iter().map(|(id, at, m)| (id.into(), at, m)).collect();
        self.inbox = state.unread;
        self.show_next = !self.inbox.is_empty();
        self.answered = state.images;
        self.ended = state.ended;
        self.closed = state.closed;
        self.wake = state.wake.map(|w| Wake { late: w.due < now_ms(), due: w.due, check: w.check });
        // Its own folder, and no approval from another session.
        self.work = work_dir(self.link);
        self.link.agents.ask_again();
        self.ctx.opts = options(&self.cfg, &self.work, &self.link.agents, None);
        self.folder = state.folder.map(PathBuf::from);
        if let Some(t) = &mut self.ctx.opts.code
            && let Some(folder) = self.folder.take()
        {
            t.go_to(folder);
        }
        self.client.session = self.link.store(|s| {
            s.set_model(&self.client.model);
            s.route().to_string()
        });
        self.settle_in();
        self.link.agents.enter();
        self.publish_wake();
        self.publish_said();
        if self.refit {
            self.publish_context();
        }
        self.save();
        self.relook();
    }

    /// What a session keeps besides the transcript.
    fn state(&self) -> sessions::State {
        let folder = match &self.ctx.opts.code {
            Some(t) => t.left_in(),
            None => self.folder.as_deref(),
        };
        sessions::State {
            earlier: self.earlier.clone(),
            heard: self.heard.iter().map(|(id, at, m)| (*id as u64, at.clone(), m.clone())).collect(),
            unread: self.inbox.clone(),
            sent: vec![],
            images: self.answered.clone(),
            wake: self.woke.as_ref().or(self.wake.as_ref()).map(|w| sessions::Wake { due: w.due, check: w.check.clone() }),
            folder: folder.map(|f| f.to_string_lossy().into_owned()),
            ended: self.ended.clone(),
            job: self.job.as_ref().map(|(at, _)| at.clone()),
            closed: self.closed,
        }
    }

    /// Save what changed since the last time.
    fn save(&mut self) {
        let state = self.state();
        if self.link.store(|s| s.wants_checkpoint()) {
            let whole = self.transcript.checkpoint();
            self.link.store(|s| s.checkpoint(&whole, state));
        } else {
            let changes = self.transcript.take_changes();
            self.link.store(|s| s.save(changes, state));
        }
    }

    /// Saving failed: said once, and Cube goes on in memory.
    fn report_trouble(&self) {
        if let Some(e) = self.link.store(|s| s.trouble()) {
            self.link.log(Kind::Error, format!("Couldn’t save the session: {e}. It goes on in memory."));
        }
    }

    /// You wrote: a conversation that stopped goes on.
    fn reopen(&mut self) {
        self.settle_in();
        self.ended = None;
        self.drop_suggestion();
    }

    /// After a reply, once Cube waits for you and nothing else: have the model
    /// write what you may want to say next, beside whatever Cube does. It is
    /// only shown, never sent by itself, and the conversation doesn't have it.
    /// What you do meanwhile comes first; a call that fails is just no suggestion.
    fn suggest(&mut self) {
        if !self.replied {
            return;
        }
        let due = !self.inbox.is_empty() || self.unread_result || self.follow_up || self.after_batch.is_some() || self.woke.is_some() || self.run.is_some();
        // A command, an agent or the wake goes on by itself.
        let waits = self.job.is_some() || self.wake.is_some() || self.link.agents.unfinished().is_some();
        if due || waits || self.paused || self.link.pause.is_on() || self.link.wrote() {
            return;
        }
        self.replied = false;
        if !self.cfg.suggest || !self.link.shared.lock().suggests || self.over_budget() || self.link.holds.on(&self.client) {
            return;
        }
        // As the reply was asked for, or the prompt cache doesn't hold.
        let Some((system, tools)) = &self.sent else { return };
        let (messages, tools) = (self.transcript.suggest(&self.client, system), tools.clone());
        let stop = Arc::new(AtomicBool::new(false));
        self.suggesting = Some(stop.clone());
        let halt = stop.clone();
        let client = self.client.beside(move || halt.load(Ordering::SeqCst));
        let (shared, agents) = (self.link.shared.clone(), self.link.agents.clone());
        std::thread::spawn(move || match client.prose(Piece::Message, &messages, &tools) {
            Ok(p) => {
                agents.spent(p.cost);
                let text = suggestion(&p.text);
                let mut s = shared.lock();
                // `drop_suggestion` stops it before it takes the lock.
                if text.is_some() && s.sent.is_empty() && !stop.load(Ordering::SeqCst) {
                    s.suggestion = text;
                }
            }
            Err(_) if client.is_stopped() => {}
            Err(e) => eprintln!("No message suggested: {e}"),
        });
    }

    /// The conversation went on: what was suggested, or is being written, is
    /// from before.
    fn drop_suggestion(&mut self) {
        self.replied = false;
        if let Some(stop) = self.suggesting.take() {
            stop.store(true, Ordering::SeqCst);
        }
        let mut s = self.link.shared.lock();
        if s.suggestion.is_some() {
            s.suggestion = None;
        }
    }

    /// What the user said that Cube still keeps: read (at the head, then in
    /// the conversation's looks), then unread.
    fn said(&self) -> crate::config::Said {
        let heard = self.heard.iter().map(|(_, at, m)| (at.clone(), m.clone()));
        let read = self.earlier.iter().cloned().chain(heard);
        read.chain(self.unread()).collect()
    }

    /// What the user said since the last look, with its clock time.
    fn unread(&self) -> Vec<(String, String)> {
        self.inbox.iter().map(|(t, m)| (clock::time_or_date(*t), m.clone())).collect()
    }

    /// After a look and what it led to, so a summary never comes between
    /// a look and its action. What the user said in a retired look moves
    /// to the head.
    fn compact(&mut self) {
        // Spent: the oldest turns keep a line each instead.
        let spent = self.over_budget();
        let done = self.summarize(|t, client, system, write| {
            t.compact(client, system, &mut |m| if spent { Err("Hourly model budget reached.".into()) } else { write(m) })
        });
        match done.note {
            Some(note) => {
                self.link.log(Kind::Info, note);
                self.retired(&done.looks);
            }
            None => self.publish_context(),
        }
    }

    /// The user asked for a summary now (`Handle::compact`). If there can't be
    /// one, the conversation stays as it is and the log says why.
    fn compact_now(&mut self, focus: Option<&str>) {
        let flips = self.link.pause.flips.load(Ordering::SeqCst);
        // The TUI checked, but you may have paused since.
        if self.link.pause.is_on() {
            return self.link.log(Kind::Error, COMPACT_PAUSED);
        }
        if self.over_budget() {
            return self.link.log(Kind::Error, "Not compacted: the hourly model budget is reached");
        }
        let shown = self.link.shared.lock().state.clone();
        self.link.set_state(State::Thinking);
        // Just opened, it is sized for the model in use. Whether it still has
        // to shrink for it is seen before the next look (`catch_up`).
        if self.refit {
            let listed = self.client.context_tokens();
            self.transcript.fit(&self.client, listed);
        }
        let before = self.transcript.tokens();
        let done = self.summarize(|t, client, system, write| t.compact_now(client, system, focus, write));
        match done {
            Ok(done) => {
                self.retired(&done.looks);
                self.link.log(Kind::Info, format!("Compacted the conversation from {} to {} tokens", thousands(before), thousands(self.transcript.tokens())));
            }
            Err(_) if self.link.pause.flips.load(Ordering::SeqCst) != flips => self.link.log(Kind::Pause, "Cancelled compacting. The conversation is as it was."),
            // Cube is quitting.
            Err(_) if self.client.is_stopped() => {}
            Err(e) => self.link.log(Kind::Error, format!("Couldn’t compact the conversation: {e}")),
        }
        // A hold goes on, and is only shown when it changes.
        self.link.set_state(shown);
    }

    /// Shorten the conversation with `how`, which has the model write the
    /// summary with what it is given: the system prompt and a model call.
    fn summarize<T>(&mut self, how: impl FnOnce(&mut Transcript, &Client, &str, &mut Write) -> T) -> T {
        // Nothing sent yet: what the next look will send.
        let (sent, new) = (self.sent.take(), OnceCell::new());
        let (system, tools) = sent.as_ref().unwrap_or_else(|| new.get_or_init(|| self.wording()));
        let (client, agents) = (&self.client, &self.link.agents);
        let done = how(&mut self.transcript, client, system, &mut |m| {
            let p = client.prose(Piece::Summary, m, tools)?;
            // Also for a summary that can't be used.
            agents.spent(p.cost);
            Ok(p.text)
        });
        self.sent = sent;
        done
    }

    /// The system prompt and tools, by the settings as they are.
    fn wording(&self) -> (String, Value) {
        let (on, scope, who) = (self.tools_on(), self.scope(), self.character.as_ref());
        (system_prompt(&on, scope, who), tools(&on, scope, who, &self.work, &self.ctx.opts.code.as_ref().map(|t| t.access.clone()).unwrap_or_default()))
    }

    /// The turns of these looks are in the summary now: keep what the user
    /// said in them, and save the shorter conversation.
    fn retired(&mut self, looks: &[Look]) {
        if keep_earlier(&mut self.earlier, &mut self.heard, looks) {
            self.set_head();
            self.publish_said();
        }
        let (whole, state) = (self.transcript.checkpoint(), self.state());
        self.link.store(|s| s.checkpoint(&whole, state));
        self.publish_context();
    }

    fn publish_context(&self) {
        self.link.shared.lock().context = Some((self.transcript.tokens(), self.transcript.context()));
    }

    /// Show what the user said.
    fn publish_said(&self) {
        let said = self.said();
        let today = clock::date(now_ms());
        let mut points: Vec<RewindPoint> = vec![];
        for (id, clock, text) in &self.heard {
            let look = *id as u64;
            match points.last_mut().filter(|p| p.look == look) {
                Some(p) => p.texts.push(text.clone()),
                None => {
                    let clock = if clock::date(look) == today { clock.clone() } else { dated(look, clock) };
                    points.push(RewindPoint { look, clock, texts: vec![text.clone()] });
                }
            }
        }
        let mut s = self.link.shared.lock();
        (s.said, s.unread, s.rewind_points) = (said, self.inbox.len(), points);
    }

    /// The model asked to look again later: replaces any earlier wake. In 0
    /// minutes, it only cancels that.
    fn set_wake(&mut self, wake: &Value) {
        let Some(minutes) = wake["minutes"].as_f64().filter(|m| m.is_finite()) else { return };
        if minutes <= 0.0 {
            let cancelled = self.wake.take();
            self.publish_wake();
            self.transcript.note(match &cancelled {
                Some(w) => format!("The wake for {} is cancelled.", w.at()),
                None => "No wake was set.".into(),
            });
            if let Some(w) = cancelled {
                self.link.log(Kind::Info, format!("wake at {} cancelled", w.at()));
            }
            return;
        }
        let minutes = minutes.clamp(WAKE_MIN, 120.0);
        let check = wake["check"].as_str().unwrap_or("").trim().to_string();
        let wake = Wake { due: now_ms() + (minutes * 60_000.0) as u64, check, late: false };
        let (at, check) = (wake.at(), &wake.check);
        self.link.log(Kind::Info, if check.is_empty() { format!("wake at {at}") } else { format!("wake at {at} ({check})") });
        self.transcript.note(format!("Wake set for {at}: {check}"));
        self.wake = Some(wake);
        self.publish_wake();
    }

    /// Whether the wake came due just now: the next look or chat reads it.
    fn wake_due(&mut self) -> bool {
        if self.wake.as_ref().is_none_or(|w| now_ms() < w.due) {
            return false;
        }
        self.woke = self.wake.take();
        self.publish_wake();
        true
    }

    /// Show where shell commands start. Every turn of the loop calls this,
    /// so it only counts as a change when it is one.
    fn publish_folder(&self) {
        let folder = self.ctx.opts.code.as_ref().map(|t| t.folder());
        let mut s = self.link.shared.lock();
        if s.folder.as_deref() != folder {
            s.folder = folder.map(PathBuf::from);
        }
    }

    /// Show the pending wake in the TUI.
    fn publish_wake(&self) {
        let mut s = self.link.shared.lock();
        s.wake = self.wake.as_ref().map(|w| (clock::time(w.due), w.check.clone()));
    }

    /// Catch up with the pause switch: say what changed, once. True while paused.
    fn sync_pause(&mut self) -> bool {
        let on = self.link.pause.is_on();
        if on == self.paused {
            return on;
        }
        self.paused = on;
        let how = self.link.pause.how();
        if on {
            self.drop_batch_frame();
            self.held_up("paused");
            self.ctx.release_cursor_now();
            self.link.set_state(State::Paused(how.clone()));
            self.link.log(Kind::Pause, format!("paused ({how})"));
            if let Some(g) = self.ctx.ghost.as_mut() {
                g.hide();
            }
            self.paused_at = Some((clock(), how));
        } else {
            if let Some((at, by)) = self.paused_at.take()
                && by != STARTUP
                && by != OPENED
            {
                self.transcript.note_next(if by.starts_with(SECURITY_PAUSE) {
                    format!("Cube paused itself at {at}, as text matching a security rule was on screen; the user resumed it at {}.", clock())
                } else {
                    format!("The user paused Cube at {at} and resumed it at {}.", clock())
                });
            }
            self.held = None;
            self.link.holds.try_now(Instant::now());
            self.look_now(self.here_key());
            self.link.set_state(State::Watching);
            self.link.log(Kind::Pause, format!("resumed ({how})"));
        }
        on
    }

    /// The tools the model has: those on in settings, the shell only once
    /// it could start, and `TELL` where every reply has to be a call.
    fn tools_on(&self) -> Vec<&'static str> {
        let mut on = self.cfg.tools_on();
        if self.ctx.opts.code.is_none() {
            on.retain(|t| *t != crate::tools::NAME);
        }
        if self.no_desktop {
            on.retain(|t| *t != "computer");
        }
        if !on.is_empty() && self.client.options.must_call() {
            on.push(TELL);
        }
        on
    }

    /// What the model is told it sees: Auto window only where it can work.
    fn scope(&self) -> Scope {
        if self.ctx.opts.scope == Scope::Displays || self.ctx.display.is_some() {
            Scope::Displays
        } else if self.ctx.picks_windows() {
            Scope::Auto
        } else {
            Scope::Window
        }
    }

    /// Wherever you are when Cube next looks is where it works from.
    fn settle_in(&mut self) {
        self.place = None;
        self.left = false;
    }

    /// Whether you are in another window than Cube's by your own doing
    /// (`window` is in front), or another app came up by itself while Cube
    /// only watches: Cube doesn't look there. Displays shows all.
    fn moved_away(&mut self, window: (i32, u32)) -> bool {
        let seen = watch::now();
        let place = self.place.get_or_insert(Place { window, seen, acted: 0 });
        if place.window.0 == UNKNOWN && window.0 != UNKNOWN && self.home.is_none() {
            // That was Cube's terminal, as far as is known.
            place.window = window;
        }
        if place.window == window {
            place.seen = seen;
            self.left = false;
        } else if place.left_for(window, watch::user_input_since)
            || self.sight == Sight::Watching && place.window.0 != window.0 && seen.saturating_sub(place.acted) > OPENS_WITHIN
        {
            self.left = true;
        }
        self.left && self.ctx.opts.scope != Scope::Displays
    }

    /// Whether the next window you go to is shown to the model at once: what
    /// you wrote ("sort these files") may be about it.
    fn shows_next(&self) -> bool {
        self.show_next && self.scope() == Scope::Window && self.tools_on().contains(&"computer")
    }

    /// You're in `window` and Cube doesn't have the screen: from now on it is
    /// the one to look at. Whether to look now.
    fn went_to(&mut self, window: (i32, u32)) -> bool {
        if self.moved_away(window) || !self.shows_next() {
            return false;
        }
        self.set_sight(Sight::Shown);
        self.run = Some(Run::Look);
        true
    }

    /// The window you went to can't be shown. The model didn't ask for it, so
    /// nothing waits for it: what needs no screen goes on.
    fn not_shown(&mut self, why: &str) {
        self.link.log(Kind::Info, format!("Window not sent to the model: {why}"));
        self.transcript.note_next(format!("The user went to a window after writing, but it couldn't be shown to you: {why}."));
        self.run = None;
        self.show_next = false;
        self.set_sight(Sight::Off);
        self.next_check = Instant::now();
    }

    /// Cube acts in this window, or brings it to the front, from the time `acted`.
    fn work_in(&mut self, window: (i32, u32), acted: u64) {
        self.place = Some(Place { window, seen: acted, acted });
    }

    /// The other open windows, under a look's "In front" line, or why the
    /// model can't go to them now. Empty unless it may choose windows.
    fn other_windows(&self) -> String {
        if self.scope() != Scope::Auto {
            return String::new();
        }
        Some(self.ctx.window_list()).filter(|l| !l.is_empty()).map(|l| format!("Other open windows: {l}")).unwrap_or_default()
    }

    /// Whether `why` holds nothing back: Cube doesn't have the screen, or you
    /// left its window. Or an agent has the computer, which its own entries
    /// in the log say.
    fn only_ready(&self, why: &str) -> bool {
        chats(why) && self.sight == Sight::Off || why == AWAY || why.starts_with(LENT)
    }

    /// What Cube shows while `why` keeps it from looking.
    fn held_state(&self, why: String) -> State {
        if self.only_ready(&why) { State::Ready(why) } else { State::Held(why) }
    }

    /// Log only transitions, so a long hold is one line. Being ready in
    /// Cube's own window is no hold: it isn't logged.
    fn hold(&mut self, why: Option<String>) {
        if why == self.held {
            // The same reason, but the next try is later.
            if let Some((why, until)) = why.zip(self.until.take()) {
                let state = State::HeldUntil { why, until };
                if self.link.shared.lock().state != state {
                    self.link.set_state(state);
                }
            }
            return;
        }
        let was_held = self.held.as_ref().is_some_and(|w| !self.only_ready(w));
        match &why {
            Some(w) => {
                self.ctx.release_cursor();
                self.drop_batch_frame();
                self.link.set_state(match self.until.take() {
                    Some(until) => State::HeldUntil { why: w.clone(), until },
                    None => self.held_state(w.clone()),
                });
                if !self.only_ready(w) {
                    self.link.log(Kind::Hold, w.clone());
                } else if was_held && self.secured.is_none() {
                    self.link.log(Kind::Hold, "Hold cleared");
                }
            }
            None => {
                self.link.set_state(State::Watching);
                if was_held {
                    self.link.log(Kind::Hold, "Hold cleared");
                }
            }
        }
        // Back in the window, a look comes only if it changed or is owed.
        let left = [&self.held, &why].iter().any(|w| w.as_deref().is_some_and(chats));
        self.held = why;
        if !left {
            self.relook();
        }
    }

    /// A security rule holds: show it, once; the next look that passes ends it.
    fn secure_hold(&mut self, why: String) {
        if self.secured.as_ref().is_some_and(|s| s.0 == why) {
            return self.link.set_state(State::Held(why));
        }
        let since = self.secured.take().map_or_else(Instant::now, |s| s.1);
        self.ctx.release_cursor();
        self.link.set_state(State::Held(why.clone()));
        self.link.log(Kind::Hold, why.clone());
        self.held = Some(why.clone());
        self.secured = Some((why, since));
    }

    /// A security rule stops: pause, and tell you.
    fn secure_stop(&mut self, why: String) {
        self.secured = None;
        self.link.log(Kind::Error, format!("{why}. Pausing."));
        if self.cfg.notify && !self.cube_in_front() {
            session::notify("Cube paused", &why);
        }
        self.link.pause.set(true, &format!("{SECURITY_PAUSE}: {}", agent::stopped_by(&why)));
        self.sync_pause();
    }

    /// The past hour's spending reached the budget, if there is one.
    fn over_budget(&mut self) -> bool {
        self.cfg.budget_per_hour > 0.0 && self.link.agents.spent_hour() >= self.cfg.budget_per_hour
    }

    /// Seconds since the last look.
    fn since_look(&self) -> f64 {
        self.last_look.map_or(f64::INFINITY, |t| t.elapsed().as_secs_f64())
    }

    /// Why `pid` is Cube's own (its terminal, a connected app), if it is.
    fn own(&self, pid: i32) -> Option<&'static str> {
        if Some(pid) == self.home || pid == std::process::id() as i32 {
            Some(TERMINAL_IN_FRONT)
        } else if self.link.app_pids().contains(&pid) {
            Some(APP_IN_FRONT)
        } else {
            None
        }
    }

    /// Displays: whether the display is looked at with Cube's own window in
    /// front, as the model is at work there. Not while it only watches: what
    /// Cube writes in its window is a change, and each look writes more. For
    /// the same reason not after failed looks.
    fn looks_past_own(&self) -> bool {
        self.on_displays() && self.sight == Sight::Working && self.failed_looks <= FAILED_LOOK_RETRIES
    }

    /// You're in `app`, which Cube may act on: a run goes there from now.
    fn set_target(&mut self, pid: i32, app: &str) {
        if self.target.as_ref().is_some_and(|(p, a)| *p == pid && a == app) {
            return;
        }
        self.target = Some((pid, app.to_string()));
        // Kept for another scope: in Displays a run goes to no app.
        if !self.on_displays() {
            self.link.shared.lock().target = app.to_string();
        }
    }

    /// Before your first message too: where a run would go.
    fn track_target(&mut self) {
        let Ok(pid) = ax::frontmost_pid() else { return };
        if self.own(pid).is_some() {
            return;
        }
        let Some(win) = screen::front_window(pid) else { return };
        if !self.target.as_ref().is_some_and(|(p, _)| *p == pid) {
            let Some(app) = ax::app_name(pid) else { return };
            self.set_target(pid, &app);
        }
        self.target_win = Some(win.id);
    }

    /// A run, with Cube's own window in front: bring back the app you were
    /// in, unless the run came too long ago (`by`). Ok: its name; Err: why not.
    fn switch_back(&mut self, by: Instant) -> Result<String, String> {
        let Some((pid, _)) = self.target.clone() else {
            return Err("No app to act in yet. Switch to it, and Cube looks there.".into());
        };
        let Some(app) = ax::app_name(pid) else {
            self.target = None;
            self.target_win = None;
            self.link.shared.lock().target.clear();
            return Err("The app to act in has quit. Switch to the one you want, and Cube looks there.".into());
        };
        if Instant::now() > by {
            return Err(format!("Not switching to {app}: you asked over {} s ago. Switch to it, and Cube looks there.", SWITCH_WITHIN.as_secs()));
        }
        self.link.set_state(State::Switching(app.clone()));
        // Raised first so activation surfaces it, and again if the app
        // brought another of its windows forward anyway.
        let win = self.target_win.and_then(screen::window).filter(|w| w.pid == pid);
        if let Some(w) = &win {
            let _ = ax::raise_window(w);
        }
        if !ax::bring_to_front(pid) {
            return Err(format!("Couldn’t bring {app} forward. Switch to it, and Cube looks there."));
        }
        if let Some(w) = &win
            && screen::front_window(pid).is_some_and(|f| f.id != w.id)
        {
            let _ = ax::raise_window(w);
        }
        Ok(app)
    }

    /// Check and follow the same front app. Never select an unchecked
    /// second pid between the exclusion check and the window lookup.
    fn follow_front(&mut self) -> Result<(), String> {
        self.until = None;
        self.no_desktop = false;
        if self.inbox.is_empty() && self.earlier.is_empty() && self.heard.is_empty() {
            self.track_target();
            return Err("Waiting for your first message".into());
        }
        if let Some((what, n)) = self.refused.as_ref().filter(|r| r.1 >= REFUSALS) {
            let (until, why) = match what.as_str() {
                MALFORMED => ("Waiting for your message.".into(), format!("The model’s desktop actions were malformed {n} times in a row. Write to go on.")),
                MISSING_TEXT => ("Waiting for your message.".into(), format!("The model omitted required text {n} times in a row. Write to go on.")),
                LOOPING => ("Waiting for your message.".into(), "Cube did the same steps many times and can’t tell if that’s finished. Check the screen, then write to go on.".into()),
                CIRCLING => ("Waiting for your message.".into(), "Cube made the same calls over and over, with the same results. Write to go on.".into()),
                RAMBLING => (
                    "Waiting for your message or another model in Settings › Model.".into(),
                    "The model repeated the same passage over and over, twice in a row. Write to go on, or choose another model in Settings › Model.".into(),
                ),
                CUT_OFF => (
                    "Waiting for your message or a higher Max output tokens in Settings › Model.".into(),
                    format!("The model’s reply was cut off at its output limit {n} times in a row. Raise Max output tokens in Settings › Model or write to go on."),
                ),
                name => (
                    format!("Waiting for your message or {name} turned on in Settings › Tools."),
                    format!("The model called the {name} tool, which is off, {n} times in a row. Turn it on in Settings › Tools or write to go on."),
                ),
            };
            self.until = Some(until);
            return Err(why);
        }
        if self.tools_on().is_empty() {
            return Err("No tools are on. Turn one on in Settings › Tools.".into());
        }
        let blocked = session::screen_unavailable().or_else(|| session::secure_input().then_some("Secure keyboard input is active"));
        // Over SSH that is another keyboard and screen than yours.
        if let Some(why) = blocked.filter(|_| self.home.is_some()) {
            return Err(why.into());
        }
        // Before Cube's own window: a chat there spends too.
        if self.over_budget() {
            self.until = Some(format!("Waiting for hourly spend to drop below ${:.2}.", self.cfg.budget_per_hour));
            return Err(format!("Model spending reached ${:.2} over the past hour", self.cfg.budget_per_hour));
        }
        if let Some(w) = self.link.holds.waits(&self.client, Instant::now()) {
            self.until = Some(format!("{} {}", w.why, w.then));
            return Err(w.why);
        }
        if let Some((name, why)) = self.link.agents.on_screen() {
            let since = clock();
            let lent = self.lent.get_or_insert_with(|| (since, vec![]));
            if !lent.1.contains(&name) {
                lent.1.push(name.clone());
            }
            // What you wrote is from wherever you are.
            if !self.inbox.is_empty() {
                self.settle_in();
            }
            let why = if why.is_empty() { String::new() } else { format!(": {why}") };
            return Err(format!("{LENT}{name} is using the computer{why}"));
        }
        if let Some((since, names)) = self.lent.take() {
            // The windows it left in front are no move of yours.
            if self.sight == Sight::Off {
                self.settle_in();
            }
            self.dead.clear();
            if self.sight != Sight::Off {
                self.transcript.note_next(format!("From {since} to {} you saw nothing of the screen: the computer was with {}. Windows and what is in them may have changed.", clock(), names.join(", ")));
            }
            // One look after the last of them, not at every hand-over.
            if !self.link.agents.in_line() || self.run.is_some() {
                self.relook();
            }
        }
        let front = blocked.map_or_else(|| ax::frontmost_pid().map_err(|e| e.to_string()), |why| Err(why.into()));
        let pid = match front {
            Ok(pid) => pid,
            Err(why) if self.home.is_none() => {
                self.no_desktop = true;
                return Err(format!("No desktop to work on from here ({why})"));
            }
            Err(_) if self.sight == Sight::Off => return Err(NO_SCREEN.into()),
            Err(why) => return Err(why),
        };
        let own = self.own(pid);
        if let Some(why) = own.filter(|_| !self.looks_past_own()) {
            return Err(why.into());
        }
        let name = ax::app_name(pid);
        let app = name.clone().unwrap_or_else(|| format!("pid {pid}"));
        let win = screen::pick_window(pid, None, ax::main_window_frame(pid));
        // The desktop or a panel in front is no app to go back to.
        if let Some(w) = win.as_ref().filter(|w| own.is_none() && name.is_some() && w.id != 0) {
            self.set_target(pid, &app);
            self.target_win = Some(w.id);
        }
        // One that nobody knows may be Cube's own terminal, and the desktop is no window.
        if self.sight == Sight::Off && !win.as_ref().is_some_and(|w| pid != UNKNOWN && w.id != 0 && self.went_to((pid, w.id))) {
            return Err(NO_SCREEN.into());
        }
        let win = match win {
            Some(w) => w,
            None if self.ctx.opts.scope == Scope::Displays => agent::no_window(pid),
            None => return Err(format!("Waiting for a window in {app}")),
        };
        if self.moved_away((pid, win.id)) {
            // What waits needs no screen: chats go on.
            if self.run.take().is_some() {
                self.relook();
            }
            return Err(AWAY.into());
        }
        if pid != self.ctx.pid && own.is_none() {
            agent::wake_web(pid);
        }
        let before = (self.ctx.pid, self.ctx.win.id, self.here_key());
        if (self.ctx.pid, self.ctx.win.id) != (pid, win.id) {
            self.ctx.leave_zoom("the front app or window changed");
        }
        self.ctx.pid = pid;
        self.ctx.win = win.clone();
        self.ctx.check_zoom();
        self.ctx.hidden = self.own_pids();
        if self.ctx.opts.scope == Scope::Displays {
            self.screen_view()?;
        } else {
            self.here = None;
        }
        if before != (pid, win.id, self.here_key()) {
            self.ctx.leave_zoom("the front display changed");
            // You moved: look at where you are now.
            self.new_view(if own.is_some() { "Cube’s own window" } else { &app });
        }
        Ok(())
    }

    /// Another window (of `app`) or display is in view: look at it afresh.
    fn new_view(&mut self, app: &str) {
        let key = self.here_key();
        self.watches.remove(&key);
        self.dead.clear();
        let title = self.ctx.win.title.clone().unwrap_or_default();
        let front = if title.is_empty() { app.to_string() } else { format!("{app} ({title})") };
        self.link.log(Kind::Info, format!("Target: {front}"));
        self.link.shared.lock().front = front;
    }

    /// Screen mode: find the display you're on.
    fn screen_view(&mut self) -> Result<(), String> {
        let here = self.ctx.front_display()?;
        if self.here.as_ref().map(|d| d.id) != Some(here.id) {
            let n = screen::displays().len();
            let others = if n > 1 { format!(" ({} other display{})", n - 1, if n == 2 { "" } else { "s" }) } else { String::new() };
            self.link.log(Kind::Info, format!("Primary capture display: {}{others}", here.describe()));
        }
        self.here = Some(here);
        if self.ctx.zoomed() && self.ctx.display != self.here {
            self.ctx.leave_zoom("the selected display changed or became unavailable");
            self.relook();
        }
        Ok(())
    }

    /// Decide whether a look could be due; if so capture small, and look
    /// (with a full-size capture) when the window changed since the last look.
    fn tick(&mut self) -> Result<(), String> {
        if let Some(why) = &self.ended {
            self.link.set_state(State::Ended(why.clone()));
            // Not a hold: one from before shows again once the conversation goes on.
            self.held = None;
            return Ok(());
        }
        if let Err(e) = self.follow_front() {
            // In Cube's own window with the provider due a try: still on hold
            // until that is answered.
            if !(chats(&e) && self.link.holds.on(&self.client)) {
                self.hold(Some(e.clone()));
            }
            self.held_up("on hold");
            let lent = e.starts_with(LENT);
            let own = chats(&e) || self.no_desktop || lent;
            // There is no app to go to, or nothing Cube may do there: a run
            // is answered as a message is.
            if own && !self.tools_on().contains(&"computer") && self.run.take().is_some() && self.no_desktop {
                self.link.log(Kind::Error, e.clone());
            }
            // The model asked for the screen while you were busy here.
            if own && let Some(Run::WhenStill(by)) = self.run {
                self.run = once_still(by, Instant::now(), input::user_idle_secs() >= self.cfg.quiet_secs);
                match self.run {
                    Some(Run::WhenStill(_)) => {
                        self.link.set_state(State::Yielding(IfBusy::DropsSteps));
                        return Ok(());
                    }
                    Some(_) => {
                        if let Some(place) = self.place {
                            self.work_in(place.window, watch::now());
                        }
                    }
                    // You stayed busy: the look comes once you're back in the app.
                    None => {
                        self.link.log(Kind::Yield, "Not switching: you were busy in Cube’s window. Go to the app, and Cube looks there.");
                        self.relook();
                    }
                }
            }
            // A run: back to the app you were in, where the look comes at once.
            if own && let Some(Run::Switch(by)) = self.run {
                self.run = Some(Run::Look);
                // Your app comes to the front now: no agent's window over it.
                let why = std::mem::take(&mut self.run_why);
                self.link.agents.main_acts(&why);
                let by = if lent {
                    // The agent's batch ends first.
                    let _ = Acting::take(&Who::Main, &why, || !self.link.pause.is_on() && !self.link.abort.load(Ordering::SeqCst));
                    if self.link.pause.is_on() {
                        return Ok(());
                    }
                    by.max(Instant::now() + Duration::from_secs(1))
                } else {
                    by
                };
                match self.switch_back(by) {
                    Ok(app) => {
                        self.link.log(Kind::Info, format!("Switched to {app} to act on what you wrote"));
                        self.next_check = Instant::now();
                    }
                    Err(why) => {
                        self.place = None;
                        self.link.set_state(self.held_state(e));
                        self.link.log(Kind::Error, why);
                    }
                }
                return Ok(());
            }
            // You wrote to Cube in its own window, or a command's result
            // waits to be read: a chat there and then, unless you ran it
            // (it all waits for that look).
            // So does a wake: you may stay here for long, and what it is for
            // (a reminder, a command to run) may need no screen.
            if own && self.run.is_none() {
                self.wake_due();
            }
            let asked = !self.inbox.is_empty() || self.unread_result || self.woke.is_some();
            let due = may_look(asked, self.since_look(), self.cfg.min_look_secs, self.unread_due() || self.follow_up) && self.failed_looks <= FAILED_LOOK_RETRIES;
            if own && due && self.run.is_none() && !self.tools_on().is_empty() {
                let chatted = self.chat(&e);
                self.compact();
                // Unless you paused meanwhile.
                if !self.paused {
                    self.link.set_state(self.held_state(e));
                }
                chatted?;
            }
            return Ok(());
        }
        if !self.link.holds.on(&self.client) {
            self.hold(self.secured.as_ref().map(|s| s.0.clone()));
        }
        // An agent that got the computer now would change what this looks at.
        if !self.link.agents.main_looks() {
            return Ok(());
        }
        // A run looks at where you are, changed or not.
        if self.run.is_some() {
            self.relook();
        }
        let idle = input::user_idle_secs();
        let quiet = idle >= self.cfg.quiet_secs;
        let since = self.since_look();
        let busy_ok = self.cfg.busy_look().is_some_and(|every| since >= every);
        // The model's wake came due: look again, changed or not.
        if self.wake_due() {
            self.relook();
        }
        // The view stopped changing after a look in a stretch of change.
        if let Some((key, _)) = self.settle.filter(|(_, due)| Instant::now() >= *due) {
            self.settle = None;
            self.relook_view(key);
        }
        // A message, a wake, a run or a command's result waiting makes a look
        // due even while you're busy; all but a wake don't wait for the time
        // between looks either.
        let at_once = self.run.is_some() || self.unread_due();
        let asked = !self.inbox.is_empty() || self.woke.is_some() || at_once;
        // You're busy, and only a command's result makes a look due: it is
        // read without a picture of what you're doing (unless nothing changed
        // since the model's last look, see `ran_at`).
        let only_result = !quiet && !busy_ok && self.inbox.is_empty() && self.woke.is_none() && self.run.is_none() && !self.follow_up && self.after_batch.is_none();
        // Too soon after a look, or you're busy and no look is due: no
        // capture could lead to a look, so don't capture.
        if !may_look(quiet || busy_ok || asked, since, self.cfg.min_look_secs, self.follow_up || at_once) {
            self.held_up(if quiet || busy_ok || asked { "too soon after the last look" } else { "you were busy" });
            let min = self.cfg.min_look_secs;
            self.link.set_state(match self.last_look {
                Some(t) if quiet => secs_after(t, min).map_or(State::Watching, State::Spacing),
                last => State::Yielding(if_busy(last, if asked { Some(min) } else { self.cfg.busy_look() }, Instant::now())),
            });
            return Ok(());
        }
        // Your input probably changed something: check at the fast pace again.
        let fresh = self.watches.get(&self.here_key()).is_none_or(|w| w.seen.is_none());
        if fresh || Duration::from_secs_f64(idle.min(3600.0)) < self.every {
            self.every = CHECK_MIN;
        }
        // Check the view small; look (full size) if it changed since its last look.
        let t = Instant::now();
        let mut moved = false;
        let found;
        let mut burst = false;
        // Right after a batch, its own last capture is what settling starts
        // from: two more to find that out would tell nothing new.
        if let Some(frame) = self.batch_frame() {
            let key = self.here_key();
            let mut w = self.watches.remove(&key).unwrap_or_default();
            w.look_at(&frame);
            (w.last_look, w.by_change) = (Some(Instant::now()), false);
            self.watches.insert(key, w);
            found = Some((key, frame));
            moved = true;
        } else {
            let view = self.here.clone();
            let key = self.here_key();
            let mut w = self.watches.remove(&key).unwrap_or_default();
            let mut this_moved = false;
            let enough = if self.sight == Sight::Watching { CHANGED_WATCHING } else { CHANGED };
            // With a baseline, a look comes only because the view changed.
            let by_change = w.looked.is_some();
            // Without one a look comes for certain: no small capture first.
            let certain = if by_change { Ok(None) } else { self.ctx.grab_look(&view) };
            let mut refuted = false;
            let grabbed = match certain {
                Ok(Some(frame)) => {
                    this_moved = watch_change(w.seen.as_ref(), None, &frame.scaled(THUMB_SIDE), enough).0;
                    Ok((None, Some(frame)))
                }
                Ok(None) => self.ctx.grab_watch(view, THUMB_SIDE, |thumb| {
                    let change = watch_change(w.seen.as_ref(), w.looked.as_ref(), thumb, enough);
                    this_moved = change.0;
                    change.1
                }, |frame| {
                    refuted = !w.confirms(frame, enough);
                    !refuted
                }).map(|(thumb, frame)| (Some(thumb), frame)),
                Err(e) => Err(e),
            };
            let (thumb, frame) = match grabbed {
                Ok(r) => r,
                Err(e) if self.sight == Sight::Shown => {
                    self.not_shown(&e);
                    return Ok(());
                }
                Err(e) => {
                    self.link.set_state(State::Held("Can’t capture the screen. Retrying.".into()));
                    return Err(e);
                }
            };
            moved |= this_moved && !refuted;
            if let Some(thumb) = thumb {
                w.seen = Some(thumb.clone());
                // Nothing changed: from now on compare small captures.
                if frame.is_some() || refuted {
                    (w.looked, w.scaled) = (Some(thumb), false);
                }
            } else if let Some(frame) = &frame {
                w.look_at(frame);
            }
            if frame.is_some() {
                burst = in_burst(by_change, w.by_change, w.last_look);
                w.last_look = Some(Instant::now());
                w.by_change = by_change;
            }
            self.watches.insert(key, w);
            found = frame.map(|f| (key, f));
        }
        let cost = t.elapsed();
        self.every = if moved { CHECK_MIN } else { (self.every * 3 / 2).min(CHECK_MAX) };
        self.next_check = Instant::now() + self.every.max(cost * COST_SHARE);
        self.link.set_state(if quiet { State::Watching } else { State::Yielding(if_busy(self.last_look, self.cfg.busy_look(), Instant::now())) });
        if let Some((key, frame)) = found {
            self.settle = None;
            self.ran_at = None;
            if only_result {
                // The look is still owed, once you pause.
                self.relook_view(key);
                self.link.set_state(State::Thinking);
                self.call(busy_look(&self.tools_on()), vec![], None, Instant::now())?;
                self.compact();
                return Ok(());
            }
            let (frame, settled) = match self.after_batch.take() {
                Some((changed, _)) if key == self.here_key() => {
                    let (frame, settled) = match self.ctx.settled(&frame, changed) {
                        Ok(r) => r,
                        // The look is still owed: its baseline must not hide it.
                        Err(e) => {
                            self.after_batch = Some((changed, None));
                            self.relook_view(key);
                            return Err(e);
                        }
                    };
                    // Later checks compare with what this look shows, or
                    // what changed while settling would bring another look.
                    if let Some(w) = self.watches.get_mut(&key)
                        && frame.zoom.is_none() {
                        let thumb = frame.scaled(THUMB_SIDE);
                        if w.looked.as_ref().is_some_and(|l| (l.width, l.height) == (thumb.width, thumb.height)) {
                            w.look_at(&frame);
                        }
                    }
                    (frame, settled)
                }
                _ => (frame, true),
            };
            self.look(frame, t, settled)?;
            self.compact();
            if burst {
                self.settle = Some((key, Instant::now() + SETTLE));
            }
        } else if let Some(shot) = self.ran_at.take().filter(|_| self.unread_result) {
            if self.still_shows(&shot) {
                self.same_look(shot)?;
                self.compact();
            } else {
                let key = self.here_key();
                self.look_now(key);
            }
        }
        Ok(())
    }

    /// The capture a batch just ended on, if the look at its result can
    /// start from it: the same app, window and display, not zoomed, moments
    /// ago, and you did nothing since.
    fn batch_frame(&mut self) -> Option<Frame> {
        let BatchFrame { frame, at, view, since } = self.after_batch.as_mut()?.1.take()?;
        if view != seen_view(&self.ctx) || watch::user_input_since(since) {
            self.ctx.drop_settled();
            self.held_up("its last capture was dropped: your input or another view");
            return None;
        }
        let here = self.ctx.display == self.here && !self.ctx.zoomed() && frame.zoom.is_none() && frame.bounds == self.ctx.bounds();
        let due = self.watches.get(&self.here_key()).is_none_or(|w| w.looked.is_none());
        (here && due && !self.ctx.switched && at.elapsed() < Duration::from_secs(1)).then_some(frame)
    }

    /// Note why the look at a batch's result didn't come yet.
    fn held_up(&mut self, why: &'static str) {
        if let Some(s) = &mut self.since_batch
            && !s.why.contains(&why) {
            s.why.push(why);
        }
    }

    /// Cube held or paused: what the batch ended on is no longer the view.
    fn drop_batch_frame(&mut self) {
        self.ctx.drop_settled();
        if let Some((_, frame)) = &mut self.after_batch {
            *frame = None;
        }
    }

    fn look(&mut self, frame: Frame, started: Instant, settled: bool) -> Result<(), String> {
        self.follow_up = false;
        self.run = None;
        self.link.set_state(State::Looking(self.ctx.shot_of()));
        let pid = self.ctx.pid;
        // Dead spots are points of the view they were found in.
        let view = view_key(self.ctx.display.as_ref());
        if self.last_view.replace(view) != Some(view) || self.ctx.switched {
            self.ctx.switched = false;
            self.dead.clear();
        }
        let guard = self.ctx.opts.guard.clone();
        let (jpeg, mut seen) = match self.ctx.read_look(&frame, agent::MarkUse::Prompt) {
            Err(e) if self.sight == Sight::Shown => {
                self.not_shown(&e);
                return Ok(());
            }
            read => read?,
        };
        // Before anything is read from the inbox: a held look keeps what you wrote for the next.
        let (jpeg, hidden) = match agent::gate(&guard, &frame, &seen) {
            agent::Gate::Send(shown, hidden) => (if hidden.is_empty() { jpeg } else { screen::jpeg(&shown)? }, hidden),
            agent::Gate::Hold(why) if self.sight == Sight::Shown => {
                self.not_shown(&why);
                return Ok(());
            }
            agent::Gate::Hold(why) => {
                self.secure_hold(why);
                return Ok(());
            }
            agent::Gate::Stop(why) => {
                self.secure_stop(why);
                return Ok(());
            }
        };
        if let Some((why, since)) = self.secured.take() {
            self.held = None;
            self.link.log(Kind::Hold, "Security hold cleared");
            self.transcript.note_next(agent::held_note(&why, since));
        }
        let mut listing = guard.scrub(&std::mem::take(&mut seen.listing)).0;
        let others = self.other_windows();
        if !others.is_empty() {
            listing = format!("{others}\n\n{listing}").trim_end().to_string();
        }
        let window = guard.scrub(&self.ctx.view_text(&ax::app_name(pid).unwrap_or_default(), false)).0;
        let woke = self.woke.as_ref().map(Wake::says);
        let said = self.unread();
        let caption = agent::shot_caption(self.ctx.shot_of(), &frame);
        let mut look = look_of(&said, woke.as_deref(), &window, &listing, &caption, &frame, jpeg);
        if !settled {
            look.caption.push_str(agent::STILL_CHANGING);
        }
        look.caption.push_str(&hidden);
        if self.sight == Sight::Shown {
            look.text.push_str(&shown_note(&self.tools_on()));
        }
        let id = look.id;
        self.call(look, said, Some(Shot { view, frame, seen, look: id }), started)
    }

    /// Whether `shot` is still what is in view, as far as is known without a
    /// capture (the check that comes first compares the pixels), and still
    /// in the conversation with its screenshot.
    fn still_shows(&self, shot: &Shot) -> bool {
        // A zoomed look has bounds and a baseline of its own: look again.
        let here = shot.view == self.here_key() && self.ctx.display == self.here && !self.ctx.zoomed() && shot.frame.zoom.is_none()
            && shot.frame.bounds == self.ctx.bounds();
        let nothing_new = self.inbox.is_empty() && self.woke.is_none() && self.run.is_none() && self.secured.is_none() && !self.ctx.switched;
        here && nothing_new && self.transcript.looks().any(|l| l.id == shot.look && l.jpeg.is_some())
    }

    /// A command gave its result and the view hasn't changed since the model
    /// saw it: go on from `shot`, with no new screenshot or listing.
    fn same_look(&mut self, shot: Shot) -> Result<(), String> {
        self.follow_up = false;
        self.link.set_state(State::Thinking);
        let others = self.other_windows();
        self.call(same_look_of(&others), vec![], Some(shot), Instant::now())
    }

    /// You wrote, or a command gave its result, and Cube doesn't see the
    /// screen (`why`): go on now, from the conversation and with the shell if
    /// it's on. For what needs the screen the model calls `computer`.
    fn chat(&mut self, why: &str) -> Result<(), String> {
        self.follow_up = false;
        self.link.set_state(State::Thinking);
        let said = self.unread();
        let on = self.tools_on();
        let mut windows = None;
        if self.scope() == Scope::Auto && on.contains(&"computer") && !why.starts_with(LENT) && why != AWAY {
            self.ctx.hidden = self.own_pids();
            windows = Some(self.ctx.app_list()).filter(|l| !l.is_empty());
        }
        let woke = self.woke.as_ref().map(Wake::says);
        let mut look = chat_look(&said, woke.as_deref(), why, &on, windows.as_deref());
        if self.shows_next() {
            look.text.push_str(SHOWN_NEXT);
        }
        self.call(look, said, None, Instant::now())
    }

    /// Write to the user as whoever is there now. Checked only as a model
    /// call goes out: a pet that comes makes no look due, and one that
    /// restarts between two calls changes nothing.
    fn meet_character(&mut self) {
        let now = self.link.character();
        if let Some(note) = takeover(self.character.as_ref(), now.as_ref()) {
            self.transcript.note_next(note);
            let name = now.as_ref().map(|c| c.name.clone());
            self.link.log(Kind::Info, format!("talking as {}", name.as_deref().unwrap_or("Cube")));
            self.link.shared.lock().character = name;
        }
        self.character = now;
    }

    /// Send `look`, which reads `said`, and carry out the model's call. A
    /// chat (no `shot`) runs nothing on screen.
    fn call(&mut self, look: Look, said: Vec<(String, String)>, shot: Option<Shot>, started: Instant) -> Result<(), String> {
        let done = self.ask_model(look, said, shot, started);
        // Until here is saved, a call Cube stops during has no known end. Those
        // of the reply that an error kept from running say so.
        self.transcript.finish();
        self.save();
        done
    }

    /// A conversation from disk: say how long it was closed, and make it fit
    /// the model in use, which may hold less than the one before.
    fn catch_up(&mut self) {
        if let Some(at) = self.closed.take() {
            self.transcript.note_next(format!("Cube was closed on {} and this conversation resumed on {}. Windows and what is on screen may have changed.", clock::stamp(at), clock::stamp(now_ms())));
        }
        if std::mem::take(&mut self.refit) {
            let listed = self.client.context_tokens();
            self.transcript.fit(&self.client, listed);
            self.compact();
            // Pausing ends a summary, and so does a provider that turns you
            // away: it is due again.
            self.refit = self.link.pause.is_on() || self.client.turned_away();
        }
    }

    /// The images in what the user said and answered since the last look, and
    /// those the model opened. One the conversation still shows isn't sent again.
    fn pasted(&self, said: &[(String, String)]) -> Vec<Image> {
        let mut numbers = self.answered.clone();
        numbers.extend(said.iter().flat_map(|(_, m)| images::mentioned(m)));
        numbers.sort_unstable();
        numbers.dedup();
        numbers.retain(|n| !self.transcript.looks().any(|l| l.images.iter().any(|i| i.number == *n)));
        self.link.store(|s| numbers.into_iter().filter_map(|number| Some(Image { number, jpeg: s.image(number)? })).collect())
    }

    /// Keep the image files that `text` names with `@`, each with its marker
    /// there from now on.
    fn mark_images(&self, text: &str) -> String {
        crate::mentions::mark_images(text, &crate::tools::launched().unwrap_or_default(), |file| {
            let read = match crate::access::never_sent(file, &self.work) {
                Some(why) => Err(why.to_string()),
                None => crate::access::open_there(file).map_err(|e| e.to_string()).and_then(images::read_open),
            };
            match read {
                Ok(jpeg) => Some(self.link.store(|s| s.add_image(jpeg))),
                Err(e) => {
                    self.link.log(Kind::Error, format!("Couldn’t attach {}: {e}", crate::files::from_here(&file.to_string_lossy())));
                    None
                }
            }
        })
    }

    /// The other files that `texts` name with `@`, for the model.
    fn attached(&mut self, texts: &[&str]) -> Attached {
        // Few messages name one.
        if !texts.iter().any(|t| t.contains('@')) {
            return Attached::default();
        }
        // Sized for the model in use, also in its first look.
        let listed = self.client.context_tokens();
        self.transcript.fit(&self.client, listed);
        // A byte for each token left: about a quarter of the room.
        let room = self.transcript.context().saturating_sub(self.transcript.tokens());
        crate::mentions::attach(texts.iter().copied(), &crate::tools::launched().unwrap_or_default(), &self.work, &self.ctx.opts.guard, room as usize)
    }

    fn log_attached(&self, notes: Vec<Result<String, String>>) {
        for note in notes {
            match note {
                Ok(done) => self.link.log(Kind::Info, done),
                Err(why) => self.link.log(Kind::Error, why),
            }
        }
    }

    /// The model's result for your answer to its question, with the files it names.
    fn answered_with(&mut self, answer: &str) -> (String, Vec<Result<String, String>>) {
        let Attached { text, notes } = self.attached(&[answer]);
        let answer = agent::answered(answer);
        (if text.is_empty() { answer } else { format!("{answer}\n\n{text}") }, notes)
    }

    /// Put in `look` what the messages it reads bring: images and files. Returns
    /// what to log of the files once they are sent.
    fn bring(&mut self, look: &mut Look, said: &[(String, String)]) -> Vec<Result<String, String>> {
        look.images = self.pasted(said);
        let texts: Vec<&str> = said.iter().map(|(_, m)| m.as_str()).collect();
        let Attached { text, notes } = self.attached(&texts);
        if !text.is_empty() {
            look.preface += &format!("\n\n{text}");
        }
        notes
    }

    /// The model call of `call`, and what it leads to.
    fn ask_model(&mut self, mut look: Look, said: Vec<(String, String)>, shot: Option<Shot>, started: Instant) -> Result<(), String> {
        self.turn += 1;
        self.ran_at = None;
        let turn = self.turn;
        let view = shot.as_ref().map_or(self.here_key(), |s| s.view);
        // Paused during the capture or the listing: send nothing.
        if self.sync_pause() {
            self.relook_view(view);
            return Ok(());
        }
        self.catch_up();
        // Or another Cube waits for the session.
        if self.sync_pause() || self.link.wanted() {
            self.relook_view(view);
            return Ok(());
        }
        // Looks can be minutes apart: the transcript keeps the cache for an hour.
        // A chat sends the same system prompt and tools, so the cache holds.
        if let Some((at, _)) = &self.job {
            look.text.push_str(&format!(" The shell command from {at} is still running; another shell call stops it."));
        }
        if self.tools_on().contains(&subagent::TOOL) {
            look.text.push_str(&self.link.agents.roster(None));
        }
        let attached = self.bring(&mut look, &said);
        self.meet_character();
        let (system, tools) = self.wording();
        self.ctx.note_zoom_exit(&mut self.transcript);
        // Another agent is finding out whether the provider is back.
        let Some(leave) = self.link.holds.go(&self.client, Instant::now()) else {
            self.relook_view(view);
            return Ok(());
        };
        let messages = self.transcript.messages(&self.client, &system, &look);
        self.repeats.look(started);
        let t0 = Instant::now();
        let flips = self.link.pause.flips.load(Ordering::SeqCst);
        let (result, context) = self.client.call_for_look(&messages, &tools, !self.client.options.must_call());
        drop(messages);
        leave.ended(&self.client, &result, Instant::now());
        if let Some(notice) = self.client.take_notice() {
            self.link.log(Kind::Info, notice);
        }
        if self.link.leaving() || self.link.wanted() {
            // The session shown next has no part in it.
            self.link.shared.lock().thinking = Thinking::default();
        } else {
            self.link.shared.lock().end_thinking(result.as_ref().ok().map(|c| c.reasoning.as_str()));
        }
        if result.is_ok() {
            self.sent = Some((system, tools));
        }
        let timing = match &shot {
            Some(s) if look.jpeg.is_some() => {
                let mut timing = agent::look_timing(started, t0, &s.seen);
                if let Some(b) = self.since_batch.take() {
                    timing["after_batch"] = json!({"ms": started.saturating_duration_since(b.at).as_millis(), "held_up": b.why});
                }
                timing
            }
            _ => json!({"model_ms": t0.elapsed().as_millis()}),
        };
        agent::save_look(&look, || self.transcript.record(&self.client, &look), &result, &self.client.model, timing, None);
        // Paused while the model thought, even if resumed since: the look is
        // dropped. What you said stays unread, and this view is looked at
        // again after you resume.
        let paused = self.sync_pause();
        if (result.is_err() && paused) || self.link.pause.flips.load(Ordering::SeqCst) != flips {
            self.ctx.release_cursor();
            self.link.log(Kind::Pause, "Dropped the look in progress");
            self.relook_view(view);
            return Ok(());
        }
        // Ended for the Cube that waits for the session: what you said is read there.
        if result.is_err() && self.link.wanted() {
            self.ctx.release_cursor();
            return Ok(());
        }
        self.last_look = Some(Instant::now());
        // A failed call read nothing: with a message, a command's result or a
        // wake waiting, look again at the next check (no sooner than looks may
        // come) rather than only once the view changes; a few times, as a
        // failed call may still have cost something.
        if result.is_err() {
            // The provider serves nobody now: everything stays as it is, and
            // the same look is due when Cube tries again (`Holds`). The hold
            // says why.
            if self.link.holds.on(&self.client) {
                self.ctx.release_cursor();
                self.relook_view(view);
                return Ok(());
            }
            self.failed_looks += 1;
            if self.client.went_in_circles() {
                self.wait_for_you(RAMBLING, "The model kept repeating itself and was stopped. Write to go on, or pick another model.");
            }
            if (!self.inbox.is_empty() || self.unread_result || self.woke.is_some() || self.sight == Sight::Shown) && self.failed_looks <= FAILED_LOOK_RETRIES {
                self.relook_view(view);
            }
        }
        let call = result?;
        self.log_attached(attached);
        self.failed_looks = 0;
        self.unread_result = false;
        // Read, in a look or in a chat.
        self.woke = None;
        // Read: from now on it's in the conversation, with the look it came in.
        self.inbox.clear();
        self.answered.clear();
        self.heard.extend(said.into_iter().map(|(at, m)| (look.id, at, m)));
        let looked = look.jpeg.is_some();
        self.show_next &= !looked;
        self.transcript.push(&self.client, look, &call);
        self.transcript.fit(&self.client, context);
        self.publish_context();
        self.publish_said();
        // Before anything it calls for runs.
        self.save();
        if let Some(why) = calls::dropped(&call) {
            self.transcript.note_next(why);
        }
        self.link.agents.spent(call.cost);
        if call.cost.is_none() && !self.warned_cost {
            self.warned_cost = true;
            self.link.log(Kind::Error, format!("{} doesn’t report what calls cost: spending isn’t counted, and the hourly budget can’t hold Cube", self.client.endpoint));
        }
        {
            let mut s = self.link.shared.lock();
            s.cost_unknown = call.cost.is_none();
            s.looks += usize::from(looked);
            s.note = call.args["note"].as_str().unwrap_or("").to_string();
        }
        let acts = call.calls().any(|(name, _)| acts(name));
        let words = words(&call);
        if call.name != "idle" || !call.more.is_empty() || words.is_some() {
            self.drop_suggestion();
        }
        if let Some(said) = &words {
            let (face, text) = self.character.as_ref().map_or((None, said.as_str()), |c| c.face(said));
            self.replied = !acts;
            self.link.tell(text, face);
            if !acts && self.notify(Notice::Reply) {
                session::notify("Cube", text);
            }
            // Words alone have no result: that they were read goes without saying.
            if !call.is_words() {
                self.transcript.note("Your text was shown to the user.");
            }
        }
        let took = || format!("({} ms, {})", t0.elapsed().as_millis(), call.usage_note());
        self.counted = false;
        // Its arguments are missing or half there: nothing of it runs.
        if call.cut_off {
            self.link.log(Kind::Error, format!("The model’s {} call was cut off at its output limit. It was not run.", call.name));
            // In Cube's own window no look comes: another chat.
            self.unread_result = shot.is_none();
            self.refuse(CUT_OFF, &agent::cut_off(&call, &call.name), view);
            return Ok(());
        }
        if call.is_words() {
            self.your_turn(words.as_deref().unwrap_or_default());
            return Ok(());
        }
        let mut shot = shot;
        let plan = calls::plan(&call);
        let mut held = vec![];
        for (i, (name, args)) in call.calls().enumerate() {
            if i > 0 {
                self.transcript.next_call();
            }
            let stop = if i > 0 { self.held_back(flips) } else { None };
            match (stop, plan[i].as_ref()) {
                (Some(why), _) | (None, Some(&calls::Not::Fits(why))) => {
                    self.transcript.note(why);
                    // Not waiting is no loss to tell you of.
                    held.extend(Some(name).filter(|n| *n != "idle"));
                }
                (None, Some(calls::Not::Broken(why))) => {
                    held.push(name);
                    self.rest = Err(calls::AFTER);
                    self.refuse(CUT_OFF, why, view);
                }
                (None, None) if name == TELL && words.is_some() => {
                    self.rest = Ok(());
                    // Said, and it goes on if more comes after it.
                    if plan[i + 1..].iter().all(Option::is_some) {
                        self.your_turn(words.as_deref().unwrap_or_default());
                    }
                }
                (None, None) => {
                    if i > 0 {
                        self.link.set_state(State::Thinking);
                        // What the calls before it did, before it runs.
                        self.save();
                    }
                    self.rest = Err(calls::AFTER);
                    self.run_call(name, args, &mut shot, view, started, &took)?;
                }
            }
        }
        // On the way to another session, the log may already be that one's.
        if !held.is_empty() && !self.link.leaving() {
            let shown = format!("Not run from the same reply: {}", held.join(", "));
            audit(json!({"turn": turn, "skipped": shown}));
            self.link.log(Kind::Yield, shown);
        }
        Ok(())
    }

    /// Why the next call of the same reply doesn't run now. `flips`: the pause
    /// switch as it was when the model was asked. Resumed since, it was still
    /// asked for before you paused.
    fn held_back(&mut self, flips: u64) -> Option<&'static str> {
        if self.link.abort.load(Ordering::SeqCst) || self.link.leaving() || self.link.wanted() {
            return Some(CLOSED_BEFORE);
        }
        if self.sync_pause() || self.link.pause.flips.load(Ordering::SeqCst) != flips {
            return Some(PAUSED_BEFORE);
        }
        if self.link.wrote() {
            self.follow_up = true;
            return Some(WROTE_BEFORE);
        }
        self.rest.err()
    }

    /// Words, and no more to do: your turn, and the screen is yours again.
    fn your_turn(&mut self, said: &str) {
        self.refused = None;
        self.ctx.release_cursor();
        self.ctx.leave_zoom("you handed control back");
        self.set_sight(Sight::Off);
        self.circles(TELL, &json!({"message": said}), (), Duration::ZERO);
    }

    /// One call of a reply, the only one or in its turn. `took`: what the reply
    /// took and used, for the log.
    fn run_call(&mut self, name: &str, args: &Value, shot: &mut Option<Shot>, view: u32, started: Instant, took: &dyn Fn() -> String) -> Result<(), String> {
        let turn = self.turn;
        let note = args["note"].as_str().unwrap_or("").trim();
        let line = || format!("{note}  {}", took());
        // Only the tools it was given: one that's off is refused, and it hears why.
        let setting = match name {
            crate::tools::VIEW | EDIT => crate::tools::NAME,
            name if subagent::ours(name) => subagent::TOOL,
            other => other,
        };
        if !self.tools_on().contains(&setting) {
            let why = if self.no_desktop && setting == "computer" {
                "Not run: there is no desktop to work on from where the user runs Cube now.".into()
            } else if crate::config::TOOLS.iter().any(|t| t.0 == setting) {
                format!("The user turned the {setting} tool off in settings: {name} was not run. Use only the tools you have.")
            } else {
                format!("unknown tool {name}")
            };
            self.link.log(Kind::Error, format!("model called {name}: {why}"));
            self.refuse(name, &why, view);
            return Ok(());
        }
        if let Some(key) = missing_text(name, args) {
            self.unread_result = shot.is_none();
            self.refuse(MISSING_TEXT, &format!("Not run. {name} needs a nonempty {key} string."), view);
            return Ok(());
        }
        // Malformed or repeated steps count until others run (`act`).
        if name != "computer" || self.refused.as_ref().is_none_or(|(n, _)| n != MALFORMED && n != LOOPING) {
            self.refused = None;
        }
        if matches!(name, "idle" | "computer") {
            self.set_wake(&args["wake"]);
        }
        // Paused as the answer came: what would act or ask waits for you.
        let acts = acts(name);
        if acts && self.sync_pause() {
            self.link.log(Kind::Pause, format!("Held back the model’s {name} call"));
            self.transcript.note(PAUSED_BEFORE);
            self.unread_result = self.sight == Sight::Off || crate::tools::with_shell(name) || subagent::ours(name);
            return Ok(());
        }
        // You wrote while the model thought: its answer is from before that.
        if acts && self.link.wrote() {
            self.follow_up = true;
            return self.skip(format!("Held back the model’s {name} call (you wrote meanwhile)"), WROTE_BEFORE);
        }
        if name == "idle" {
            self.ctx.release_cursor();
            self.ctx.leave_zoom("you handed control back");
        }
        match name {
            "computer" if self.sight == Sight::Shown => self.set_sight(Sight::Working),
            "computer" => {}
            // Left out, it goes on seeing what it asked to see: nothing else might wake it.
            "idle" if args["watch"].as_bool().unwrap_or(matches!(self.sight, Sight::Working | Sight::Watching)) && self.tools_on().contains(&"computer") => self.set_sight(Sight::Watching),
            "idle" => self.set_sight(Sight::Off),
            _ if matches!(self.sight, Sight::Shown | Sight::Working) => self.set_sight(Sight::Off),
            _ => {}
        }
        match name {
            "idle" => {
                if !note.is_empty() {
                    self.link.log(Kind::Idle, line());
                }
                self.link.agents.main_done();
                self.transcript.note("ok");
                if self.wake.is_some() && args["wake"].is_object() {
                    self.repeats.fresh();
                }
            }
            "ask" => {
                self.ctx.release_cursor();
                self.link.agents.main_done();
                let expression = self.character.as_ref().and_then(|c| c.expression(args));
                let q = args["question"].as_str().unwrap_or("").trim();
                self.put_question(q, expression, view);
            }
            "computer" if shot.is_none() => self.act_from_chat(turn, args, view),
            "computer" => {
                if !note.is_empty() {
                    self.link.log(Kind::Look, line());
                }
                let shot = shot.take().expect("a chat doesn't get here");
                self.act(turn, args, &shot.seen, &shot.frame, shot.view, started)?;
            }
            name if name == crate::tools::NAME && self.ctx.opts.code.is_some() => {
                let unanswered = std::cell::Cell::new(false);
                let ask = self.link.approval(self.notify(Notice::Approval), &unanswered);
                let approved = self.ctx.prepare_shell().approve(args, &ask);
                let since = Instant::now();
                let (summary, mut result) = match approved {
                    Ok(ready) => match self.run_shell(ready) {
                        Some((summary, ran)) => (summary, Some(ran)),
                        // You wrote: read that first.
                        None => {
                            audit(json!({"tool": name, "args": args, "summary": "still running"}));
                            return Ok(());
                        }
                    },
                    Err(not_run) => *not_run,
                };
                let took = since.elapsed();
                self.log_shell(json!({"tool": name, "args": args}), &summary, result.as_mut());
                if result.is_none() && self.sync_pause() {
                    // Pausing closed the approval: not a decline.
                    self.transcript.note(summary);
                    self.transcript.note(PAUSED_BEFORE);
                    self.unread_result = true;
                } else if result.is_none() && unanswered.get() {
                    self.transcript.note(summary);
                    self.not_approved("the shell command");
                } else {
                    let digest = result.as_ref().map(|r| r.digest());
                    // None: you said no.
                    self.went(result.is_some());
                    agent::note_shell(&mut self.transcript, &self.ctx.opts.guard, summary, result, self.ctx.opts.code.as_mut());
                    if digest.is_some() {
                        self.read_result(shot, view);
                    }
                    self.circles(name, args, digest, took);
                }
            }
            name if name == crate::tools::VIEW && self.ctx.opts.code.is_some() => self.view_image(args, shot, view),
            EDIT if self.ctx.opts.code.is_some() => self.edit_file(args, shot, view),
            name if subagent::ours(name) => {
                // Unless you say no to the folder or the worktree.
                self.went(true);
                let at = if name == subagent::START { self.place(args) } else { Ok(Where::default()) };
                let said = match at {
                    Ok(at) => self.link.agents.call(None, name, args, at),
                    Err(why) => format!("Not done: {why}"),
                };
                audit(json!({"tool": name, "args": args, "summary": said}));
                self.transcript.note(&*said);
                // The screen doesn't show it: it goes on at once.
                self.read_result(shot, view);
                self.circles(name, args, said, Duration::ZERO);
            }
            other => {
                self.link.log(Kind::Error, format!("model called unknown tool {other}"));
                self.transcript.note(format!("unknown tool {other}"));
            }
        }
        Ok(())
    }

    /// Where a new agent works. Err: why it can't start.
    fn place(&mut self, args: &Value) -> Result<Where, String> {
        self.link.agents.may_start(None, args)?;
        let name = match &args["worktree"] {
            Value::Null => "",
            Value::String(name) => name.trim(),
            // Without one it would work in your files.
            other => return Err(format!("`worktree` takes the new worktree's name, not {other}")),
        };
        let own = self.ctx.opts.code.as_ref().map(|t| t.folder().to_path_buf());
        let mut at = Where { own, lent: self.lend(args)?, ..Where::default() };
        if !name.is_empty() {
            let (tree, start) = self.make_worktree(name, args, at.lent.as_deref())?;
            (at.worktree, at.start) = (Some(tree), Some(start));
        }
        Ok(at)
    }

    /// Make the git worktree `name` for a new agent: its top, and where the
    /// agent starts in it. `lent`: the folder you opened for it.
    fn make_worktree(&mut self, name: &str, args: &Value, lent: Option<&std::path::Path>) -> Result<(PathBuf, PathBuf), String> {
        let Some(shell) = &self.ctx.opts.code else { return Err("a worktree takes the shell tool, which is off".into()) };
        let plan = worktree::plan(name, &shell.folder().join(args["folder"].as_str().unwrap_or("").trim()))?;
        let mut access = shell.access.clone();
        if let Some(lent) = lent {
            access.works_in = Some(lent.into());
        }
        let tools = crate::tools::Tools::later(shell.workdir.clone(), false).with(access);
        self.ctx.prepare_shell();
        let unanswered = std::cell::Cell::new(false);
        let (made, summary, mut ran) = {
            let ask = self.link.approval(self.notify(Notice::Approval), &unanswered);
            self.link.set_state(State::Running(format!("git worktree add {name}")));
            let (pause, abort) = (&self.link.pause, &self.link.abort);
            plan.make(tools, &ask, &|| pause.is_on() || abort.load(Ordering::SeqCst))
        };
        self.log_shell(json!({"tool": crate::tools::NAME, "worktree": name}), &summary, ran.as_mut());
        match made {
            Made::Yes(start) => Ok((plan.at, start)),
            Made::No(why) => Err(why),
            Made::Declined => {
                self.went(false);
                Err(if unanswered.get() { no_answer(&self.link.pause, "the request to make the worktree") } else { "the user didn't allow making the worktree".into() })
            }
        }
    }

    /// The folder a new agent is to work in, if that isn't open to it and you
    /// say it may be. Err: it may not.
    fn lend(&mut self, args: &Value) -> Result<Option<PathBuf>, String> {
        let Some(shell) = &self.ctx.opts.code else { return Ok(None) };
        let named = args["folder"].as_str().unwrap_or("").trim();
        let Some(question) = subagent::folder_question(args, &shell.folder().join(named), &shell.access)? else { return Ok(None) };
        self.ctx.release_cursor();
        let notify = self.notify(Notice::Approval);
        match self.link.ask(ApprovalScope::Access, &question.text, notify) {
            Some('y') => {}
            Some('s') => self.link.agents.granted().store(true, Ordering::SeqCst),
            answer => {
                self.went(false);
                return Err(if answer.is_some() { "the user didn't allow that folder. Don't ask for it again".into() } else { no_answer(&self.link.pause, "the request for that folder") });
            }
        }
        Ok(Some(question.folder))
    }

    /// Output doesn't change the screen: without a turn of its own, the model
    /// might never read it. That is a look if the view changed, else
    /// `same_look` (or a chat, in Cube's window), at once (`unread_due`).
    fn read_result(&mut self, shot: &mut Option<Shot>, view: u32) {
        self.unread_result = true;
        match shot.take() {
            // The baseline stays: the check tells if it changed.
            Some(shot) => {
                self.ran_at = Some(shot);
                self.next_check = Instant::now();
            }
            // Kept by a call before this one of the same reply.
            None if self.ran_at.is_some() => self.next_check = Instant::now(),
            None => self.look_now(view),
        }
    }

    /// This call is over, and the next one of the reply may run if it `goes_on`:
    /// also after a failure, but not when you said no.
    fn went(&mut self, goes_on: bool) {
        self.rest = if goes_on { Ok(()) } else { Err(calls::AFTER) };
    }

    /// Show the model an image file, in a turn that follows at once.
    fn view_image(&mut self, args: &Value, shot: &mut Option<Shot>, view: u32) {
        let unanswered = std::cell::Cell::new(false);
        let ask = self.link.approval(self.notify(Notice::Approval), &unanswered);
        let viewed = self.ctx.prepare_shell().view(args, &ask);
        let entry = json!({"tool": crate::tools::VIEW, "args": args});
        if let Err(crate::tools::NotShown::Declined(path)) = &viewed
            && unanswered.get()
        {
            self.log_shell(entry, &format!("Image {path} → skipped"), None);
            if self.sync_pause() {
                // Pausing closed the approval: not a decline.
                self.transcript.note(PAUSED_BEFORE);
                self.unread_result = true;
            } else {
                self.not_approved(&format!("showing you {path}"));
            }
            return;
        }
        let declined = matches!(viewed, Err(crate::tools::NotShown::Declined(_)));
        let (summary, picture) = agent::note_view(&mut self.transcript, viewed, |jpeg| {
            let number = self.link.store(|s| s.add_image(jpeg));
            self.answered.push(number);
            number
        });
        self.log_shell(entry, &summary, None);
        self.went(!declined);
        if !declined {
            self.read_result(shot, view);
        }
        self.circles(crate::tools::VIEW, args, picture, Duration::ZERO);
    }

    /// Change a file for the model, which reads what came of it at once.
    fn edit_file(&mut self, args: &Value, shot: &mut Option<Shot>, view: u32) {
        let unanswered = std::cell::Cell::new(false);
        let ask = self.link.approval(self.notify(Notice::Approval), &unanswered);
        let mut edited = self.ctx.prepare_shell().edit(args, &ask);
        self.went(!edited.declined);
        let entry = json!({"tool": EDIT, "path": edited.path, "summary": edited.summary});
        edit_log(entry, &mut edited).into_iter().for_each(|e| self.link.shared.lock().push_log(e));
        if edited.declined && unanswered.get() {
            if self.sync_pause() {
                // Pausing closed the approval: not a decline.
                self.transcript.note(PAUSED_BEFORE);
                self.unread_result = true;
            } else {
                self.not_approved(&format!("the change of {}", edited.path));
            }
            return;
        }
        agent::note_edit(&mut self.transcript, &self.ctx.opts.guard, &edited);
        if !edited.declined {
            self.read_result(shot, view);
        }
        self.circles(EDIT, args, edited.summary, Duration::ZERO);
    }

    /// Run an approved command, the one from before stopped first. None: you
    /// wrote before it ended. It goes on (`job`) while the model reads that.
    fn run_shell(&mut self, ready: crate::tools::Ready) -> Option<(String, crate::tools::Ran)> {
        // It can take minutes: shown as work, not as a look.
        self.link.set_state(State::Running(ready.shown()));
        self.link.shared.lock().commands += 1;
        self.stop_job("another shell call replaced it");
        let (at, name, whole, shown) = (clock(), ready.name(), ready.whole(), ready.shown());
        self.link.store(|s| s.running(Some(&shown)));
        // Pausing or quitting stops a command that is running.
        let (pause, abort) = (self.link.pause.clone(), self.link.abort.clone());
        let job = Job::start(move |halt| ready.run(halt), move || pause.is_on() || abort.load(Ordering::SeqCst));
        loop {
            if let Some(ended) = job.wait(Duration::from_millis(50)) {
                self.link.store(|s| s.running(None));
                return Some(ended);
            }
            // Paused or quitting, it ends by itself, at once.
            if self.link.wrote() && !self.link.pause.is_on() && !self.link.abort.load(Ordering::SeqCst) {
                break;
            }
        }
        {
            let mut s = self.link.shared.lock();
            s.push_log(Entry { more: whole, ..Entry::new(clock(), Kind::Info, format!("Still running while Cube reads what you wrote: {name:?}")) });
            s.background = Some(shown);
        }
        self.transcript.note("Still running: the user wrote meanwhile, so read that first. Its result comes in a later turn, by itself. Another shell call stops it; to let it finish, use the other tools.");
        self.job = Some((at, job));
        self.follow_up = true;
        None
    }

    /// A command's end in the audit log and the activity log, where it opens
    /// to the whole command, and under it the files it touched, where Cube
    /// can tell.
    fn log_shell(&self, mut entry: Value, summary: &str, ran: Option<&mut crate::tools::Ran>) {
        entry["summary"] = summary.into();
        shell_log(entry, summary, ran).into_iter().for_each(|e| self.link.shared.lock().push_log(e));
    }

    /// The command that went on while you wrote, which is over or about to be.
    fn take_job(&mut self) -> Option<(String, Job)> {
        let job = self.job.take()?;
        self.link.shared.lock().background = None;
        self.link.store(|s| s.running(None));
        Some(job)
    }

    fn stop_job(&mut self, why: &str) {
        if let Some((at, job)) = self.take_job() {
            let ended = job.stop(why);
            self.job_ended(&at, ended);
        }
    }

    /// Take the result of a command that went on while you wrote, once it ends.
    fn collect_job(&mut self) {
        if let Some(ended) = self.job.as_ref().and_then(|(_, job)| job.wait(Duration::ZERO)) {
            let (at, _) = self.take_job().expect("it just ended");
            self.job_ended(&at, ended);
            self.look_now(self.here_key());
        }
    }

    /// What agents wrote or came to: the next turn reads it, as it does a
    /// command's end. Theirs until it is saved here.
    fn collect_agents(&mut self) {
        let news = self.link.agents.unread();
        if news.is_empty() {
            return;
        }
        for text in news.iter().flat_map(|(_, texts)| texts) {
            self.transcript.note_next(text);
        }
        self.repeats.fresh();
        self.unread_result = true;
        self.save();
        self.link.agents.read(news);
        self.look_now(self.here_key());
    }

    /// Stop the background agents. They keep what the model should hear of it.
    fn stop_agents(&mut self, why: &str, within: Duration) {
        self.link.agents.stop_all(why, within);
    }

    /// The next turn reads what came of the command started at `at`: its own
    /// call was answered long ago.
    fn job_ended(&mut self, at: &str, (summary, mut ran): (String, crate::tools::Ran)) {
        self.log_shell(json!({"tool": crate::tools::NAME, "started": at}), &summary, Some(&mut ran));
        let lines = agent::shell_lines(&self.ctx.opts.guard, summary, ran, self.ctx.opts.code.as_mut());
        self.transcript.note_next(format!("The shell command from {at} has ended. {}", lines.join("\n")));
        self.unread_result = true;
        self.save();
    }

    /// The model's answer in a chat is to act on screen, with no screenshot
    /// to act on: it takes the screen. Go to the window it chose (Auto
    /// window), or the one it worked in, or the app you were in, and look
    /// there, unless you're typing or moved to another window. In Displays it
    /// looks at the display as it is.
    fn act_from_chat(&mut self, turn: usize, args: &Value, view: u32) {
        if self.on_displays() {
            if self.sight == Sight::Off {
                self.set_sight(Sight::Working);
            }
            self.run_why = args["note"].as_str().unwrap_or("").into();
            self.run_on_display();
            self.link.log(Kind::Info, "The model takes the screen, looking at the display");
            self.transcript.note("Not run: there was no screenshot. You see the display in your next look.");
            return;
        }
        let step = &args["steps"][0];
        // The window you're in, if it's neither Cube's nor an agent's.
        let front = ax::frontmost_pid().ok().filter(|p| self.own(*p).is_none() && self.link.agents.on_screen().is_none());
        let front = front.and_then(|p| screen::pick_window(p, None, ax::main_window_frame(p))).map(|w| (w.pid, w.id));
        if front.is_some_and(|(pid, id)| pid != UNKNOWN && id != 0) && self.sight == Sight::Off && self.shows_next() {
            // You went there while the model thought: the next check shows it.
            self.link.log(Kind::Info, "The model takes the screen, looking at the window you went to");
            self.transcript.note("Not run: there was no screenshot. You see the window the user is in now in your next look.");
            self.next_check = Instant::now();
            return;
        }
        let quiet = input::user_idle_secs() >= self.cfg.quiet_secs;
        let mut chosen = None;
        if step["action"] == "window" && self.ctx.picks_windows() {
            let win = match self.ctx.open_window(step["text"].as_str().unwrap_or("")) {
                Ok(w) => w,
                Err(why) => {
                    self.link.log(Kind::Error, format!("model’s steps were malformed: {why}"));
                    // No look comes here: another chat, to choose again.
                    self.unread_result = true;
                    return self.refuse(MALFORMED, &format!("ERROR {why}"), view);
                }
            };
            let name = self.ctx.window_name(&win);
            audit(json!({"turn": turn, "model": self.client.model, "window": name, "note": args["note"], "steps": [step]}));
            chosen = Some((win, name));
        } else if front.is_none()
            && let Some(win) = self.place.and_then(|p| screen::window(p.window.1).filter(|w| w.pid == p.window.0))
        {
            let name = self.ctx.window_name(&win);
            chosen = Some((win, name));
        }
        // You're in another window than the one it wants, or busy in it.
        let wants = chosen.as_ref().map(|(w, _)| (w.pid, w.id));
        let away = front.is_some_and(|w| wants != Some(w) && (self.moved_away(w) || wants.is_some() && !quiet));
        if let Some(window) = wants {
            self.place = Some(Place { window, seen: watch::now(), acted: 0 });
        }
        if self.sight == Sight::Off {
            self.set_sight(Sight::Working);
        }
        if away {
            self.left = true;
            let _ = self.skip(
                "Held back the model’s computer call: you’re in another window. Go to the one it works in, or write.",
                "Not run: the user is in another window. You see yours once they go to it.",
            );
            return self.relook();
        }
        self.run_why = args["note"].as_str().unwrap_or("").into();
        let by = Instant::now() + SWITCH_WITHIN;
        match (chosen, self.target.clone()) {
            (Some((win, name)), _) if quiet => {
                self.set_target(win.pid, &ax::app_name(win.pid).unwrap_or_else(|| name.clone()));
                self.target_win = Some(win.id);
                self.work_in((win.pid, win.id), watch::now());
                self.link.log(Kind::Info, format!("The model takes the screen, switching to {name}"));
                self.run = Some(Run::Switch(by));
                if front.is_some() {
                    self.run = Some(Run::Look);
                    self.link.agents.main_acts(&self.run_why);
                    if let Err(why) = self.switch_back(by) {
                        // It looks there once you go to it.
                        self.left = true;
                        self.link.log(Kind::Error, &*why);
                        self.transcript.note(format!("Not done: Cube couldn't bring {name} to the front. You see it once the user goes to it."));
                        return;
                    }
                }
                self.transcript.note(format!("Cube brings {name} to the front, and you see it in your next look. Any other steps were not run."));
            }
            (None, Some((_, app))) if quiet => {
                self.run = Some(if front.is_some() { Run::Look } else { Run::Switch(by) });
                self.link.log(Kind::Info, format!("The model takes the screen, {} {app}", if front.is_some() { "looking at" } else { "switching to" }));
                self.transcript.note(format!("Not run: there was no screenshot. You see {app} in your next look."));
            }
            _ if front.is_some() => {
                self.link.log(Kind::Yield, "Held back the model’s computer call until you pause");
                self.transcript.note("Not run: there was no screenshot, and the user is busy in the front app. Cube looks once they pause.");
                self.relook();
            }
            (chosen, Some((_, app))) => {
                let name = match chosen {
                    Some((win, name)) => {
                        self.set_target(win.pid, &ax::app_name(win.pid).unwrap_or_else(|| name.clone()));
                        self.target_win = Some(win.id);
                        name
                    }
                    None => app,
                };
                self.run = Some(Run::WhenStill(by));
                self.link.log(Kind::Yield, format!("The model takes the screen once you’re still, switching to {name}"));
                self.transcript.note(format!("Not run yet: the user is busy in Cube's window. Cube brings {name} to the front once they pause, or you see it once they go to it. Any other steps were not run."));
            }
            _ => {
                self.link.log(Kind::Yield, "Held back the model’s computer call until you’re back in an app");
                self.transcript.note("Not run: nothing is done on screen while the user is in Cube's window. Cube looks once the user is back in an app.");
            }
        }
    }

    /// No answer came to an approval for `what`: you quit or left, or see `not_approved`.
    fn not_approved(&mut self, what: &str) {
        if self.link.abort.load(Ordering::SeqCst) || self.link.leaving() {
            self.transcript.note(format!("Not done: the user closed this session before approving: {what}."));
        } else {
            not_approved(&mut self.transcript, what);
        }
    }

    /// Wait for your answer to the model's question: the result of its `ask`.
    fn put_question(&mut self, q: &str, expression: Option<String>, view: u32) {
        let since = watch::now();
        self.link.set_state(State::Question(q.into()));
        self.link.shared.lock().next_approval();
        self.link.tell(q, expression);
        if self.notify(Notice::Question) {
            session::notify("Cube has a question", q);
        }
        let (mut paused, mut closed) = (false, None);
        let mut reply = loop {
            if self.link.pause.is_on() {
                paused = true;
                break None;
            }
            if self.link.leaving() {
                closed = Some("Not answered: the user closed this session.");
                break None;
            }
            if watch::esc_since(since) {
                break Some(String::new());
            }
            match self.link.rx.recv_timeout(Duration::from_millis(50)) {
                Ok(Cmd::Reply(line, images)) => break Some(self.reply_text(&line, images)),
                Ok(Cmd::Quit) => {
                    self.quit = true;
                    closed = Some("Not answered: the user closed Cube.");
                    break None;
                }
                Ok(c) => self.link.deferred.lock().unwrap().push(c),
                Err(RecvTimeoutError::Timeout) if !self.link.shared.lock().input_closed || self.link.apps_connected() => overlay::pump(0.01),
                Err(_) => break None,
            }
        };
        self.link.set_state(State::Watching);
        self.link.shared.lock().next_approval();
        // No reply is taken from here on. One that was, as the question closed
        // or after the first, counts as well.
        while let Ok(c) = self.link.rx.try_recv() {
            match c {
                Cmd::Reply(line, images) => {
                    let line = self.reply_text(&line, images);
                    reply = Some(reply.into_iter().chain([line]).filter(|l| !l.is_empty()).collect::<Vec<_>>().join("\n"));
                }
                c => self.link.deferred.lock().unwrap().push(c),
            }
        }
        if let Some(why) = closed {
            match reply.filter(|a| !a.is_empty()) {
                Some(a) => {
                    let (told, attached) = self.answered_with(&a);
                    self.transcript.note_user(told);
                    // On the way to another session, the log may already be that one's.
                    if !self.link.leaving() {
                        self.link.log(Kind::User, a);
                        self.log_attached(attached);
                    }
                }
                None => self.transcript.note(why),
            }
            return;
        }
        match reply {
            None if paused => self.transcript.note("Not answered: the user paused Cube."),
            None => self.transcript.note(agent::NO_ANSWER),
            Some(a) if a.is_empty() => self.transcript.note_user("The user dismissed the question."),
            Some(a) => {
                // A watch stays with its window.
                if self.sight == Sight::Off {
                    self.settle_in();
                    self.show_next = true;
                }
                let (told, attached) = self.answered_with(&a);
                self.transcript.note_user(told);
                self.link.log(Kind::User, a);
                self.log_attached(attached);
                self.dead.clear();
                self.repeats.clear();
            }
        }
        if paused {
            self.sync_pause();
        }
        self.unread_result |= self.sight == Sight::Off;
        self.look_now(view);
    }

    /// A reply as the conversation has it, with its images in the session.
    fn reply_text(&mut self, line: &str, images: Vec<Pasted>) -> String {
        let line = self.link.store(|s| s.add_images(line.trim(), images));
        let line = self.mark_images(&line);
        self.answered.extend(images::mentioned(&line));
        line
    }

    /// Cube's terminal has focus: what Cube shows there is in view. (A
    /// connected app says what it shows instead.)
    fn cube_in_front(&self) -> bool {
        let f = ax::frontmost_pid().ok();
        f.is_some() && f == self.home
    }

    /// Notify about this: on in Settings, Cube isn't in front, and no
    /// connected app shows it.
    fn notify(&self, n: Notice) -> bool {
        self.cfg.notify && !self.cube_in_front() && !self.link.shown_by_app(n)
    }

    /// Rules that can't be used are said, not left out silently.
    fn report_rules(&self) {
        for e in &self.ctx.opts.guard.errors {
            self.link.log_status(Kind::Error, format!("Security rule not in use: {e}"));
        }
    }

    /// Settings of the shell's that couldn't be read.
    fn report_access(&mut self) {
        for note in self.cfg.shell_access.notes.iter().chain(&self.cfg.shell_also.notes) {
            self.link.log_status(Kind::Error, format!("Shell access: {note}"));
        }
    }

    /// Auto window needs a desktop that lets programs raise windows.
    fn report_scope(&self) {
        if self.cfg.scope == Scope::Auto && !ax::raises_windows() {
            self.link.log_status(Kind::Error, "This desktop doesn’t let Cube bring windows to the front: Auto window works like Active window here");
        }
    }

    /// Cube itself, its terminal and its apps: never captured or acted on.
    fn own_pids(&self) -> Vec<i32> {
        let mut v = agent::own_pids(self.home);
        v.extend(self.link.app_pids());
        v
    }

    /// Run a planned batch: wait for a quiet moment,
    /// make sure the plan still fits the screen, then act; your input
    /// drops the rest.
    fn act(&mut self, turn: usize, args: &Value, read: &Observation, planned: &Frame, view: u32, started: Instant) -> Result<(), String> {
        let marks = &read.marks;
        let plan = Plan::new(args, marks, &self.ctx);
        let steps = plan.summary.join(" → ");
        if let Some(why) = &plan.invalid {
            audit(json!({"turn": turn, "model": self.client.model, "steps": args["steps"], "invalid": why}));
            self.link.log(Kind::Error, format!("model’s steps were malformed: {why}"));
            self.refuse(MALFORMED, why, view);
            return Ok(());
        }
        let did = plan.did(marks, planned);
        if let Some(n) = self.repeats.too_often(self.ctx.win.id, &did, Instant::now()) {
            audit(json!({"turn": turn, "model": self.client.model, "steps": plan.steps, "repeated": n}));
            self.link.log(Kind::Yield, format!("Skipped {steps} (done {n} times already)"));
            self.refuse(LOOPING, &agent::looped(n), view);
            return Ok(());
        }
        self.refused = None;
        let window = self.ctx.win.id;
        audit(json!({
            "turn": turn, "said": self.said().into_iter().map(|(_, t)| t).collect::<Vec<_>>(), "model": self.client.model,
            "window": self.ctx.win.title, "note": args["note"], "steps": plan.steps,
        }));
        self.link.agents.main_acts(args["note"].as_str().unwrap_or(""));
        // Another Cube's clicks would land among these. First, as they count
        // as yours in the wait for a quiet moment.
        let acting = Acting::take(&Who::Main, args["note"].as_str().unwrap_or(""), || !self.link.pause.is_on() && !self.link.wrote() && !self.link.abort.load(Ordering::SeqCst));
        if let Err(who) = &acting
            && !self.link.pause.is_on()
            && !self.link.wrote()
        {
            self.relook_view(view);
            return self.skip(format!("Skipped {steps} ({who})"), format!("Not done: {who}. Look again."));
        }
        match self.wait_for_quiet(Duration::from_secs(10)) {
            Ok(()) => {}
            Err(None) => {
                self.transcript.note(PAUSED_BEFORE);
                return Ok(());
            }
            Err(Some(why)) => {
                // Moving the mouse changes no pixels: without this, no look would come.
                self.relook_view(view);
                return self.skip(format!("Skipped {steps} ({why})"), format!("Not done: {why}. Look again."));
            }
        }
        // You wrote while the plan was made or waited: it is from before that.
        if !self.inbox.is_empty() {
            self.follow_up = true;
            return self.skip(format!("Skipped {steps} (you wrote meanwhile)"), WROTE_BEFORE);
        }
        // Re-check holds and the window before spending another capture.
        let planned_view = seen_view(&self.ctx);
        if let Err(why) = self.follow_front() {
            self.transcript.note(format!("Not done: {why}."));
            self.hold(Some(why));
            return Ok(());
        }
        if seen_view(&self.ctx) != planned_view || planned.zoom.is_some() != self.ctx.zoomed() {
            return self.skip("Skipped the plan after the capture target changed", "Not done: the view changed before acting. Look again.");
        }
        let baseline = self.watches.get(&view_key(self.ctx.display.as_ref())).and_then(|w| w.looked.clone());
        let fresh = self.ctx.recheck(planned, baseline.as_ref())?;
        if let Some(why) = fresh.stale() {
            return self.skip(format!("Skipped the plan after {why}"), "Not done: the screen changed before acting. Look again.");
        }
        // The look and that capture, no input between: a sample of what
        // moves by itself for the batch's checks too.
        let (mut frame, sample) = (fresh.frame, Some((planned.clone(), fresh.before)));
        self.link.set_state(State::Acting);
        self.link.shared.lock().action_batches += 1;
        let mut acted = false;
        let mut acting = || {
            self.link.log(Kind::Act, format!("{steps}  (acted after {} ms)", started.elapsed().as_millis()));
            acted = true;
        };
        let mut quiet_since = watch::now();
        let since = Instant::now();
        self.work_in((self.ctx.pid, self.ctx.win.id), quiet_since);
        let mut log = vec![];
        let front_pid = self.ctx.pid;
        let link = self.link;
        let seen = agent::Seen { frame: planned.clone(), sample, focus: read.focus.clone() };
        let end = agent::run_batch(&mut self.ctx, turn, &plan, marks, &seen, &mut frame, &mut self.dead, &mut log, &mut quiet_since, OnInput::Abort { paused: &link.pause.on, also: &|| link.wrote().then_some(agent::Interruption::Message) }, &mut acting);
        link.agents.main_acted();
        let (took, picture) = (since.elapsed(), frame.digest());
        // Named before you get your app back below: then it's another view.
        let ended_on = Some(BatchFrame { view: seen_view(&self.ctx), frame, at: Instant::now(), since: watch::now() });
        if !matches!(end, Ok(BatchEnd::Finished(_))) {
            self.ctx.drop_settled();
        }
        if !acted {
            self.link.log(Kind::Act, steps);
        }
        if let Some(g) = self.ctx.ghost.as_mut() {
            g.hide();
        }
        // Auto window: the model chose this window, and Cube stays in it. Your
        // input during the batch still counts as a move, if you made one.
        let brought = std::mem::take(&mut self.ctx.brought);
        if brought {
            self.new_view(&ax::app_name(self.ctx.pid).unwrap_or_default());
            self.work_in((self.ctx.pid, self.ctx.win.id), quiet_since);
        }
        // Displays: a click into another app's window brought that app forward.
        // The model stays there, or its next keys would go to the one before.
        if !brought && self.ctx.pid != front_pid {
            self.new_view(&ax::app_name(self.ctx.pid).unwrap_or_default());
        }
        for l in log {
            let shown = l.split_once(' ').map(|(_, r)| r).unwrap_or(&l).trim().to_string();
            self.link.log(Kind::Step, shown);
            self.transcript.note(l);
        }
        // Look at the result.
        self.relook_view(view_key(self.ctx.display.as_ref()));
        match end? {
            BatchEnd::Interrupted(why) => {
                self.link.log(Kind::Yield, format!("Stopped desktop actions: {why}"));
                audit(json!({"turn": turn, "interrupted": why.to_string()}));
                // What you wrote is read at once, not after the time between looks.
                self.follow_up = why == agent::Interruption::Message;
                if why == agent::Interruption::Escape {
                    self.link.pause.set(true, "Esc during desktop actions");
                }
                self.sync_pause();
            }
            // At once, not at the check planned before the model call. With
            // nothing to show for it, a slow app gets the usual time to react.
            BatchEnd::Finished(changed) => {
                if changed {
                    self.repeats.ran(window, did, Instant::now());
                }
                if !plan.steps.iter().all(|st| st["action"] == "wait") {
                    self.circles("computer", args, picture, took);
                }
                self.follow_up = changed;
                self.after_batch = Some((changed, ended_on));
                self.since_batch = Some(SinceBatch { at: Instant::now(), why: if changed { vec![] } else { vec!["the batch changed nothing"] } });
                if changed {
                    self.next_check = Instant::now();
                }
            }
            BatchEnd::Stop => {}
        }
        Ok(())
    }

    /// Wait until you're back in the app the plan is for and still for a
    /// moment, or you wrote (`inbox`). Err: why the plan is dropped (None:
    /// paused or quitting meanwhile).
    fn wait_for_quiet(&mut self, patience: Duration) -> Result<(), Option<&'static str>> {
        let pid = self.ctx.pid;
        let app = ax::app_name(pid).unwrap_or_default();
        let t = Instant::now();
        loop {
            self.handle_cmds();
            if self.sync_pause() || self.quit {
                return Err(None);
            }
            // What you wrote is read now: it drops the plan, so there is
            // nothing left to wait for.
            if !self.inbox.is_empty() {
                return Ok(());
            }
            let back = ax::frontmost_pid().ok() == Some(pid);
            if back && input::user_idle_secs() >= self.cfg.quiet_secs {
                return Ok(());
            }
            if t.elapsed() > patience {
                return Err(Some(if back { "timed out waiting for idle input" } else { "timed out waiting for the target app" }));
            }
            self.link.set_state(if back { State::Yielding(IfBusy::DropsSteps) } else { State::WaitingForApp(app.clone()) });
            overlay::pump(0.1);
        }
    }
}

/// Audit a shell call, and what the activity log shows of it (`Engine::log_shell`).
pub(crate) fn shell_log(entry: Value, summary: &str, mut ran: Option<&mut crate::tools::Ran>) -> Vec<Entry> {
    let command = ran.as_mut().and_then(|r| r.command.take());
    let files = agent::audit_shell(entry, ran);
    // The tag says it was the shell.
    let shown = summary.strip_prefix("Shell ").unwrap_or(summary);
    let mut out = vec![Entry { more: command, ..Entry::new(clock(), Kind::Shell, shown) }];
    out.extend(files.into_iter().flat_map(files_log));
    out
}

/// The same for a call of the edit tool: what it changed, or why nothing. Its
/// `entry` has the path and not the texts: those are in the diff.
pub(crate) fn edit_log(mut entry: Value, edited: &mut crate::edit::Edited) -> Vec<Entry> {
    let files = edited.files.take();
    if let Some(f) = &files {
        entry["files"] = f.log.clone();
    }
    agent::audit(entry);
    match files {
        Some(f) => files_log(f),
        None => vec![Entry::new(clock(), Kind::Shell, secrets::scrub(&edited.summary, true).0)],
    }
}

fn files_log(files: crate::files::Files) -> Vec<Entry> {
    let clean = |s: String| secrets::scrub(&s, true).0;
    let shown = [(Kind::Edit, files.edits, files.diff.map(Arc::new)), (Kind::Files, files.rest, None)];
    shown.into_iter().filter_map(|(kind, shown, diff)| shown.map(|s| Entry { more: s.list.map(clean), diff, ..Entry::new(clock(), kind, clean(s.line)) })).collect()
}

/// Add `entry` to the audit log, marked as always-on mode's.
fn audit(entry: Value) {
    let mut line = json!({"ts": agent::now_secs(), "mode": "ambient"});
    if let (Some(line), Value::Object(entry)) = (line.as_object_mut(), entry) {
        line.extend(entry);
    }
    agent::audit(line);
}

/// When a batch ended, and what kept the look at its result waiting since.
struct SinceBatch {
    at: Instant,
    why: Vec<&'static str>,
}

/// The capture a batch ended on, of which app, window and display, and when.
struct BatchFrame {
    frame: Frame,
    view: (i32, u32, Option<u32>),
    at: Instant,
    /// The same moment on the input watch's clock.
    since: u64,
}

fn seen_view(ctx: &Ctx) -> (i32, u32, Option<u32>) {
    (ctx.pid, ctx.win.id, ctx.display.as_ref().map(|d| d.id))
}

/// The model's call didn't run because you paused.
const PAUSED_BEFORE: &str = "Not done: the user paused Cube before this ran. Look again after they resume.";

/// The model's call didn't run because you quit, or went to another session.
const CLOSED_BEFORE: &str = "Not done: the user closed this session before this ran.";

/// The model's call didn't run because you wrote after it was asked.
const WROTE_BEFORE: &str = "Not done: the user wrote before this ran. Read their message first.";

/// No answer came to an approval for `what`.
pub(crate) fn not_approved(transcript: &mut Transcript, what: &str) {
    transcript.note(format!("Not done: the approval request got no answer in {} s: {what}. The user didn't decline and may be away.", APPROVAL_TIMEOUT.as_secs()));
}

/// Why `request` has no answer: pausing closes it, too.
pub(crate) fn no_answer(pause: &Pause, request: &str) -> String {
    format!("{request} {}", if pause.is_on() { "was closed as the user paused Cube" } else { "got no answer" })
}

/// A look: anything new from the user (first), the time, a wake that came
/// due and what is in front; then the listing and the screenshot.
fn look_of(said: &[(String, String)], woke: Option<&str>, window: &str, listing: &str, caption: &str, frame: &Frame, jpeg: Vec<u8>) -> Look {
    Look {
        zoomed: frame.zoom.is_some(),
        number: None,
        preface: from_user(said),
        text: format!("Now {}.{} In front: {window}", clock(), woke.map(|w| format!(" {w}.")).unwrap_or_default()),
        detail: listing.into(),
        caption: caption.into(),
        jpeg: Some(jpeg),
        images: vec![],
        id: agent::look_id(),
    }
}

/// The turn after a shell command that left the view as it was.
fn same_look_of(others: &str) -> Look {
    Look {
        text: format!("Now {}. The screen hasn't changed so far since your last screenshot: it and its ids still hold. Go on from the result above.", clock()),
        detail: others.into(),
        id: agent::look_id(),
        ..Look::default()
    }
}

/// A chat: what the user said, if anything (else it is for a command's
/// result), why there is no screenshot (`why`), what the tools in `on` can do
/// now, and in Auto window the apps whose `windows` the model can go to.
fn chat_look(said: &[(String, String)], woke: Option<&str>, why: &str, on: &[&str], windows: Option<&str>) -> Look {
    let works = if on.contains(&crate::tools::NAME) { format!(" `{}` works now.", crate::tools::NAME) } else { String::new() };
    let then = if !said.is_empty() {
        "Answer now if the message calls for it."
    } else if woke.is_some() {
        "Do now what needs no screenshot."
    } else {
        "Go on from the result above."
    };
    let woke = woke.map(|w| format!(" {w}.")).unwrap_or_default();
    let desktop = if why.starts_with(LENT) && on.contains(&"computer") {
        " Call computer if you need it yourself: you take it from the agent after its batch, and see the screen on your next look."
    } else if why == AWAY && on.contains(&"computer") {
        " You see your window again once the user is back in it or writes."
    } else if windows.is_some() {
        " Only if the task needs the screen, call computer: a window step goes to a listed window, others wait until you see it on your next look."
    } else if on.contains(&"computer") {
        " Only if the task needs the screen, call computer: you see it on your next look, and steps wait until then."
    } else {
        ""
    };
    Look {
        preface: from_user(said),
        text: format!("Now {}.{woke} {why}: no screenshot.{desktop}{works} {then}", clock()),
        detail: windows.map(|w| format!("Open windows: {w}")).unwrap_or_default(),
        id: agent::look_id(),
        ..Default::default()
    }
}

/// Added to a chat while the next window you go to will be shown (`Engine::shows_next`).
const SHOWN_NEXT: &str = " The next window the user goes to is shown to you as soon as they do. If the message is about something you can't see, like “these files”, don't guess what it is or search for it: call computer to see the window they are in or were last in, or wait for the next one.";

/// Added to the look that comes because you went to a window (`Sight::Shown`).
fn shown_note(on: &[&str]) -> String {
    let done = if on.contains(&"idle") { "call idle with watch false" } else { "say so in a few words" };
    format!(" The user went to this window after writing, so it is shown to you once. If what they asked is about it, go on with that now. If it isn't, or it is already done, {done}.")
}

/// The turn after a shell command while the user is busy in an app: what they
/// do there is not shown.
fn busy_look(on: &[&str]) -> Look {
    let works = if on.contains(&crate::tools::NAME) { format!(" `{}` works now.", crate::tools::NAME) } else { String::new() };
    let desktop = if on.contains(&"computer") { " Desktop actions must wait until they pause, and earlier ids no longer hold." } else { "" };
    Look {
        text: format!("Now {}. The user is busy in the front app: no screenshot.{desktop}{works} Go on from the result above.", clock()),
        id: agent::look_id(),
        ..Look::default()
    }
}

/// What the user said since the last look, for the top of the next.
fn from_user(said: &[(String, String)]) -> String {
    if said.is_empty() {
        return String::new();
    }
    format!("FROM THE USER (new):\n{}", said.iter().map(|(at, m)| format!("[{at}] {m}")).collect::<Vec<_>>().join("\n"))
}

/// The message in what the model wrote when asked for your next one: its
/// first line, without quotes around it. None if it isn't one to offer: far
/// too long, or a command for Cube itself.
fn suggestion(written: &str) -> Option<String> {
    const LONGEST: usize = 160;
    let line = written.lines().map(str::trim).find(|l| !l.is_empty())?;
    let quoted = [('"', '"'), ('“', '”'), ('\'', '\''), ('`', '`')].iter().find_map(|&(a, b)| line.strip_prefix(a)?.strip_suffix(b));
    let text: String = quoted.unwrap_or(line).trim().chars().filter(|c| !c.is_control()).collect();
    (!text.is_empty() && !text.starts_with('/') && text.chars().count() <= LONGEST).then_some(text)
}

/// `n` as you read it: 340, 12k.
fn thousands(n: u64) -> String {
    if n < 1_000 { n.to_string() } else { format!("{}k", (n + 500) / 1_000) }
}

/// The clock time `at` of something the user said, with the date of the look
/// that read it (its id is its time) if it has none.
fn dated(look: u64, at: &str) -> String {
    if at.contains(' ') { at.into() } else { format!("{} {at}", clock::date(look)) }
}

/// Move what the user said in looks dropped from the conversation to
/// `earlier`, with the date and keeping the newest
/// `USER_KEPT` there. True if any moved.
fn keep_earlier(earlier: &mut Vec<(String, String)>, heard: &mut Vec<(u128, String, String)>, gone: &[Look]) -> bool {
    let before = heard.len();
    heard.retain(|(id, at, m)| {
        let dropped = gone.iter().any(|l| l.id == *id);
        if dropped {
            earlier.push((dated(*id as u64, at), m.clone()));
        }
        !dropped
    });
    earlier.drain(..earlier.len().saturating_sub(USER_KEPT));
    heard.len() != before
}

/// The conversation's head: what the user said in looks it no longer has.
fn head(earlier: &[(String, String)]) -> String {
    if earlier.is_empty() {
        return String::new();
    }
    let lines: Vec<String> = earlier.iter().map(|(at, m)| format!("[{at}] {m}")).collect();
    format!("Earlier, the user said:\n{}", lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::tests::{painted, plain};
    use crate::fake::{self, Answer, Fake, Temp};

    fn linked() -> (Handle, Link) {
        let (h, rx) = channel();
        let link = Link::without_gesture(&h, rx);
        (h, link)
    }

    /// A Cube on `root` as it starts, with an engine that makes no model calls.
    fn started(root: &std::path::Path, session: Session) -> (Handle, Link) {
        started_with(&no_model(), root, session, true)
    }

    fn started_with(cfg: &Config, root: &std::path::Path, session: Session, paused: bool) -> (Handle, Link) {
        let (h, link) = linked();
        link.open(cfg, &Start { paused, session, root: root.into() });
        (h, link)
    }

    /// Lacks only a key: the endpoint has a usual model.
    fn no_model() -> Config {
        Config { endpoint: cube_llm::route::OLD_DEFAULT_ENDPOINT.into(), settings_only: true, ..Config::default() }
    }

    fn engine(link: &Link) -> Engine<'_> {
        engine_with(no_model(), link)
    }

    fn engine_with(cfg: Config, link: &Link) -> Engine<'_> {
        let client = link.client(&cfg);
        let mut e = Engine::new(cfg, link, client, None);
        let parked = link.parked.lock().unwrap().take().unwrap();
        e.install(parked);
        e
    }

    /// A Cube on a folder of its own: the folder, its handle, link and engine.
    macro_rules! cube {
        ($root:ident, $h:ident, $link:ident, $e:ident, $name:literal, $session:ident) => {
            let $root = Temp::new(concat!("ambient-", $name));
            cube!($root, $h, $link, $e, $session);
        };
        ($root:ident, $h:ident, $link:ident, $e:ident, $session:ident) => {
            #[allow(unused_variables)]
            let ($h, $link) = started(&$root, Session::$session);
            #[allow(unused_mut)]
            let mut $e = engine(&$link);
        };
    }

    /// That Cube is gone, and the next one goes on with its session.
    macro_rules! reopen {
        ($root:ident, $h:ident, $link:ident, $e:ident) => {
            drop($e);
            drop(($h, $link));
            cube!($root, $h, $link, $e, Last);
        };
    }

    /// A command that runs until it is stopped.
    fn until_halted() -> (String, Job) {
        let halted = |halt: &dyn Fn() -> bool| {
            while !halt() {
                std::thread::sleep(Duration::from_millis(5));
            }
            panic!("expected in this test")
        };
        (clock(), Job::start(halted, || false))
    }

    /// The engine takes in what was just sent.
    fn takes<T>(e: &mut Engine, sent: Result<T, String>) {
        sent.unwrap();
        e.handle_cmds();
    }

    /// The model reads what was said, and calls `name`; nothing runs yet.
    fn reads(e: &mut Engine, name: &str) {
        let said = e.unread();
        let mut look = chat_look(&said, None, TERMINAL_IN_FRONT, &["computer", crate::tools::NAME], None);
        let attached = e.bring(&mut look, &said);
        e.log_attached(attached);
        e.inbox.clear();
        e.heard.extend(said.into_iter().map(|(at, m)| (look.id, at, m)));
        let mut call = said_call(name);
        call.message = json!({"role":"assistant","tool_calls":[{"id":"","type":"function","function":{"name":name,"arguments":"{}"}}]});
        e.transcript.push(&e.client, look, &call);
        e.publish_said();
        e.save();
    }

    fn said_call(name: &str) -> cube_llm::ToolCall {
        said(name, json!({}), "")
    }

    fn texts(h: &Handle) -> Vec<String> {
        h.shared.lock().log().iter().map(|e| e.text.clone()).collect()
    }

    fn request(e: &Engine) -> String {
        serde_json::to_string(&e.transcript.messages(&e.client, "sys", &Look::default())).unwrap()
    }

    /// A reply counts if it was taken before the question closed. After that it
    /// is turned down, and what you type is for the session you go to.
    #[test]
    fn a_reply_as_the_session_is_left_is_not_lost() {
        cube!(root, h, link, e, "reply-leaving", Last);
        link.pause.set(false, "test");
        takes(&mut e, h.say("one"));
        reads(&mut e, "ask");
        link.set_state(State::Question("Which file?".into()));
        h.reply("the blue one").unwrap();
        h.new_session().unwrap();
        assert!(!h.question_open() && h.reply("too late").is_err());
        h.input("for the new one").unwrap();
        e.put_question("Which file?", None, 0);
        assert!(!h.question_open() && request(&e).contains("the blue one"));
        e.handle_cmds();
        assert_eq!(e.unread().iter().map(|m| m.1.as_str()).collect::<Vec<_>>(), ["for the new one"]);
        assert!(!request(&e).contains("the blue one") && !texts(&h).iter().any(|t| t.contains("the blue one")));
        // Two before Cube reads the first, and one as you pause.
        takes(&mut e, h.say("two"));
        reads(&mut e, "ask");
        link.set_state(State::Question("Which file?".into()));
        for part in ["the red", "", "one"] {
            h.reply(part).unwrap();
        }
        link.pause.set(true, "test");
        e.put_question("Which file?", None, 0);
        assert!(request(&e).contains("the red\\none"), "{}", request(&e));
    }

    /// Out of credits: Cube waits with everything as it was, shows what the
    /// provider said and when it tries again, and goes on once it answers.
    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn a_provider_that_refuses_puts_cube_on_hold() {
        cube!(root, h, link, e, "refused", Last);
        let up = Arc::new(AtomicBool::new(false));
        let serves = up.clone();
        let fake = Fake::new(move |_| if serves.load(Ordering::SeqCst) { Answer::Words("Hi.") } else { Answer::Refused(402) });
        e.apply(fake.config("m"));
        takes(&mut e, h.say("hello"));
        e.chat(TERMINAL_IN_FRONT).unwrap();
        assert_eq!((e.inbox.len(), e.failed_looks, e.transcript.is_empty()), (1, 0, true), "only the call without an answer is gone");
        let why = e.follow_front().unwrap_err();
        assert!(why.contains("HTTP 402") && why.contains("refused for a test") && why.contains("credits"), "{why}");
        e.hold(Some(why.clone()));
        let shown = || h.shared.lock().state.clone();
        assert!(matches!(shown(), State::HeldUntil { why: w, until } if w == why && until.contains(" Next try at ")), "{:?}", shown());
        let calls = fake.asked().len();
        e.chat(TERMINAL_IN_FRONT).unwrap();
        assert_eq!(fake.asked().len(), calls, "nothing goes out before its time");
        // Writing tries at once. It still doesn't answer, then it does.
        takes(&mut e, h.say("are you there?"));
        assert!(link.holds.waits(&e.client, Instant::now()).is_none());
        e.chat(TERMINAL_IN_FRONT).unwrap();
        assert!(link.holds.waits(&e.client, Instant::now()).is_some() && e.inbox.len() == 2);
        up.store(true, Ordering::SeqCst);
        link.pause.set(true, "test");
        e.sync_pause();
        link.pause.set(false, "test");
        e.sync_pause();
        e.chat(TERMINAL_IN_FRONT).unwrap();
        assert!(!link.holds.on(&e.client) && e.inbox.is_empty());
        assert_eq!(texts(&h).last().unwrap(), "Hi.");
        let asked = fake::told(fake.asked().last().unwrap());
        assert_eq!((asked.matches("hello").count(), asked.matches("are you there?").count()), (1, 1));
    }

    /// A reasoning effort the model refuses: Cube goes on with a lower one and
    /// says so, once.
    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn a_lowered_effort_is_in_the_log() {
        cube!(root, h, link, e, "effort", Last);
        let fake = Fake::new(|r| if r["reasoning_effort"] == "high" { Answer::Words("Hi.") } else { Answer::Unsupported("reasoning_effort 'xhigh' is not supported") });
        let mut cfg = fake.config("m");
        cfg.set_options(Role::Cube, cube_llm::options::Options { reasoning: Some("xhigh".into()), ..Default::default() });
        e.apply(cfg);
        for _ in 0..2 {
            takes(&mut e, h.say("hello"));
            e.chat(TERMINAL_IN_FRONT).unwrap();
        }
        assert_eq!(fake.asked().len(), 3);
        let log = h.shared.lock();
        let told = log.log().iter().filter(|e| e.kind == Kind::Info && e.text == "m doesn’t take the reasoning effort “xhigh”, so Cube uses “high”").count();
        assert_eq!(told, 1);
    }

    /// Whether a request is an agent's, and its or the main agent's turn, from 0.
    fn asker(request: &Value) -> (bool, usize) {
        (fake::told(request).contains("a background agent of Cube"), fake::turn(request))
    }

    fn done(look: usize) -> Answer {
        Answer::Call("done", json!({"success": true, "summary": "found 42", "evidence": [{"look": look, "shows": "42"}]}))
    }

    /// What `name` does, as frontends show it.
    fn doing(h: &Handle, name: &str) -> subagent::Doing {
        h.shared.lock().agents.iter().find(|a| a.name == name).unwrap().doing.clone()
    }

    /// The prompt cache holds only for what was sent before, so a summary
    /// repeats it, also right after a tool was turned off.
    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn a_summary_sends_what_the_look_before_it_sent() {
        cube!(root, h, link, e, "same-request", Last);
        let fake = Fake::new(|r| if fake::told(r).contains("Cube is shortening this conversation") { Answer::Words("The user said hi.") } else { Answer::Words("Hi.") });
        link.pause.set(false, "test");
        let mut cfg = fake.with_agents();
        e.apply(cfg.clone());
        for said in ["one", "two"] {
            takes(&mut e, h.say(said));
            e.chat(TERMINAL_IN_FRONT).unwrap();
        }
        cfg.set_tool(crate::tools::NAME, false);
        e.apply(cfg.clone());
        takes(&mut e, h.compact(None));
        assert_eq!(e.transcript.looks().count(), 1, "{:?}", texts(&h));
        takes(&mut e, h.say("three"));
        e.chat(TERMINAL_IN_FRONT).unwrap();
        // A new model has read nothing yet: as the settings are.
        cfg.set_tool(crate::tools::NAME, true);
        cfg.set_model(Role::Cube, "n");
        e.apply(cfg);
        takes(&mut e, h.compact(None));
        let mut asked = fake.asked();
        assert_eq!(asked.len(), 5);
        let messages: Vec<Value> = asked.iter_mut().map(|r| r["messages"].take()).collect();
        assert_eq!(asked[2], asked[1]);
        assert!(asked[3] != asked[1] && asked[4]["model"] == "n" && asked[4]["tools"] == asked[1]["tools"]);
        // What it reads is what was sent, cache marks aside, then what it is asked.
        let plain = |m: &Value| m.to_string().replace(r#","cache_control":{"ttl":"1h","type":"ephemeral"}"#, "").replace(r#""cache_control":{"ttl":"1h","type":"ephemeral"},"#, "");
        let (look, summary) = (messages[1].as_array().unwrap(), messages[2].as_array().unwrap());
        assert!(summary.len() > 2);
        for (was, is) in look.iter().zip(&summary[..summary.len() - 1]) {
            assert_eq!(plain(is), plain(was));
        }
    }

    /// The main agent hands off a task, goes on, and hears of the result by
    /// itself, also once Cube left the turn to you.
    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn an_agents_result_wakes_cube() {
        cube!(root, h, link, e, "agents", Last);
        let ready = Arc::new(AtomicBool::new(false));
        let answers = ready.clone();
        let fake = Fake::new(move |r| match asker(r) {
            (true, _) => {
                while !answers.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(5));
                }
                done(1)
            }
            (false, 0) => Answer::Call("start_agent", json!({"name": "look-up", "task": "find the number"})),
            (false, 1) => Answer::Words("On it."),
            _ => Answer::Words("It is 42."),
        });
        link.pause.set(false, "test");
        e.apply(fake.with_agents());
        takes(&mut e, h.say("which number is it?"));
        e.chat(TERMINAL_IN_FRONT).unwrap();
        assert!(e.unread_result, "it goes on at once");
        e.collect_agents();
        e.chat(TERMINAL_IN_FRONT).unwrap();
        assert!(!e.unread_result && texts(&h).last().unwrap() == "On it.");
        let asked = fake.asked();
        let mine = asked.iter().rfind(|r| !asker(r).0).map(fake::told).unwrap();
        assert!(mine.contains("Agents at work: look-up (thinking, turn 1)."), "{mine}");
        e.unread_result = false;
        ready.store(true, Ordering::SeqCst);
        fake::until("the result", || !link.agents.unread().is_empty());
        e.collect_agents();
        assert!(e.unread_result && link.agents.unread().is_empty() && link.agents.unfinished().is_none());
        e.chat(TERMINAL_IN_FRONT).unwrap();
        let told = fake::told(fake.asked().last().unwrap());
        assert!(told.contains("AGENT look-up finished (") && told.contains("found 42") && told.contains("Agents that ended: look-up (finished)."), "{told}");
        assert_eq!(texts(&h).last().unwrap(), "It is 42.");
        assert_eq!(told.matches("FROM THE USER (new):").count(), 1, "only what you wrote is yours");
        e.stop_agents("over", LEAVING);
    }

    /// A Cube whose model answers what the user says with these calls, then in
    /// words, and the folder its commands may write to.
    macro_rules! calls {
        ($root:ident, $h:ident, $link:ident, $e:ident, $fake:ident, $work:ident, $name:literal, $answer:expr) => {
            cube!($root, $h, $link, $e, $name, New);
            $link.pause.set(false, "test");
            let $work = $e.work.clone();
            std::fs::create_dir_all(&$work).unwrap();
            let make = $answer;
            let (first, folder) = (std::sync::Mutex::new(true), $work.clone());
            let $fake = Fake::new(move |_| if std::mem::take(&mut *first.lock().unwrap()) { make(&folder) } else { Answer::Words("ok") });
            $e.apply($fake.with_agents());
            takes(&mut $e, $h.say("go"));
        };
    }

    fn creates(path: PathBuf) -> (&'static str, Value) {
        (EDIT, json!({"path": path, "content": "1\n"}))
    }

    fn changes(path: PathBuf, old: &str) -> (&'static str, Value) {
        (EDIT, json!({"path": path, "edits": [{"old": old, "new": "2"}]}))
    }

    /// The results the model reads in its next turn.
    fn results(e: &mut Engine, fake: &Fake) -> Vec<String> {
        e.chat(TERMINAL_IN_FRONT).unwrap();
        fake::results(fake.asked().last().unwrap())
    }

    /// One request for all of them, each with its own result. One that fails
    /// doesn't keep the rest from running.
    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn calls_of_one_reply_run_in_order() {
        let make = |w: &PathBuf| Answer::Calls(vec![creates(w.join("a")), changes(w.join("a"), "1"), (crate::tools::VIEW, json!({"path": w.join("a")})), creates(w.join("b")), changes(w.join("b"), "none"), changes(w.join("b"), "1"), ("idle", json!({"note": ""}))]);
        calls!(root, h, link, e, fake, work, "several", make);
        e.chat(TERMINAL_IN_FRONT).unwrap();
        assert_eq!((fake.asked().len(), e.unread_result), (1, true));
        assert_eq!(std::fs::read_to_string(work.join("a")).unwrap(), "2\n");
        assert_eq!(std::fs::read_to_string(work.join("b")).unwrap(), "2\n");
        assert!((h.shared.lock().spent_total - 0.01).abs() < 1e-9, "one reply, paid once");
        assert!(!texts(&h).iter().any(|t| t.contains("Not run from")), "{:?}", texts(&h));
        let r = results(&mut e, &fake);
        assert!(r[0].contains("created, 1 line") && r[1].contains("changed at line 1") && r[2].contains("a"), "{r:?}");
        assert!(r[3].contains("created") && r[4].contains("isn't in the file") && r[5].contains("changed at line 1") && r[6].contains("only on its own"), "{r:?}");
    }

    /// Calls that can't run at all count once for a reply: the model hears of
    /// them only after it, and Cube doesn't give up on it before.
    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn refused_calls_count_once_for_a_reply() {
        let nothing = || ("ask", json!({"question": ""}));
        calls!(root, h, link, e, fake, work, "several-refused", move |w: &PathBuf| Answer::Calls((0..REFUSALS + 1).map(|_| nothing()).chain([creates(w.join("a"))]).collect()));
        e.chat(TERMINAL_IN_FRONT).unwrap();
        assert!(work.join("a").exists() && e.unread_result);
        let r = results(&mut e, &fake);
        assert!(r[..REFUSALS as usize + 1].iter().all(|r| r.contains("needs a nonempty question") && !r.contains("waits for the user")), "{r:?}");
    }

    /// The shell keeps its folder from one to the next, and one that fails
    /// doesn't stop the next.
    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn commands_of_one_reply_follow_each_other() {
        if crate::tools::no_bwrap() {
            return;
        }
        let shell = |command: &str| (crate::tools::NAME, json!({"command": command}));
        calls!(root, h, link, e, fake, work, "several-commands", move |w: &PathBuf| {
            Answer::Calls(vec![shell(&format!("cd '{}'", w.display())), shell("echo one > made"), shell("cat made"), shell("exit 3"), shell("echo two > made")])
        });
        e.chat(TERMINAL_IN_FRONT).unwrap();
        assert_eq!(h.shared.lock().commands, 5);
        let r = results(&mut e, &fake);
        assert!(r[2].contains("exit 0") && r[2].contains("one") && r[3].contains("exit 3") && r[4].contains("exit 0"), "{r:?}");
        assert_eq!(std::fs::read_to_string(work.join("made")).unwrap().trim(), "two");
    }

    /// You write while a command runs: it goes on, and what was to follow it
    /// waits until the model has read that.
    #[cfg(unix)]
    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn a_message_during_a_command_holds_the_rest_of_the_reply() {
        if crate::tools::no_bwrap() {
            return;
        }
        calls!(root, h, link, e, fake, work, "several-job", |w: &PathBuf| {
            let waits = format!("cd '{}'; touch runs; until [ -e go ]; do sleep 0.02; done", w.display());
            Answer::Calls(vec![(crate::tools::NAME, json!({"command": waits})), (crate::tools::NAME, json!({"command": "true"})), creates(w.join("b"))])
        });
        let (you, runs) = (h.clone(), work.join("runs"));
        let you = std::thread::spawn(move || {
            fake::until("it runs", || runs.exists());
            you.say("wait").unwrap();
        });
        e.chat(TERMINAL_IN_FRONT).unwrap();
        you.join().unwrap();
        assert!(e.job.is_some() && !work.join("b").exists(), "a second command would have stopped it");
        e.handle_cmds();
        let r = results(&mut e, &fake);
        assert!(r[0].contains("Still running") && r[1..] == [WROTE_BEFORE, WROTE_BEFORE], "{r:?}");
        std::fs::write(work.join("go"), "").unwrap();
        fake::until("it ends", || {
            e.collect_job();
            e.job.is_none()
        });
        assert!(request(&e).contains("has ended"));
    }

    /// The second call asks. What you do then decides about it, and the third
    /// never runs unless you allowed the second.
    #[cfg(unix)]
    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn what_you_do_between_two_calls_holds_the_rest() {
        for (what, second, third) in [
            ("allow", "created", "created"),
            ("decline", "Approval did not come through", calls::AFTER),
            ("pause", PAUSED_BEFORE, PAUSED_BEFORE),
            ("pause and resume", "", PAUSED_BEFORE),
            ("write", "created", WROTE_BEFORE),
            ("quit", "closed this session", CLOSED_BEFORE),
        ] {
            let elsewhere = crate::testing::Temp::closed("ambient-elsewhere");
            let asks = elsewhere.join("asks");
            calls!(root, h, link, e, fake, work, "several-you", {
                let asks = asks.clone();
                move |w: &PathBuf| Answer::Calls(vec![creates(w.join("a")), creates(asks.clone()), creates(w.join("b"))])
            });
            e.apply(Config { ask_commands: true, ..fake.with_agents() });
            e.ctx.opts.code.as_mut().unwrap().access.works_in = Some(work.clone());
            let you = h.clone();
            let you = std::thread::spawn(move || {
                fake::until("it asks", || you.shared.lock().pending.is_some());
                let a = you.shared.lock().pending.clone().unwrap();
                assert!(a.question.contains("asks") && !a.question.contains("content"), "it shows itself: {}", a.question);
                match what {
                    "allow" => you.answer(a.id, 'y').unwrap(),
                    "decline" => you.answer(a.id, 'n').unwrap(),
                    "pause" => _ = you.pause.set(true, "test"),
                    "pause and resume" => {
                        you.pause.set(true, "test");
                        fake::until("it closed", || you.shared.lock().pending.is_none());
                        you.pause.set(false, "test");
                    }
                    "write" => {
                        you.say("wait").unwrap();
                        you.answer(a.id, 'y').unwrap();
                    }
                    _ => you.quit(),
                }
            });
            e.chat(TERMINAL_IN_FRONT).unwrap();
            you.join().unwrap();
            assert!(work.join("a").exists(), "{what}");
            assert_eq!((asks.exists(), work.join("b").exists()), (matches!(what, "allow" | "write"), what == "allow"), "{what}");
            let next = json!({"messages": e.transcript.messages(&e.client, "sys", &Look::default())});
            let r = fake::results(&next);
            assert!(r[0].contains("created") && r[1].contains(second) && r[2].contains(third), "{what}: {r:?}");
            assert_eq!(e.transcript.unfinished(), None);
            assert!(e.unread_result, "{what}: the model hears of the first");
        }
    }

    /// What acts on screen saw it before the other calls, and what ends the
    /// work comes before their results: neither runs beside them.
    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn the_screen_and_idle_go_alone() {
        calls!(root, h, link, e, fake, work, "several-screen", |w: &PathBuf| {
            Answer::Calls(vec![("idle", json!({"note": "", "wake": {"minutes": 5, "check": "x"}})), creates(w.join("a")), ("computer", json!({"steps": [{"action": "click", "x": 1, "y": 1}]})), creates(w.join("b"))])
        });
        e.chat(TERMINAL_IN_FRONT).unwrap();
        assert!(work.join("a").exists() && !work.join("b").exists() && e.wake.is_none() && e.sight == Sight::Off);
        let r = results(&mut e, &fake);
        assert!(r[0].contains("only on its own") && r[2].contains("may have changed the screen") && r[3] == calls::AFTER, "{r:?}");
        assert!(texts(&h).iter().any(|t| t == "Not run from the same reply: computer, edit_file"));
    }

    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn a_reply_cut_off_runs_the_calls_that_are_whole() {
        calls!(root, h, link, e, fake, work, "several-cut", |w: &PathBuf| Answer::Cut(vec![creates(w.join("a")), creates(w.join("b"))]));
        e.chat(TERMINAL_IN_FRONT).unwrap();
        assert!(work.join("a").exists() && !work.join("b").exists() && e.unread_result);
        let r = results(&mut e, &fake);
        assert!(r[0].contains("created") && r[1].contains("before the `edit_file` call was complete"), "{r:?}");
        assert!(h.shared.lock().log().iter().all(|e| e.kind != Kind::Error || !e.text.contains("cut off")));
    }

    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn calls_past_the_most_are_left_out() {
        calls!(root, h, link, e, fake, work, "several-many", |w: &PathBuf| Answer::Calls((0..cube_llm::MOST_CALLS + 2).map(|i| creates(w.join(i.to_string()))).collect()));
        e.chat(TERMINAL_IN_FRONT).unwrap();
        assert_eq!(std::fs::read_dir(&*work).unwrap().count(), cube_llm::MOST_CALLS);
        assert_eq!(results(&mut e, &fake).len(), cube_llm::MOST_CALLS);
        assert!(fake::told(fake.asked().last().unwrap()).contains("The last 2 calls of your reply were left out"));
        assert!(!texts(&h).iter().any(|t| t.contains("Not run")));
    }

    /// `tell` before other calls is a word on the way. Alone it hands over.
    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn tell_before_other_calls_goes_on() {
        calls!(root, h, link, e, fake, work, "several-tell", |w: &PathBuf| Answer::Calls(vec![(TELL, json!({"message": "One moment."})), creates(w.join("a")), (TELL, json!({"message": "All done."}))]));
        let mut cfg = e.cfg.clone();
        cfg.set_options(Role::Cube, cube_llm::options::Options { tool_choice: cube_llm::options::ToolChoice::Forced, ..Default::default() });
        e.apply(cfg);
        e.chat(TERMINAL_IN_FRONT).unwrap();
        assert!(work.join("a").exists() && e.unread_result && !e.replied);
        let said: Vec<_> = h.shared.lock().log().iter().filter(|e| e.kind == Kind::Tell).map(|e| e.text.clone()).collect();
        assert_eq!(said, ["One moment."]);
        let r = fake::results(&json!({"messages": e.transcript.messages(&e.client, "sys", &Look::default())}));
        assert!(r[0].contains("shown to the user") && r[2].contains("Not shown to the user"), "{r:?}");
    }

    /// Cube is killed in the second of three calls: the first has its result,
    /// the second is unknown, the third never ran.
    #[test]
    fn a_crash_between_two_calls_leaves_each_its_result() {
        cube!(root, h, link, e, "several-crash", Last);
        takes(&mut e, h.say("go"));
        reads(&mut e, "idle");
        e.transcript.finish();
        let more = |name: &str| cube_llm::More { name: name.into(), args: json!({}), broken: None };
        let call = cube_llm::ToolCall { more: vec![more(crate::tools::NAME), more(EDIT)], ..said_call(EDIT) };
        e.transcript.push(&e.client, Look::default(), &call);
        e.transcript.note("changed");
        assert!(e.transcript.next_call());
        e.save();
        reopen!(root, h, link, e);
        let next = |e: &Engine| json!({"messages": e.transcript.messages(&e.client, "sys", &Look::default())});
        let r = fake::results(&next(&e));
        assert!(r[0] == "changed" && r[1] == STOPPED_DURING && r[2].starts_with("Not run"), "{r:?}");
        let before = next(&e);
        e.save();
        reopen!(root, h, link, e);
        assert_eq!(fake::results(&next(&e)), fake::results(&before));
    }

    /// The folder as a crash now would leave it, opened by the next Cube. The
    /// lock isn't in it: on Windows nobody else can read that one.
    fn crashed(root: &std::path::Path, name: &str) -> Temp {
        fn copy(from: &std::path::Path, to: &std::path::Path) {
            std::fs::create_dir_all(to).unwrap();
            for f in std::fs::read_dir(from).unwrap().flatten() {
                let to = to.join(f.file_name());
                if f.path().is_dir() {
                    copy(&f.path(), &to);
                } else if std::fs::copy(f.path(), &to).is_err() {
                    let _ = std::fs::remove_file(to);
                }
            }
        }
        let to = Temp::new(name);
        copy(root, &to);
        to
    }

    /// A host that a command waits for: Cube's own and an agent's come to
    /// you, and the answer goes back while the engine is busy.
    #[test]
    fn a_host_is_asked_about_through_the_hub() {
        let root = Temp::new("ambient-asks-host");
        let (h, link) = started(&root, Session::New);
        link.pause.set(false, "test");
        let ask = link.agents.asks_hosts(None);
        let (hub, answers) = (link.agents.clone(), h.clone());
        let you = std::thread::spawn(move || {
            fake::until("it is asked", || answers.shared.lock().pending.is_some());
            let a = answers.shared.lock().pending.clone().unwrap();
            assert!(a.scope == ApprovalScope::Network && a.agent.is_none() && a.question == "Network: a.org");
            answers.answer(a.id, 's').unwrap();
        });
        assert_eq!(ask("Network: a.org", &|| false), Some('s'));
        you.join().unwrap();
        // Nobody waits for it any more.
        assert_eq!(ask("Network: b.org", &|| true), None);
        assert!(h.shared.lock().pending.is_none());
        // Shell approval lasts for one session.
        let before = hub.granted();
        before.store(true, Ordering::SeqCst);
        hub.ask_again();
        assert!(!hub.granted().load(Ordering::SeqCst) && before.load(Ordering::SeqCst));
    }

    /// Where a new agent works: in a worktree, once you allow the command that
    /// makes it, or in a folder you opened.
    #[cfg(unix)]
    #[test]
    fn a_new_agent_gets_its_place() {
        let Some(w) = crate::testing::World::new("agent-place") else { return };
        cube!(root, h, link, e, "agent-place", New);
        link.pause.set(false, "test");
        let mut c = Config { settings_only: true, endpoint: "http://127.0.0.1:9/v1".into(), notify: false, ..Config::default() };
        c.set_model(Role::Cube, "m");
        [crate::tools::NAME, subagent::TOOL].into_iter().for_each(|t| c.set_tool(t, true));
        link.agents.configure(&c, None);
        // It works in a folder of the repository, with something uncommitted there.
        let (project, other) = (w.project(), w.home.join("other"));
        crate::testing::write(&project.join("src/main.rs"), "changed\n");
        crate::testing::write(&other.join("deep/a.txt"), "one\n");
        for args in [&["init", "-q", "-b", "main"][..], &["add", "."], &["commit", "-qm", "first"]] {
            crate::testing::git(&other, args);
        }
        let access = access::Access { asks_each: true, works_in: Some(project.join("src")), ..w.access.clone() };
        e.ctx.opts.code = Some(w.tools_with(access));
        // `keys`: your answer to each question that comes. 'p' pauses instead.
        let mut place = |more: Value, keys: &'static str| {
            let mut args = json!({"name": "a", "task": "t"});
            more.as_object().unwrap().iter().for_each(|(k, v)| args[k] = v.clone());
            let you = h.clone();
            let you = std::thread::spawn(move || {
                let (mut last, mut asked) = (0, vec![]);
                for key in keys.chars() {
                    fake::until("it asks", || you.shared.lock().pending.as_ref().is_some_and(|a| a.id != last));
                    let a = you.shared.lock().pending.clone().unwrap();
                    (last, _) = (a.id, asked.push(a.question));
                    if key == 'p' { _ = you.pause.set(true, "test") } else { you.answer(a.id, key).unwrap() };
                }
                asked
            });
            e.went(true);
            let at = e.place(&args);
            link.pause.set(false, "test");
            (at, you.join().unwrap(), e.rest.is_ok())
        };
        let tree = |repository: &std::path::Path, name: &str| repository.join(".cube/worktrees").join(name);

        let (at, asked, goes_on) = place(json!({"worktree": "fix"}), "n");
        assert!(at.is_err() && !goes_on);
        assert!(asked[0].contains("git worktree add") && asked[0].contains(&*project.to_string_lossy()), "{asked:?}");
        let (at, _, goes_on) = place(json!({"worktree": "fix"}), "p");
        assert!(at.is_err() && !goes_on && !project.join(".cube").exists());
        assert!(place(json!({"worktree": true}), "").0.is_err(), "or it would work in your files");

        let at = place(json!({"worktree": "fix"}), "y").0.unwrap();
        assert_eq!((at.worktree, at.start, at.lent), (Some(tree(&project, "fix")), Some(tree(&project, "fix").join("src")), None));
        assert_eq!(std::fs::read_to_string(tree(&project, "fix").join("src/main.rs")).unwrap(), "fn main() {}\n", "from the last commit");
        assert!(place(json!({"worktree": "fix"}), "").0.is_err(), "it is there already");

        // In another repository: first you open that, then the command asks.
        let deep = json!({"worktree": "fix", "folder": other.join("deep")});
        assert!(place(deep.clone(), "n").0.is_err() && !other.join(".cube").exists());
        let (at, asked, _) = place(deep, "yy");
        let at = at.unwrap();
        assert!(asked.iter().all(|q| q.contains(&*other.to_string_lossy())) && asked[1].contains("git worktree add"), "{asked:?}");
        assert_eq!((at.worktree, at.start, at.lent), (Some(tree(&other, "fix")), Some(tree(&other, "fix").join("deep")), Some(other.join("deep"))));
    }

    /// With commands that may write outside their folder.
    fn anywhere(mut cfg: Config) -> Config {
        access::Privilege::ALL.into_iter().for_each(|p| cfg.shell_access.set(p, access::Level::Allow));
        cfg
    }

    /// Whatever an agent was at when Cube crashed, the main agent hears of it
    /// once, nothing runs again by itself, and the agent can go on.
    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn a_crash_leaves_agents_that_can_go_on() {
        cube!(root, h, link, e, "agents-crash", Last);
        let marks = root.parent().unwrap().join("marks");
        let slow = if cfg!(windows) { "Start-Sleep 60" } else { "sleep 60" };
        let running = format!("echo x >> '{}'; {slow}", marks.display());
        let command = running.clone();
        let fake = Fake::new(move |r| match asker(r) {
            // Each is told apart by its task.
            (true, 0) if fake::told(r).contains("the task: command") => Answer::Call(crate::tools::NAME, json!({"command": command, "timeout_s": 90})),
            (true, _) if fake::told(r).contains("the task: finish") => done(1),
            (true, _) if !fake::told(r).contains("go on now") => Answer::Silence,
            (true, n) => done(n + 1),
            _ => Answer::Call("idle", json!({})),
        });
        link.pause.set(false, "test");
        e.apply(anywhere(fake.with_agents()));
        takes(&mut e, h.say("start them"));
        reads(&mut e, "idle");
        e.transcript.finish();
        e.save();
        for name in ["finish", "command", "call"] {
            link.agents.call(None, "start_agent", &json!({"name": name, "task": format!("the task: {name}")}), Where::default());
        }
        fake::until("each is where it should be", || {
            // PowerShell makes the file before it writes to it.
            std::fs::read(&marks).is_ok_and(|m| m.contains(&b'x')) && !link.agents.unread().is_empty() && matches!(doing(&h, "command"), subagent::Doing::Running(_)) && fake.asked().len() >= 3
        });
        let copy = crashed(&root, "ambient-crashed");
        // The first Cube is gone, and with it its command.
        e.stop_agents("over", LEAVING);
        drop(e);
        drop((h, link));

        cube!(copy, h, link, e, Last);
        let sent = fake.asked().len();
        e.collect_agents();
        let r = request(&e);
        assert!(r.contains("AGENT finish finished (") && r.contains("found 42"), "{r}");
        assert!(r.contains("AGENT command was cut off when Cube stopped, on ") && r.contains("during its shell call: what that did is unknown. It had taken 1 turn."), "{r}");
        assert!(r.contains("AGENT call was cut off when Cube stopped, on ") && r.contains("It had not begun."), "{r}");
        assert_eq!(doing(&h, "command"), subagent::Doing::Ended(subagent::Status::Stopped));
        assert_eq!(fake.asked().len(), sent, "none goes on by itself");
        // The next crash says it no second time.
        let again = crashed(&copy, "ambient-crashed-again");
        {
            cube!(again, _h, link, e, Last);
            e.collect_agents();
            assert_eq!(request(&e).matches("AGENT command was cut off").count(), 1);
        }
        // It goes on, knowing that its command may have run.
        link.pause.set(false, "test");
        e.apply(anywhere(fake.with_agents()));
        link.agents.call(None, "message", &json!({"to": "command", "text": "go on now"}), Where::default());
        fake::until("it ends", || doing(&h, "command") == subagent::Doing::Ended(subagent::Status::Finished));
        let told = fake::told(fake.asked().last().unwrap());
        assert!(told.contains(STOPPED_DURING) && told.contains("): go on now"), "{told}");
        let ran = std::fs::read(&marks).unwrap().iter().filter(|b| **b == b'x').count();
        assert_eq!(ran, 1, "the command didn't run twice");
    }

    /// Going to another session, turning the tool off and quitting stop
    /// agents. What came of them is there when you are back.
    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn leaving_a_session_stops_its_agents() {
        cube!(root, h, link, e, "agents-leave", Last);
        let fake = Fake::new(|_| Answer::Silence);
        link.pause.set(false, "test");
        e.apply(fake.with_agents());
        takes(&mut e, h.say("start one"));
        reads(&mut e, "idle");
        e.transcript.finish();
        e.save();
        let begin = |link: &Link, name: &str| {
            let sent = fake.asked().len();
            let said = link.agents.call(None, "start_agent", &json!({"name": name, "task": "wait"}), Where::default());
            assert!(said.starts_with("Started"), "{said}");
            fake::until("it asks", || fake.asked().len() > sent);
        };
        begin(&link, "a");
        let first = h.session().0;
        let t = Instant::now();
        takes(&mut e, h.new_session());
        assert!(t.elapsed() < Duration::from_secs(5) && h.session().0 != first);
        assert!(h.shared.lock().agents.is_empty() && link.agents.unread().is_empty(), "they are the other session's");
        takes(&mut e, h.open_session(&first));
        assert_eq!(doing(&h, "a"), subagent::Doing::Ended(subagent::Status::Stopped));
        e.collect_agents();
        assert!(request(&e).contains("AGENT a was stopped: the user left this session."), "{}", request(&e));
        // Rewinding goes to a session of its own, without them.
        link.pause.set(false, "test");
        begin(&link, "b");
        let look = h.shared.lock().rewind_points[0].look;
        takes(&mut e, h.rewind(look));
        assert!(h.shared.lock().agents.is_empty() && h.session().0 != first);
        takes(&mut e, h.open_session(&first));
        assert_eq!(h.shared.lock().agents.len(), 2);
        // Off.
        link.pause.set(false, "test");
        begin(&link, "c");
        let mut off = fake.with_agents();
        off.set_tool(subagent::TOOL, false);
        e.apply(off);
        assert_eq!(doing(&h, "c"), subagent::Doing::Ended(subagent::Status::Stopped));
        e.collect_agents();
        assert!(request(&e).contains("AGENT c was stopped: the user turned agents off."));
        // Quitting: soon, and with everything on disk.
        e.apply(fake.with_agents());
        begin(&link, "d");
        let t = Instant::now();
        link.abort.store(true, Ordering::SeqCst);
        e.stop_agents("Cube quit", QUITTING);
        assert!(t.elapsed() < QUITTING + Duration::from_millis(300), "{:?}", t.elapsed());
        drop(e);
        link.close();
        drop((h, link));
        cube!(root, h, link, e, Last);
        e.collect_agents();
        assert!(request(&e).contains("AGENT d was stopped: Cube quit."), "{}", request(&e));
        assert_eq!(h.shared.lock().agents.len(), 4);
        // Another Cube deletes the session, agents and all.
        drop(e);
        drop((h, link));
        std::fs::remove_dir_all(&*root).unwrap();
    }

    /// A pasted image is there after a crash, is in the look that reads its
    /// message, and comes back with that look.
    #[test]
    fn a_pasted_image_goes_with_its_message() {
        let root = Temp::new("ambient-pasted");
        let jpeg: std::sync::Arc<[u8]> = std::sync::Arc::from([0xFF, 0xD8, 7]);
        cube!(root, h, link, e, Last);
        h.say_with("like [Image 1]", &[(1, jpeg.clone()), (2, jpeg.clone())]).unwrap();
        assert_eq!(h.next_image(), 2, "one the text doesn't mention stays out");
        reopen!(root, h, link, e);
        assert_eq!(h.next_image(), 2);
        let said = e.unread();
        let mut look = chat_look(&said, None, TERMINAL_IN_FRONT, &["computer", crate::tools::NAME], None);
        look.images = e.pasted(&said);
        assert_eq!(look.images.iter().map(|i| (i.number, i.jpeg.clone())).collect::<Vec<_>>(), [(1, jpeg.clone())]);
        e.transcript.push(&e.client, look, &said_call("idle"));
        assert!(e.pasted(&said).is_empty(), "the conversation still shows it");
        e.inbox.clear();
        e.save();
        reopen!(root, h, link, e);
        assert!(request(&e).contains("Image 1:"));
        // Sent on the way to a new session: it is that one's.
        h.new_session().unwrap();
        takes(&mut e, h.say_with("and [Image 2]", &[(2, jpeg.clone())]));
        assert_eq!(e.pasted(&e.unread()).len(), 1);
        assert!(!request(&e).contains("Image 1:"));
    }

    /// Files named with `@` are in the look that reads the message, and only
    /// there: what you said stays as you wrote it. Images get a marker.
    #[test]
    fn files_named_in_a_message_go_with_it() {
        let root = Temp::new("ambient-mentions");
        let folder = root.parent().unwrap().join("ambient-mentions-files");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("todo.txt"), "buy milk").unwrap();
        std::fs::write(folder.join("a.png"), include_bytes!("../../cube-frame/src/pixel.png")).unwrap();
        cube!(root, h, link, e, Last);
        let at = |name: &str| folder.join(name).display().to_string();
        let text = format!("do what @{} says, as in @{}", at("todo.txt"), at("a.png"));
        takes(&mut e, h.say(&text));
        assert_eq!(e.unread()[0].1, format!("{text} [Image 1]"));
        // It is read once its turn comes, also in the next Cube.
        std::fs::write(folder.join("todo.txt"), "buy tea").unwrap();
        reopen!(root, h, link, e);
        reads(&mut e, "ask");
        assert!(request(&e).contains("buy tea") && request(&e).contains("Image 1:"), "{}", request(&e));
        assert!(texts(&h).iter().any(|t| t.starts_with("Attached ") && t.ends_with("todo.txt (1 line)")));
        assert!(!e.said().iter().any(|m| m.1.contains("tea")));
        // And with an answer.
        let (told, attached) = e.answered_with(&format!("see @{}", at("todo.txt")));
        assert!(told.starts_with("The user answered: see @") && told.contains("buy tea") && attached.len() == 1);
        std::fs::remove_dir_all(&folder).unwrap();
    }

    /// The project's instructions stand at the head of the conversation, also
    /// after a summary, and come and go with the shell.
    #[test]
    fn a_projects_instructions_stay_at_the_head() {
        let root = Temp::new("ambient-project");
        let folder = root.parent().unwrap().join("repo");
        std::fs::create_dir_all(folder.join(".git")).unwrap();
        std::fs::write(folder.join("AGENTS.md"), "Run the tests with make check.").unwrap();
        cube!(root, h, link, e, Last);
        let work = e.work.clone();
        let shell = move || Some(crate::tools::Tools::later(work.clone(), true));
        e.ctx.opts.code = shell();
        e.read_project(&folder);
        assert!(e.project.is_none(), "nothing written yet");
        takes(&mut e, h.say("fix the bug"));
        e.ctx.opts.code = None;
        e.read_project(&folder);
        assert!(e.project.is_none(), "the shell is off");
        e.ctx.opts.code = shell();
        e.read_project(&folder);
        e.read_project(&folder);
        assert_eq!(texts(&h).iter().filter(|t| t.starts_with("Following ")).count(), 1, "once a session");
        assert!(h.shared.lock().pending.is_none(), "no question");
        reads(&mut e, "idle");
        let sent = request(&e);
        assert!(sent.find("make check").unwrap() < sent.find("fix the bug").unwrap(), "{sent}");
        // A summary took the message's look: the instructions stay, above it.
        let gone: Vec<Look> = e.transcript.looks().map(|l| Look { id: l.id, ..Look::default() }).collect();
        e.retired(&gone);
        let at = |e: &Engine, what: &str| e.transcript.head.find(what);
        assert!(at(&e, "make check").unwrap() < at(&e, "Earlier, the user said:").unwrap(), "{}", e.transcript.head);
        // Another session reads them again.
        h.new_session().unwrap();
        takes(&mut e, h.say("now the docs"));
        e.ctx.opts.code = shell();
        assert!(e.project.is_none() && e.transcript.head.is_empty());
        std::fs::write(folder.join("AGENTS.md"), "Use tabs.").unwrap();
        e.read_project(&folder);
        assert!(at(&e, "Use tabs.").is_some());
        // Turned on in settings, then off.
        let mut cfg = e.cfg.clone();
        cfg.api_keys.insert(cfg.endpoint(), "k".into());
        cfg.set_tool(crate::tools::NAME, true);
        e.apply(cfg.clone());
        assert!(!e.quit && e.project.is_none());
        e.read_project(&folder);
        assert!(at(&e, "Use tabs.").is_some());
        cfg.set_tool(crate::tools::NAME, false);
        e.apply(cfg);
        e.read_project(&folder);
        assert!(e.transcript.head.is_empty());
    }

    /// An image the model opened is in its next turn, also when Cube stops
    /// before that, and only there.
    #[test]
    fn an_opened_image_is_in_the_next_turn() {
        let root = Temp::new("ambient-opened");
        let file = root.join("a.png");
        std::fs::create_dir_all(&*root).unwrap();
        std::fs::write(&file, include_bytes!("../../cube-frame/src/pixel.png")).unwrap();
        cube!(root, h, link, e, Last);
        takes(&mut e, h.say("what is in a.png?"));
        reads(&mut e, crate::tools::VIEW);
        e.ctx.opts.code = Some(crate::tools::Tools::later(e.work.clone(), true));
        e.view_image(&json!({"path": file}), &mut None, 0);
        assert!(e.unread_result && request(&e).contains("a.png → Image 1"));
        assert_eq!(h.next_image(), 2);
        e.transcript.finish();
        e.save();
        reopen!(root, h, link, e);
        let images = e.pasted(&[]);
        assert!(images.len() == 1 && images[0].number == 1 && images[0].jpeg.starts_with(&[0xFF, 0xD8]));
        e.transcript.push(&e.client, Look { images, ..Look::default() }, &said_call("idle"));
        assert!(e.pasted(&[]).is_empty() && request(&e).contains("Image 1:"));
    }

    /// What the model edits is in the log with its diff, here and in the next
    /// Cube, and a hidden secret in the file is in none of it.
    #[test]
    fn an_edit_is_logged_with_its_diff() {
        let root = Temp::new("ambient-edited");
        let file = root.join("settings.txt");
        std::fs::create_dir_all(&*root).unwrap();
        let value = "Zq7-hunter-Vw3-lamp-91";
        let (hidden, _) = secrets::hide(&format!("password={value}"));
        assert!(!hidden.contains(value));
        std::fs::write(&file, format!("host = a\nlogin = {value}\n")).unwrap();
        cube!(root, h, link, e, Last);
        takes(&mut e, h.say("use host b"));
        reads(&mut e, EDIT);
        e.ctx.opts.code = Some(crate::tools::Tools::later(e.work.clone(), true));
        e.edit_file(&json!({"path": file, "edits": [{"old": "nothing", "new": "x"}]}), &mut None, 0);
        assert!(h.edits().0.is_empty() && texts(&h).last().unwrap().contains("not done: `old` isn't in the file"));
        reads(&mut e, EDIT);
        e.edit_file(&json!({"path": file, "edits": [{"old": "host = a", "new": "host = b"}]}), &mut None, 0);
        assert!(e.unread_result && request(&e).contains("changed at line 1"));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), format!("host = b\nlogin = {value}\n"));
        e.save();
        let shows = |edits: Vec<Entry>, sent: String| {
            let [Entry { kind: Kind::Edit, text, diff: Some(d), .. }] = &edits[..] else { panic!("{edits:?}") };
            assert!(text.starts_with("changed ") && text.ends_with("settings.txt +1 −1"), "{text}");
            assert!(d.files[0].text.contains("-host = a\n+host = b\n login = $CUBE"), "{}", d.files[0].text);
            assert!(!format!("{edits:?}{sent}").contains(value));
        };
        shows(h.edits().0, request(&e));
        reopen!(root, h, link, e);
        shows(h.edits().0, request(&e));
        let saved: Vec<PathBuf> = walk(&root);
        assert!(saved.iter().any(|p| p.ends_with("history.jsonl")));
        assert!(saved.iter().filter(|p| **p != file).all(|p| !String::from_utf8_lossy(&std::fs::read(p).unwrap()).contains(value)));
    }

    /// The files in `dir` and what's under it.
    fn walk(dir: &std::path::Path) -> Vec<PathBuf> {
        let all = std::fs::read_dir(dir).unwrap().flatten().map(|e| e.path());
        all.flat_map(|p| if p.is_dir() { walk(&p) } else { vec![p] }).collect()
    }

    /// Cube is killed at each point of a request, and started again.
    #[test]
    fn a_crash_loses_nothing_and_repeats_nothing() {
        let root = Temp::new("ambient-crash");
        // Sent, while the engine was busy.
        cube!(root, h, link, e, Last);
        h.say("tidy my desktop").unwrap();
        // Taken in, but not read.
        reopen!(root, h, link, e);
        assert_eq!((e.inbox.len(), e.said().len(), h.shared.lock().unread), (1, 1, 1));
        assert_eq!(h.session().1, "tidy my desktop");
        takes(&mut e, h.say("and hurry"));
        // Read, and its command running.
        reopen!(root, h, link, e);
        assert_eq!(e.inbox.iter().map(|m| m.1.as_str()).collect::<Vec<_>>(), ["tidy my desktop", "and hurry"]);
        let closed = e.closed;
        assert!(closed.is_some());
        reads(&mut e, crate::tools::NAME);
        reopen!(root, h, link, e);
        assert!(e.inbox.is_empty() && e.said().len() == 2 && e.refit);
        assert_eq!(e.closed, closed, "the model hasn't heard yet of the first time");
        let r = request(&e);
        assert_eq!(r.matches(STOPPED_DURING).count(), 1, "{r}");
        assert!(r.contains("FROM THE USER") && !e.unread_result);
        // Done: the next crash says nothing of it again.
        reads(&mut e, "computer");
        e.transcript.note("clicked");
        e.transcript.finish();
        e.save();
        reopen!(root, h, link, e);
        let r = request(&e);
        assert!(r.matches(STOPPED_DURING).count() == 1 && r.contains("clicked"), "{r}");
        assert!(h.shared.lock().log().iter().filter(|e| e.kind == Kind::User).all(|e| e.restored));
        // What each start says of itself doesn't pile up.
        assert_eq!(h.shared.lock().log().iter().filter(|e| e.kind == Kind::Info).map(|e| e.restored).collect::<Vec<_>>(), [false]);
    }

    #[test]
    fn a_session_opens_with_what_it_left() {
        cube!(root, h, link, e, "left", New);
        takes(&mut e, h.say("remind me"));
        reads(&mut e, "idle");
        e.set_wake(&json!({"minutes": 5, "check": "the call"}));
        e.wake.as_mut().unwrap().due = now_ms() - 60_000;
        let gone = root.join("gone");
        e.ctx.opts.code = Some(crate::tools::Tools::later(e.work.clone(), false));
        e.ctx.opts.code.as_mut().unwrap().go_to(gone.clone());
        e.transcript.finish();
        e.save();
        assert!(e.work.starts_with(&*root) && !e.work.exists(), "made by the first command");
        let state = e.state();
        *link.parked.lock().unwrap() = Some(Parked { transcript: std::mem::replace(&mut e.transcript, Transcript::new("", cube_llm::Ttl::Hour)), state });
        drop(e);
        link.close();
        assert_eq!(h.session().0, "", "let go");
        drop((h, link));
        cube!(root, h, link, e, Last);
        // The shell is off now: the folder waits for it.
        assert!(e.ctx.opts.code.is_none() && e.folder == Some(gone.clone()));
        e.publish_folder();
        assert_eq!(h.shared.lock().folder, None, "nothing to show with the shell off");
        assert!(e.wake_due() && !e.wake_due(), "once");
        assert!(e.woke.as_ref().unwrap().says().contains("while Cube was closed"));
        let mut cfg = e.cfg.clone();
        cfg.set_tool(crate::tools::NAME, true);
        cfg.api_keys.insert(cfg.endpoint(), "k".into());
        e.apply(anywhere(cfg));
        e.publish_folder();
        assert_eq!(h.shared.lock().folder, Some(gone.clone()));
        let version = h.shared.version();
        e.publish_folder();
        assert_eq!(h.shared.version(), version, "no change, no redraw");
        let shell = e.ctx.opts.code.as_mut().unwrap();
        assert_eq!(shell.folder(), gone);
        let Err(why) = shell.approve(&json!({"command": "ls"}), &|_, _| 'y') else { panic!("the folder is gone") };
        assert!(why.0.contains("working directory is gone"), "{}", why.0);
        assert!(e.work.is_dir());
    }

    /// The folder is the whole process's: this runs in one of its own.
    #[test]
    fn a_new_session_can_work_elsewhere() {
        const ALONE: &str = "CUBE_TEST_WORK_IN";
        if std::env::var_os(ALONE).is_none() {
            let me = std::env::current_exe().unwrap();
            let ran = std::process::Command::new(me).args(["--exact", "ambient::tests::a_new_session_can_work_elsewhere"]).env(ALONE, "1").output().unwrap();
            let out = String::from_utf8_lossy(&ran.stdout);
            assert!(ran.status.success() && out.contains("1 passed"), "{out}");
            return;
        }
        cube!(root, h, link, e, "work-in", New);
        e.cfg.set_tool(crate::tools::NAME, true);
        e.ctx.opts = options(&e.cfg, &e.work, &e.link.agents, None);
        let folder = |e: &Engine| e.ctx.opts.code.as_ref().unwrap().folder().to_path_buf();
        let made = |name: &str| {
            let dir = root.with_file_name(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("AGENTS.md"), format!("rules of {name}")).unwrap();
            crate::folders::resolve(".", &dir).unwrap()
        };
        let (a, b) = (made("a"), made("b"));
        takes(&mut e, h.work_in(&a));
        assert_eq!((folder(&e), e.state().folder), (a.clone(), None), "as if started there");
        assert!(e.wording().1.to_string().contains(&json!(a).to_string().trim_matches('"').to_string()));
        // Once you write it stays, whoever asks.
        h.say("hi").unwrap();
        assert_eq!(h.work_in(&b), Err(NOT_NEW.into()));
        e.handle_cmds();
        e.read_project(&crate::tools::launched().unwrap());
        assert!(e.transcript.head.contains("rules of a"), "{}", e.transcript.head);
        assert_eq!(h.work_in(&b), Err(NOT_NEW.into()));
        e.move_to(&b);
        assert_eq!(folder(&e), a);
        // The next session starts there too, and can move again.
        takes(&mut e, h.new_session());
        assert_eq!(folder(&e), a);
        takes(&mut e, h.work_in(&b));
        assert_eq!(folder(&e), b);
        // Gone by the time it is asked for: it stays.
        e.move_to(&root.with_file_name("gone"));
        assert_eq!(folder(&e), b);
        std::env::set_current_dir(std::env::temp_dir()).unwrap();
    }

    /// A new session's shell starts where Cube did, wherever the last one's was.
    #[test]
    fn a_new_session_starts_where_cube_did() {
        cube!(root, h, link, e, "launched", New);
        e.cfg.set_tool(crate::tools::NAME, true);
        e.ctx.opts = options(&e.cfg, &e.work, &e.link.agents, None);
        let folder = |e: &Engine| e.ctx.opts.code.as_ref().unwrap().folder().to_path_buf();
        let here = std::env::current_dir().unwrap();
        assert_eq!((folder(&e), e.state().folder), (here.clone(), None), "nothing ran: reopened elsewhere, it starts there");
        e.ctx.opts.code.as_mut().unwrap().go_to(root.clone());
        assert_eq!(e.state().folder.as_deref(), root.to_str());
        takes(&mut e, h.new_session());
        assert_eq!((folder(&e), e.state().folder), (here, None));
    }

    #[test]
    fn sessions_are_switched_without_mixing_them() {
        cube!(root, h, link, e, "switch", Last);
        takes(&mut e, h.say("first"));
        let (a, route) = (h.session().0, e.client.session.clone());
        reads(&mut e, "tell");
        h.shared.lock().push_log(Entry::new(clock(), Kind::Tell, "done with first"));
        // A new one: what is sent after asking is for it, though the engine is busy.
        h.new_session().unwrap();
        assert!(link.wrote(), "holds back what the model decided");
        takes(&mut e, h.say("second"));
        let b = h.session();
        assert!(b.0 != a && b.1 == "second" && e.client.session != route);
        assert_eq!((texts(&h), e.said().len(), request(&e).contains("first")), (vec!["second".to_string()], 1, false));
        assert!(!link.pause.is_on(), "nothing old to go on with");
        // One that isn't there: Cube stays.
        h.open_session("nope").unwrap();
        takes(&mut e, h.say("still second"));
        assert_eq!((h.session().0.as_str(), e.said().len()), (b.0.as_str(), 2));
        assert!(texts(&h).last().unwrap().contains("no session"));
        // Back to the first, which starts paused.
        let from = h.shared.lock().log_end();
        takes(&mut e, h.open_session(&a));
        assert!(link.pause.is_on() && e.client.session == route);
        assert_eq!(e.said().iter().map(|m| m.1.as_str()).collect::<Vec<_>>(), ["first"]);
        assert!(!request(&e).contains(STOPPED_DURING), "telling does nothing that could be repeated");
        {
            let s = h.shared.lock();
            let news: Vec<_> = s.entries_from(from).filter(|(_, e)| !e.restored).map(|(_, e)| e.text.clone()).collect();
            assert!(news.len() == 1 && news[0].contains("“first”, last used"), "{news:?}");
            assert!(s.log().iter().any(|e| e.restored && e.kind == Kind::Tell));
        }
        assert_eq!(h.sessions().len(), 2);
        h.rename_session(&b.0, "Two").unwrap();
        h.rename_session(&a, "One").unwrap();
        assert!(h.rename_session(&a, "  ").is_err());
        let mut titles: Vec<_> = h.sessions().into_iter().map(|s| s.title).collect();
        titles.sort();
        assert_eq!(titles, ["One", "Two"]);
        // Deleting the one open leaves a new one; the other goes at once.
        h.delete_session(&b.0, false).unwrap();
        assert_eq!(h.sessions().len(), 1);
        takes(&mut e, h.delete_session(&a, true));
        assert!(h.sessions().is_empty() && e.said().is_empty() && h.session().0 != a);
    }

    /// The model in use now may hold less than the one before: the
    /// conversation is made to fit before the first request, not after.
    #[test]
    fn a_smaller_model_gets_a_shorter_conversation() {
        cube!(root, h, link, e, "smaller", Last);
        takes(&mut e, h.say("watch the log"));
        for _ in 0..12 {
            reads(&mut e, "idle");
            e.transcript.note("x".repeat(3_000));
            e.transcript.finish();
        }
        e.save();
        reopen!(root, h, link, e);
        link.pause.set(false, "test");
        let small = || {
            let mut c = Client::new("http://127.0.0.1:9/v1", "", "small");
            c.options.context = Some(8_000);
            c
        };
        let before = e.transcript.tokens();
        // Nothing answers there: nothing is lost for it, and it is due again.
        e.client = small();
        e.catch_up();
        assert!(e.transcript.tokens() >= before && e.refit, "{before} → {}", e.transcript.tokens());
        // No budget for a summary: brief notes stand in for it.
        e.client = small();
        e.cfg.budget_per_hour = 0.5;
        link.agents.spent(Some(1.0));
        e.catch_up();
        assert!(before > 8_000 && e.transcript.tokens() < 8_000 && !e.refit, "{before} → {}", e.transcript.tokens());
        let r = request(&e);
        assert!(r.contains("Earlier, the user said:") && r.contains("watch the log") && r.contains("Cube was closed on"));
        // The shorter one is what is saved.
        e.save();
        reopen!(root, h, link, e);
        assert!(e.transcript.tokens() < 8_000 && request(&e).contains("watch the log"));
    }

    /// A conversation of a few turns: "watch the log" was read in the first,
    /// "and the mail" in the last.
    fn talked(h: &Handle, e: &mut Engine) {
        for text in ["watch the log", "how is it going?", "and the mail"] {
            takes(e, h.say(text));
            // A look's id is its time in ms.
            std::thread::sleep(Duration::from_millis(2));
            reads(e, "tell");
            e.transcript.note("x".repeat(600));
            e.transcript.finish();
        }
        e.save();
    }

    fn whole(e: &mut Engine) -> (Value, sessions::State) {
        (e.transcript.checkpoint(), e.state())
    }

    /// The look that read this message.
    fn look_of_text(h: &Handle, text: &str) -> u64 {
        h.shared.lock().rewind_points.iter().find(|p| p.texts.iter().any(|t| t == text)).unwrap().look
    }

    fn said_texts(e: &Engine) -> Vec<String> {
        e.said().into_iter().map(|m| m.1).collect()
    }

    #[test]
    fn rewinding_goes_on_in_a_session_of_its_own() {
        cube!(root, h, link, e, "rewind", Last);
        let jpeg: Arc<[u8]> = Arc::from([0xFF, 0xD8, 7]);
        takes(&mut e, h.say_with("like [Image 1]", &[(1, jpeg.clone())]));
        reads(&mut e, "tell");
        talked(&h, &mut e);
        h.shared.lock().push_log(Entry::new(clock(), Kind::Tell, "the mail is read"));
        e.set_wake(&json!({"minutes": 5, "check": "the mail"}));
        takes(&mut e, h.say("not read yet"));
        let (a, route) = (h.session().0, e.client.session.clone());
        let points = h.shared.lock().rewind_points.clone();
        assert_eq!(points.iter().map(|p| p.texts.join("")).collect::<Vec<_>>(), ["like [Image 1]", "watch the log", "how is it going?", "and the mail"]);
        let turns = e.transcript.looks().count();
        // What is sent after asking is for the new one, though the engine is busy.
        h.rewind(look_of_text(&h, "how is it going?")).unwrap();
        assert!(link.wrote(), "holds back what the model decided");
        takes(&mut e, h.say("how is it going now?"));
        let (b, title) = h.session();
        assert!(b != a && e.client.session != route);
        assert_eq!(title, "like [Image 1] (rewound)");
        assert_eq!(said_texts(&e), ["like [Image 1]", "watch the log", "how is it going now?"]);
        assert!(e.ended.is_none() && e.wake.is_none() && e.unread().len() == 1 && !link.pause.is_on());
        let log = texts(&h);
        assert!(log.iter().any(|t| t == "watch the log") && log.iter().any(|t| t.starts_with("Went back")), "{log:?}");
        assert!(!log.iter().any(|t| t == "how is it going?" || t == "the mail is read" || t == "not read yet"), "{log:?}");
        {
            let s = h.shared.lock();
            let news: Vec<_> = s.log().iter().filter(|e| !e.restored).map(|e| e.kind).collect();
            assert_eq!(news, [Kind::User, Kind::Info], "the rest isn't said or sent again");
        }
        let r = request(&e);
        assert_eq!(r.matches("The user rewound this conversation").count(), 1);
        assert!(!r.contains("Cube was closed") && !r.contains("how is it going?") && e.closed.is_none());
        // Its images are its own, and a new one gets a number of its own.
        assert_eq!((h.next_image(), link.store(|s| s.image(1))), (2, Some(jpeg.clone())));
        assert!(r.contains("Image 1:"));
        reads(&mut e, "tell");
        // Opened again, it is the last one used, and as it was.
        reopen!(root, h, link, e);
        assert_eq!(h.session(), (b.clone(), title));
        assert_eq!(said_texts(&e), ["like [Image 1]", "watch the log", "how is it going now?"]);
        assert!(request(&e).contains("Image 1:") && h.next_image() == 2);
        let log = texts(&h);
        assert!(log.iter().any(|t| t == "watch the log") && !log.iter().any(|t| t == "how is it going?"), "{log:?}");
        // The one it came from has all of it still.
        takes(&mut e, h.open_session(&a));
        assert_eq!(said_texts(&e), ["like [Image 1]", "watch the log", "how is it going?", "and the mail", "not read yet"]);
        assert_eq!((e.transcript.looks().count(), e.unread().len(), e.client.session == route), (turns, 1, true));
        assert!(!request(&e).contains("rewound") && e.wake.is_some());
        assert!(texts(&h).iter().any(|t| t == "the mail is read"));
    }

    /// A session from another day, opened again, with a command running: the
    /// point says the day, and the model that nothing is left to wait for.
    #[test]
    fn rewinding_an_older_session_stops_its_command() {
        cube!(root, h, link, e, "rewind-older", Last);
        talked(&h, &mut e);
        drop(e);
        drop((h, link));
        // As if it was three days ago.
        let id = sessions::last(&root).unwrap();
        for file in ["context.jsonl", "history.jsonl"] {
            let path = root.join(&id).join(file);
            let lines = std::fs::read_to_string(&path).unwrap();
            // Every time in ms, and nothing else here, has 13 digits.
            let older = |w: &str| w.parse::<u64>().ok().filter(|_| w.len() == 13).map_or(w.to_string(), |ms| (ms - 3 * 86_400_000).to_string());
            let mut out = String::new();
            let mut digits = String::new();
            for c in lines.chars() {
                if c.is_ascii_digit() {
                    digits.push(c);
                    continue;
                }
                out += &older(&std::mem::take(&mut digits));
                out.push(c);
            }
            std::fs::write(&path, out).unwrap();
        }
        cube!(root, h, link, e, Last);
        let point = h.shared.lock().rewind_points[1].clone();
        let day = clock::date(point.look);
        assert!(day != clock::date(now_ms()) && point.clock.starts_with(&day), "{point:?}");
        e.job = Some(until_halted());
        e.folder = Some(root.join("sub"));
        takes(&mut e, h.rewind(point.look));
        assert!(e.job.is_none() && h.shared.lock().background.is_none() && !e.unread_result);
        let r = request(&e);
        assert!(r.contains(&format!("their message of {day}")) && r.contains("was stopped. The next shell command starts in"), "{r}");
        assert!(!r.contains("Cube was closed") && !r.contains("still running when Cube stopped"));
        let log = texts(&h);
        assert!(log.iter().any(|t| t == "watch the log") && !log.iter().any(|t| t == "how is it going?"), "{log:?}");
        // The one it came from has what became of the command.
        takes(&mut e, h.open_session(&id));
        assert!(request(&e).contains("has ended") && said_texts(&e).len() == 3);
    }

    /// Nothing old goes on by itself: Cube waits for you to write.
    #[test]
    fn a_rewound_session_waits_for_you() {
        cube!(root, h, link, e, "rewind-waits", Last);
        talked(&h, &mut e);
        takes(&mut e, h.rewind(look_of_text(&h, "watch the log")));
        // To its start: the next message names it.
        assert_eq!((h.session().1.as_str(), e.transcript.is_empty(), h.shared.lock().rewind_points.len()), ("", true, 0));
        e.tick().unwrap();
        assert_eq!(h.shared.lock().state, State::Ended(REWOUND.into()));
        let b = h.session().0;
        reopen!(root, h, link, e);
        assert_eq!((h.session().0, e.ended.as_deref()), (b, Some(REWOUND)), "also after a crash");
        takes(&mut e, h.say("watch the news"));
        assert!(e.ended.is_none() && request(&e).contains("The user rewound this conversation"));
        assert_eq!(h.sessions().into_iter().map(|s| s.title).collect::<Vec<_>>(), ["watch the news", "watch the log"]);
    }

    #[test]
    fn a_rewind_that_cant_be_done_leaves_the_session() {
        cube!(root, h, link, e, "rewind-fails", Last);
        talked(&h, &mut e);
        let (first, last) = (look_of_text(&h, "watch the log"), look_of_text(&h, "and the mail"));
        let id = h.session().0;
        // Summarized before the engine got to it.
        let done = e.transcript.compact_now(&e.client, "sys", None, &mut |_| Ok("The log is quiet.".into())).unwrap();
        e.retired(&done.looks);
        let before = whole(&mut e);
        h.rewind(first).unwrap();
        takes(&mut e, h.say("still here"));
        assert_eq!((h.session().0.as_str(), link.leaving()), (id.as_str(), false));
        assert!(texts(&h).iter().any(|t| t.contains("Couldn’t go back") && t.contains("summary")));
        assert_eq!(e.transcript.checkpoint(), before.0);
        assert_eq!(said_texts(&e).last().unwrap(), "still here");
        assert_eq!(h.sessions().len(), 1);
        // No history to read: there is a folder in its place.
        let history = root.join(&id).join("history.jsonl");
        std::fs::remove_file(&history).unwrap();
        std::fs::create_dir(&history).unwrap();
        let before = whole(&mut e);
        takes(&mut e, h.rewind(last));
        assert_eq!((h.session().0, h.sessions().len()), (id, 1), "and nothing is left of the other");
        assert_eq!(whole(&mut e), before);
        // The summary stays, before and after.
        std::fs::remove_dir(&history).unwrap();
        takes(&mut e, h.rewind(last));
        assert!(e.transcript.looks().count() == 0 && request(&e).contains("The log is quiet."));
        assert_eq!((said_texts(&e), h.session().1), (vec!["watch the log".to_string(), "how is it going?".into()], "watch the log (rewound)".into()));
    }

    #[test]
    fn an_unsaved_session_rewinds_in_memory() {
        let root = Temp::new("ambient-rewind-off");
        let off = Config { save_sessions: false, ..no_model() };
        let (h, link) = started_with(&off, &root, Session::Last, true);
        let mut e = engine_with(off, &link);
        takes(&mut e, h.say_with("like [Image 1]", &[(1, Arc::from([0xFF, 0xD8, 7]))]));
        reads(&mut e, "tell");
        talked(&h, &mut e);
        let id = h.session().0;
        h.rewind(look_of_text(&h, "how is it going?")).unwrap();
        takes(&mut e, h.say("and again [Image 1]"));
        assert!(h.session().0 != id && !root.exists());
        assert_eq!(said_texts(&e), ["like [Image 1]", "watch the log", "and again [Image 1]"]);
        assert!(!texts(&h).iter().any(|t| t == "how is it going?") && texts(&h).iter().any(|t| t == "watch the log"));
        assert!(link.store(|s| s.image(1)).is_some() && h.next_image() == 2);
        assert!(request(&e).contains("The user rewound this conversation"));
        // A look that isn't there.
        takes(&mut e, h.rewind(7));
        assert!(texts(&h).last().unwrap().contains("Couldn’t go back") && said_texts(&e).len() == 3 && !link.leaving());
    }

    /// A plan waits for you to come back to its app, what you write doesn't.
    #[test]
    fn a_message_ends_the_wait_for_the_app() {
        let root = Temp::new("ambient-wait-ends");
        let (h, link) = started_with(&no_model(), &root, Session::New, false);
        let mut e = engine(&link);
        // No app of that number is ever in front.
        e.ctx.pid = i32::MAX;
        let waited = e.wait_for_quiet(Duration::from_millis(200));
        assert_eq!(waited, Err(Some("timed out waiting for the target app")));
        h.say("why that one?").unwrap();
        let t = Instant::now();
        assert_eq!(e.wait_for_quiet(Duration::from_secs(10)), Ok(()));
        assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
        assert_eq!(e.inbox.len(), 1, "it is still to be read");
    }

    /// The model asks for the screen while you're busy in Cube's window: it
    /// gets it once you're still, unless that takes too long or you write.
    #[test]
    fn a_switch_waits_until_you_are_still() {
        let now = Instant::now();
        let by = now + SWITCH_WITHIN;
        assert_eq!(once_still(by, now, false), Some(Run::WhenStill(by)));
        assert_eq!(once_still(by, now, true), Some(Run::Switch(by)));
        let late = by + Duration::from_millis(1);
        assert_eq!((once_still(by, late, true), once_still(by, late, false)), (None, None));
        cube!(root, _h, link, e, "still", Last);
        e.run = Some(Run::WhenStill(by));
        e.hear("wait".into(), 1, vec![]);
        assert_eq!(e.run, None);
    }

    /// Without the screen, Cube's own window in front holds nothing back:
    /// it isn't shown or logged as a hold, also when `computer` is turned off there.
    #[test]
    fn cubes_own_window_is_no_hold_without_the_screen() {
        cube!(root, h, link, e, "ready", Last);
        let holds = || h.shared.lock().log().iter().filter(|e| e.kind == Kind::Hold).map(|e| e.text.clone()).collect::<Vec<_>>();
        let state = || h.shared.lock().state.clone();
        let own = || Some(TERMINAL_IN_FRONT.to_string());
        e.hold(own());
        assert_eq!((state(), holds().len()), (State::Ready(TERMINAL_IN_FRONT.into()), 0));
        e.set_sight(Sight::Working);
        e.hold(own());
        assert_eq!(state(), State::Held(TERMINAL_IN_FRONT.into()));
        assert_eq!(holds(), [TERMINAL_IN_FRONT]);
        e.cfg.api_keys.insert(e.cfg.endpoint(), "k".into());
        let mut off = e.cfg.clone();
        off.set_tool("computer", false);
        e.apply(off);
        e.hold(own());
        assert_eq!(state(), State::Ready(TERMINAL_IN_FRONT.into()));
        e.hold(None);
        assert_eq!(state(), State::Watching);
        e.hold(own());
        assert_eq!(holds(), [TERMINAL_IN_FRONT], "coming and going says nothing");
        // Other reasons still hold, and end.
        e.hold(Some("The screen is locked".into()));
        assert_eq!(state(), State::Held("The screen is locked".into()));
        e.hold(own());
        assert_eq!(state(), State::Ready(TERMINAL_IN_FRONT.into()));
        assert_eq!(holds(), [TERMINAL_IN_FRONT, "The screen is locked", "Hold cleared"]);
    }

    #[test]
    fn compacting_is_refused_or_fails_without_changing_anything() {
        cube!(root, h, link, e, "compact-refused", Last);
        // It would say that it can't be reached, were it asked.
        e.client = Client::new("http://127.0.0.1:9/v1", "", "m");
        takes(&mut e, h.compact(None));
        assert!(texts(&h).last().unwrap().contains("nothing to compact yet"));
        talked(&h, &mut e);
        takes(&mut e, h.say("not read yet"));
        let before = whole(&mut e);
        link.set_state(State::Held(TERMINAL_IN_FRONT.into()));
        link.pause.set(true, "test");
        takes(&mut e, h.compact(Some("the names")));
        assert_eq!(texts(&h).last().unwrap(), COMPACT_PAUSED);
        link.pause.set(false, "test");
        e.cfg.budget_per_hour = 0.5;
        e.link.agents.spent(Some(1.0));
        takes(&mut e, h.compact(None));
        assert!(texts(&h).last().unwrap().contains("budget"));
        e.cfg.budget_per_hour = 0.0;
        takes(&mut e, h.compact(None));
        assert!(texts(&h).last().unwrap().starts_with("Couldn’t compact the conversation: "));
        assert_eq!(whole(&mut e), before);
        assert_eq!(h.shared.lock().state, State::Held(TERMINAL_IN_FRONT.into()));
        assert_eq!(h.shared.lock().unread, 1);
    }

    /// What you said in the turns that went is still there, and the shorter
    /// conversation is the one that opens again.
    #[test]
    fn a_compacted_conversation_keeps_what_you_said() {
        cube!(root, h, link, e, "compacted", Last);
        talked(&h, &mut e);
        let done = e.transcript.compact_now(&e.client, "sys", None, &mut |_| Ok("The log is quiet.".into())).unwrap();
        e.retired(&done.looks);
        assert_eq!((e.earlier.len(), e.heard.len(), h.shared.lock().said.len()), (2, 1, 3));
        reopen!(root, h, link, e);
        let r = request(&e);
        assert!(r.contains("The log is quiet.") && r.contains("Earlier, the user said:") && r.contains("watch the log") && r.contains("and the mail"), "{r}");
        assert_eq!((e.transcript.looks().count(), h.shared.lock().said.len()), (1, 3));
    }

    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn compacting_asks_the_model_and_pausing_cancels_it() {
        cube!(root, h, link, e, "compact-asks", Last);
        talked(&h, &mut e);
        let (pause, hangs) = (link.pause.clone(), AtomicBool::new(true));
        let fake = Fake::new(move |_| {
            if hangs.swap(false, Ordering::SeqCst) {
                pause.set(true, "test");
                return Answer::Silence;
            }
            Answer::Words("The log is quiet.")
        });
        e.client = link.client(&fake.config("m"));
        let before = whole(&mut e);
        takes(&mut e, h.compact(None));
        assert!(texts(&h).last().unwrap().contains("Cancelled compacting"), "{:?}", texts(&h));
        assert_eq!(whole(&mut e), before);
        link.pause.set(false, "test");
        takes(&mut e, h.compact(Some("the file names")));
        let log = texts(&h);
        assert!(log.last().unwrap().starts_with("Compacted the conversation from ") && log.last().unwrap().ends_with(" tokens"), "{log:?}");
        assert!(fake::told(fake.asked().last().unwrap()).contains("the file names"));
        assert_eq!((e.transcript.looks().count(), h.shared.lock().spent_hour), (1, 0.01));
    }

    /// A reply that leaves only you to go on is followed by a message for you,
    /// which stays out of the conversation; what you write comes first.
    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn a_reply_is_followed_by_a_suggested_message() {
        cube!(root, h, link, e, "suggests", Last);
        link.pause.set(false, "test");
        let (go, answer) = std::sync::mpsc::channel::<()>();
        let answer = Mutex::new(answer);
        let fake = Fake::new(move |_| {
            let _ = answer.lock().unwrap().recv();
            Answer::Words("\"Any gaps left?\"")
        });
        e.cfg.endpoint = fake.url.clone();
        e.client = link.client(&fake.config("m"));
        e.sent = Some(("sys".into(), json!([])));
        let shown = || h.shared.lock().suggestion.clone();
        takes(&mut e, h.say("fix the build"));
        reads(&mut e, "tell");
        (e.replied, e.follow_up) = (true, false);
        // Nobody would see it.
        e.suggest();
        assert!(!e.replied && e.suggesting.is_none());
        h.shared.lock().suggests = true;
        // A wake moves things on without you.
        e.replied = true;
        e.wake = Some(Wake { due: now_ms() + 60_000, check: String::new(), late: false });
        e.suggest();
        assert!(e.replied && e.suggesting.is_none());
        e.wake = None;
        let before = request(&e);
        e.suggest();
        fake::until("it asks", || !fake.asked().is_empty());
        let sent = fake::told(&fake.asked()[0]);
        assert!(sent.contains("fix the build") && sent.contains("Write their next message"), "{sent}");
        go.send(()).unwrap();
        fake::until("the answer", || h.shared.lock().spent_hour > 0.0);
        assert_eq!(shown().as_deref(), Some("Any gaps left?"));
        assert_eq!(request(&e), before);
        assert!(!e.replied, "one for each reply");
        h.say("and the tests").unwrap();
        assert_eq!(shown(), None);
        e.handle_cmds();
        // You write while the next is on its way: it doesn't show.
        reads(&mut e, "tell");
        (e.replied, e.follow_up) = (true, false);
        e.suggest();
        fake::until("it asks again", || fake.asked().len() == 2);
        let stop = e.suggesting.clone().unwrap();
        takes(&mut e, h.say("never mind"));
        assert!(stop.load(Ordering::SeqCst) && !e.replied);
        go.send(()).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(shown(), None);
    }

    #[test]
    fn only_a_message_is_suggested() {
        assert_eq!(suggestion("\n “Run the tests too” \nBecause they changed.").as_deref(), Some("Run the tests too"));
        assert_eq!(suggestion("Don't stop at 'main'").as_deref(), Some("Don't stop at 'main'"));
        for no in ["", " \n", "\"\"", "/clear", &"long ".repeat(60)] {
            assert_eq!(suggestion(no), None, "{no}");
        }
    }

    #[test]
    fn a_second_cube_gets_a_session_of_its_own() {
        cube!(root, h, link, e, "two", Last);
        takes(&mut e, h.say("mine"));
        let (h2, link2) = started(&root, Session::Last);
        assert_ne!(h.session().0, h2.session().0);
        assert!(texts(&h2).iter().any(|t| t.contains("another Cube has your last one open")));
        let e2 = engine(&link2);
        assert!(e2.said().is_empty());
    }

    /// Runs `engine`'s side as `main_loop` and `follow_takers` do, until its session moved.
    fn hands_over(h: &Handle, e: &mut Engine, id: &str) {
        let t = Instant::now();
        while h.session().0 == id {
            assert!(t.elapsed() < Duration::from_secs(10), "it never moved");
            notice_taker(&h.shared, &h.tx, &e.link.wanted);
            e.handle_cmds();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn opening_a_session_another_cube_has_moves_it() {
        cube!(root, h, link, e, "moves", Last);
        talked(&h, &mut e);
        let a = h.session();
        let (said, turns, unread) = (said_texts(&e), e.transcript.looks().count(), e.unread().len());
        // A command still running stops, and the model hears of it there.
        e.job = Some(until_halted());
        let (go, at, id) = (std::sync::mpsc::channel(), root.clone(), a.0.clone());
        let other = std::thread::spawn(move || {
            let (h2, link2) = started(&at, Session::Last);
            let mut e2 = engine(&link2);
            h2.open_session(&id).unwrap();
            // Sent while it waits: for the session it asked for.
            h2.say("from over here").unwrap();
            e2.handle_cmds();
            assert!(request(&e2).contains("has ended"));
            let got = (h2.session(), said_texts(&e2), e2.transcript.looks().count(), e2.unread().len(), link2.pause.is_on());
            go.0.send(()).unwrap();
            got
        });
        hands_over(&h, &mut e, &a.0);
        go.1.recv().unwrap();
        let (session, said2, turns2, unread2, paused) = other.join().unwrap();
        assert_eq!((session, turns2, unread2, paused), (a.clone(), turns, unread + 1, true));
        assert_eq!((&said2[..said.len()], said2.last().unwrap().as_str()), (&said[..], "from over here"));
        // The one that had it goes on in a new session, and says why.
        assert!(e.said().is_empty() && !link.wanted() && !link.leaving() && !link.pause.is_on());
        assert!(texts(&h).last().unwrap().contains("was opened in another Cube"));
        takes(&mut e, h.say("something else"));
        assert_eq!((h.session().1.as_str(), said_texts(&e)), ("something else", vec!["something else".to_string()]));
        // And can have it back.
        takes(&mut e, h.open_session(&a.0));
        assert_eq!((h.session().0, said_texts(&e)), (a.0, said2));
    }

    /// The Cube that asks doesn't wait for the model, and what it was asked
    /// to read is still unread.
    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn a_session_moves_during_a_model_call() {
        cube!(root, h, link, e, "moves-thinking", Last);
        takes(&mut e, h.say("read my mail"));
        let a = h.session();
        // It takes the request and never answers.
        let (board, tx, wanted, ask) = (h.shared.clone(), h.tx.clone(), link.wanted.clone(), root.join(&a.0).join("take"));
        let fake = Fake::new(move |_| {
            std::thread::sleep(Duration::from_millis(100));
            std::fs::write(&ask, "").unwrap();
            notice_taker(&board, &tx, &wanted);
            Answer::Silence
        });
        let mut cfg = fake.config("m");
        cfg.set_tool("computer", false);
        e.client = link.client(&cfg);
        e.cfg = cfg;
        let t = Instant::now();
        e.chat("test").unwrap();
        assert!(t.elapsed() < Duration::from_secs(2) && link.wanted() && e.unread().len() == 1);
        e.handle_cmds();
        assert!(h.session().0 != a.0 && !link.wanted() && e.said().is_empty());
        let (h2, link2) = started(&root, Session::Id(a.0.clone()));
        let e2 = engine(&link2);
        assert_eq!((h2.session(), e2.unread().len()), (a, 1));
    }

    #[test]
    fn two_cubes_can_swap_sessions() {
        let root = Temp::new("ambient-swap");
        let cubes = ["one", "two"].map(|name| {
            let (h, link) = started(&root, Session::New);
            h.say(name).unwrap();
            let mut e = engine(&link);
            e.handle_cmds();
            let id = h.session().0;
            drop(e);
            (h, link, id, name)
        });
        let ids = [cubes[1].2.clone(), cubes[0].2.clone()];
        let both = Arc::new(std::sync::Barrier::new(2));
        let t = Instant::now();
        let swaps: Vec<_> = cubes.into_iter().zip(ids).map(|((h, link, _, name), other)| {
            let (root, both) = (root.clone(), both.clone());
            std::thread::spawn(move || {
                // Its engine again, on this thread.
                link.close();
                drop((h, link));
                let own = sessions::list(&root).into_iter().find(|s| s.title == name).unwrap().id;
                let (h, link) = started(&root, Session::Id(own));
                let mut e = engine(&link);
                both.wait();
                h.open_session(&other).unwrap();
                takes(&mut e, h.say("sent meanwhile"));
                let got = (h.session().0 == other, said_texts(&e));
                both.wait();
                got
            })
        }).collect();
        let got: Vec<_> = swaps.into_iter().map(|s| s.join().unwrap()).collect();
        assert_eq!(got, [(true, vec!["two".to_string(), "sent meanwhile".into()]), (true, vec!["one".to_string(), "sent meanwhile".into()])]);
        assert!(t.elapsed() < Duration::from_secs(10) && sessions::list(&root).len() == 2);
    }

    /// What can't be saved, or is no longer asked for, stays where it is.
    #[test]
    fn a_session_stays_unless_it_can_move_whole() {
        cube!(root, h, link, e, "stays", Last);
        takes(&mut e, h.say("one"));
        let a = h.session();
        let ask = root.join(&a.0).join("take");
        std::fs::write(&ask, "").unwrap();
        notice_taker(&h.shared, &h.tx, &link.wanted);
        h.say("two").unwrap();
        // The other one gave up.
        std::fs::remove_file(&ask).unwrap();
        e.handle_cmds();
        assert_eq!((h.session(), said_texts(&e).len(), link.wanted(), link.leaving()), (a.clone(), 2, false, false));
        // Saving is turned off before the engine gets to it.
        std::fs::write(&ask, "").unwrap();
        notice_taker(&h.shared, &h.tx, &link.wanted);
        link.store(|s| s.set_on(false));
        e.handle_cmds();
        assert!(h.session() == a && !ask.exists() && !link.wanted() && !link.leaving());
    }

    #[test]
    fn a_draft_waits_in_its_session() {
        let root = Temp::new("ambient-draft");
        let (h, link) = started(&root, Session::Last);
        h.keep_draft("half a thou", &[], false);
        assert!(!root.exists(), "quitting on purpose makes no session of it");
        let jpeg: Arc<[u8]> = Arc::from(&b"jpeg"[..]);
        h.keep_draft("look at [Image 1]", &[(1, jpeg.clone())], true);
        assert!(h.session().1.starts_with("look at"));
        link.close();
        drop((h, link));
        let (h, link) = started(&root, Session::Last);
        assert_eq!((h.take_draft().as_deref(), h.take_draft()), (Some("look at [Image 1]"), None));
        assert!(link.store(|s| s.image(1)) == Some(jpeg) && h.shared.lock().said.is_empty());
    }

    /// Without a key no engine runs, but the session still moves, with what
    /// was sent and never taken in.
    #[test]
    fn a_session_moves_without_an_engine() {
        let root = Temp::new("ambient-moves-parked");
        let (h, link) = started(&root, Session::Last);
        h.say("read my mail").unwrap();
        let a = h.session();
        link.deferred.lock().unwrap().extend(link.rx.try_iter());
        std::fs::write(root.join(&a.0).join("take"), "").unwrap();
        notice_taker(&h.shared, &h.tx, &link.wanted);
        assert!(link.wanted() && link.leaving());
        h.say("for the new one").unwrap();
        let Ok(Cmd::HandOver { id, asked }) = link.rx.try_recv() else { panic!("asked for") };
        link.hand_over_parked(&id, asked);
        assert_eq!((h.session().1.as_str(), link.wanted()), ("for the new one", false));
        assert!(texts(&h).contains(&"for the new one".to_string()) && !texts(&h).contains(&"read my mail".to_string()));
        assert_eq!(h.shared.lock().sent.len(), 1);
        let (h2, link2) = started(&root, Session::Id(a.0.clone()));
        let e2 = engine(&link2);
        assert_eq!((h2.session(), said_texts(&e2)), (a, vec!["read my mail".to_string()]));
    }

    #[test]
    fn an_older_cubes_files_go_once_they_are_a_session() {
        let root = Temp::new("ambient-older");
        let dir = root.parent().unwrap();
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("said.json"), r#"[["14:02:11","watch my mail"]]"#).unwrap();
        std::fs::write(dir.join("ended.json"), r#""all read""#).unwrap();
        cube!(root, h, link, e, Last);
        assert_eq!((e.ended.as_deref(), e.said().len(), e.transcript.head.as_str()), (Some("all read"), 1, "Earlier, the user said:\n[14:02:11] watch my mail"));
        assert!(!dir.join("said.json").exists() && !dir.join("ended.json").exists());
    }

    #[test]
    fn unsaved_sessions_leave_nothing_until_saving_is_on() {
        let root = Temp::new("ambient-off");
        let off = Config { save_sessions: false, ..no_model() };
        let (h, link) = started_with(&off, &root, Session::Last, true);
        let mut e = engine_with(off.clone(), &link);
        takes(&mut e, h.say("private"));
        reads(&mut e, "tell");
        assert!(!root.exists());
        let mut on = Config { save_sessions: true, ..off };
        on.api_keys.insert(on.endpoint(), "k".into());
        e.apply(on);
        reopen!(root, h, link, e);
        assert!(request(&e).contains("private") && e.said().len() == 1);
    }

    /// An answer names its approval: one for an approval that has closed
    /// (answered in another app, or timed out) never answers the next.
    #[test]
    fn a_stale_answer_is_dropped() {
        let (h, link) = linked();
        h.tx.send(Cmd::Answer(1, 'y')).unwrap();
        assert_eq!(link.ask(ApprovalScope::ShellCommand, "first?", false), Some('y'));
        assert!(link.shared.lock().pending.is_none());
        // A second app's late answer to the first, then the answer to the second.
        h.tx.send(Cmd::Answer(1, 'y')).unwrap();
        h.tx.send(Cmd::Answer(2, 'n')).unwrap();
        assert_eq!(link.ask(ApprovalScope::ShellCommand, "second?", false), Some('n'));
        assert!(link.next_cmd().is_none(), "the stale answer isn't kept for later");
    }

    /// Pausing closes an approval with no answer, and that isn't a decline.
    #[test]
    fn no_answer_is_not_a_decline() {
        let (_h, link) = linked();
        link.pause.set(true, "test");
        assert_eq!(link.ask(ApprovalScope::ShellCommand, "click?", false), None);
        let c = Client::new("http://localhost:5000/v1", "", "m");
        let mut t = Transcript::new("", cube_llm::Ttl::Hour);
        t.push(&c, Look::default(), &said("computer", json!({}), ""));
        not_approved(&mut t, "the shell command");
        let heard = json!(t.messages(&c, "sys", &Look::default())).to_string();
        assert!(heard.contains("got no answer") && !heard.contains("The user declined"), "{heard}");
    }

    /// What you write is seen before the engine takes it in: that is what
    /// stops a plan made before it.
    #[test]
    fn a_message_is_seen_while_the_engine_is_busy() {
        let (h, link) = linked();
        assert!(!link.wrote());
        h.run("").unwrap();
        assert!(!link.wrote(), "a run says nothing new");
        h.say("not that one").unwrap();
        assert!(link.wrote());
    }

    #[test]
    fn a_wake_is_read_in_a_chat() {
        let mut wake = Wake { due: now_ms(), check: "remind them of the call".into(), late: false };
        let at = wake.at();
        let look = chat_look(&[], Some(&wake.says()), TERMINAL_IN_FRONT, &["computer", crate::tools::NAME], None);
        assert!(look.text.contains(&format!("Your wake for {at} is due: remind them of the call.")), "{}", look.text);
        assert!(!look.text.contains("result above") && look.jpeg.is_none());
        wake.late = true;
        assert!(wake.says().contains("late: remind them of the call"));
    }

    /// What you do in an app while a command runs isn't shown for its result.
    #[test]
    fn a_result_read_while_you_are_busy_brings_no_screenshot() {
        let look = busy_look(&["computer", "shell"]);
        assert!(look.jpeg.is_none() && look.detail.is_empty());
        assert!(look.text.contains("Go on from the result above."));
    }

    /// Whoever sends it, an answer is one of the approval's keys or no.
    #[test]
    fn an_answer_it_does_not_offer_declines() {
        let (h, link) = linked();
        h.tx.send(Cmd::Answer(1, 'x')).unwrap();
        assert_eq!(link.ask(ApprovalScope::ShellCommand, "ls?", false), Some('n'));
        h.tx.send(Cmd::Answer(2, 'S')).unwrap();
        assert_eq!(link.ask(ApprovalScope::ShellCommand, "ls?", false), Some('s'));
        h.tx.send(Cmd::Answer(3, 'Y')).unwrap();
        assert_eq!(link.ask(ApprovalScope::ShellCommand, "batch?", false), Some('y'));
    }

    /// A frontend's commands follow the same rules whoever sends them.
    #[test]
    fn the_handle_checks_what_it_sends() {
        let (h, rx) = channel();
        assert_eq!(h.answer(5, 'y'), Err("approval 5 isn't open".into()), "never kept for the next");
        h.shared.lock().pending = Some(Approval { id: 5, scope: ApprovalScope::ShellCommand, question: "Send?".into(), agent: None });
        assert_eq!(h.answer(4, 'y'), Err("approval 4 isn't open".into()));
        assert_eq!(h.answer(5, 'x'), Err("the choice must be one of 'y', 's', 'n'".into()));
        h.answer(5, 'Y').unwrap();
        assert!(matches!(rx.try_recv(), Ok(Cmd::Answer(5, 'y'))));
        assert_eq!(h.say("   "), Ok(false));
        assert!(rx.try_recv().is_err(), "blank says nothing");
        h.input("  hello  ").unwrap();
        assert!(matches!(rx.try_recv(), Ok(Cmd::Say(t, ..)) if t == "hello"));
        assert_eq!(h.shared.lock().sent.len(), 1, "shown as sent at once");
        assert_eq!(h.reply("Notes"), Err("no question is open".into()));
        h.shared.lock().state = State::Question("Which app?".into());
        h.input("Notes").unwrap();
        assert!(matches!(rx.try_recv(), Ok(Cmd::Reply(t, _)) if t == "Notes"), "with a question open, input answers it");
    }

    /// However you write it, a secret goes no further than `Handle`: not to
    /// the engine, the log or the disk.
    #[test]
    fn a_secret_you_write_is_hidden_before_anything_has_it() {
        let root = std::env::temp_dir().join(format!("cube-hide-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (h, rx) = channel();
        *h.shared.lock().store() = Store::new(&root, true);
        let key = |n| format!("ghp_{}", secrets::tests::made_up(n, 36));
        let keys: Vec<String> = (100..107).map(key).collect();
        h.say(&format!("deploy with {}", keys[0])).unwrap();
        h.run(&format!("now with {}", keys[1])).unwrap();
        h.shared.lock().state = State::Question("Which one?".into());
        h.input(&keys[2]).unwrap();
        h.compact(Some(&keys[3])).unwrap();
        h.keep_draft(&format!("or {}", keys[4]), &[], true);
        let id = h.shared.lock().store().id().to_string();
        h.rename_session(&id, &keys[5]).unwrap();
        let sent: Vec<String> = rx.try_iter().map(|c| match c {
            Cmd::Say(t, ..) | Cmd::Run(Some(t), ..) | Cmd::Reply(t, _) | Cmd::Compact(Some(t)) => t,
            _ => panic!("something else"),
        }).collect();
        assert!(sent.len() == 4 && sent.iter().all(|t| t.contains("CUBE_SECRET_GITHUB_TOKEN_")), "{sent:?}");
        let shown: String = h.shared.lock().log().iter().map(|e| e.text.clone()).collect();
        let (mut saved, mut left) = (String::new(), vec![root.clone()]);
        while let Some(p) = left.pop() {
            match std::fs::read_dir(&p) {
                Ok(d) => left.extend(d.flatten().map(|e| e.path())),
                Err(_) => saved += &String::from_utf8_lossy(&std::fs::read(&p).unwrap_or_default()),
            }
        }
        assert!(shown.contains("CUBE_SECRET_") && saved.contains("CUBE_SECRET_"), "{shown}\n{saved}");
        for k in &keys {
            assert!(!sent.concat().contains(k) && !shown.contains(k) && !saved.contains(k));
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A run carries what you wrote, or with nothing typed runs what you
    /// said before: never nothing at all.
    #[test]
    fn a_run_needs_something_to_run() {
        let (h, rx) = channel();
        assert_eq!(h.run("  "), Ok(false), "nothing said yet");
        assert!(rx.try_recv().is_err());
        assert_eq!(h.run(" open my mail "), Ok(true));
        assert!(matches!(rx.try_recv(), Ok(Cmd::Run(Some(t), ..)) if t == "open my mail"));
        let s = h.shared.lock();
        assert_eq!((s.sent.len(), s.log().back().map(|e| e.kind)), (1, Some(Kind::User)), "shown as sent at once");
        drop(s);
        assert_eq!(h.run(""), Ok(true));
        assert!(matches!(rx.try_recv(), Ok(Cmd::Run(None, ..))));
    }

    #[test]
    fn scaling_alone_is_no_change() {
        let bounds = ax::Rect { x: 0.0, y: 0.0, w: 1440.0, h: 900.0 };
        let shot = |f: &dyn Fn(usize, usize) -> u8| Frame::new(1440, 900, (0..900).flat_map(|y| (0..1440).map(move |x| (x, y))).flat_map(|(x, y)| [f(x, y); 4]).collect(), bounds);
        // Fine stripes: averaged here, picked every other pixel by the system.
        let page = shot(&|x, _| if x % 2 == 0 { 255 } else { 0 });
        let system = Frame::new(720, 450, vec![255; 720 * 450 * 4], bounds);
        let mut w = Watch::default();
        w.look_at(&page);
        assert!(watch_change(w.seen.as_ref(), w.looked.as_ref(), &system, CHANGED).1, "it looks changed small");
        assert!(!w.confirms(&page, CHANGED));
        let dialog = shot(&|x, y| if (400..800).contains(&x) && (300..600).contains(&y) { 228 } else if x % 2 == 0 { 255 } else { 0 });
        assert!(w.confirms(&dialog, CHANGED));
        // A baseline captured small needs no second opinion.
        (w.looked, w.scaled) = (Some(system), false);
        assert!(w.confirms(&page, CHANGED));
    }

    /// Without an engine (no API key), what you say waits for it: it was
    /// shown as sent, so it must reach the engine once settings fix it.
    #[test]
    fn what_you_say_waits_for_an_engine() {
        let (h, link) = linked();
        h.say("open my mail").unwrap();
        h.run("now").unwrap();
        h.new_session().unwrap();
        h.quit();
        let cfg = Config { settings_only: true, ..Config::default() };
        let root = Temp::new("ambient-waits");
        run_until_quit(cfg, &link, &Start { paused: true, session: Session::Last, root: root.clone() });
        assert!(matches!(h.shared.lock().state, State::Unavailable(_)));
        assert!(matches!(link.next_cmd(), Some(Cmd::Say(t, ..)) if t == "open my mail"));
        assert!(matches!(link.next_cmd(), Some(Cmd::Run(Some(t), ..)) if t == "now"));
        assert!(matches!(link.next_cmd(), Some(Cmd::New(_))));
        assert!(link.next_cmd().is_none());
    }

    /// Reasoning is shown as it comes, then once in the log, streamed or not.
    #[test]
    fn reasoning_ends_in_the_log() {
        let mut s = Shared::default();
        s.thinking.add("\n");
        assert!(s.thinking.entry().is_none(), "nothing to read yet");
        s.end_thinking(Some(""));
        assert!(s.log().is_empty());
        s.thinking.add("A dia");
        s.thinking.add("log.");
        assert_eq!(s.thinking.entry().unwrap().text, "A dialog.");
        s.end_thinking(Some("A dialog."));
        s.end_thinking(Some("Came whole."));
        s.thinking.add("Broke o");
        s.end_thinking(None);
        s.end_thinking(None);
        assert!(s.thinking.entry().is_none() && s.log().iter().all(|e| e.kind == Kind::Thought));
        assert_eq!(s.log().iter().map(|e| e.text.as_str()).collect::<Vec<_>>(), ["A dialog.", "Came whole.", "Broke o"]);
        s.thinking.add("of the session before");
        s.show_session(vec![], s.log_end());
        assert!(s.thinking.entry().is_none());
    }

    /// Readers tell what changed by the version: every write counts, reads don't.
    #[test]
    fn the_board_counts_changes() {
        let b = Board::default();
        let v = b.version();
        let _ = b.lock().state.clone();
        assert_eq!(b.version(), v, "a read isn't a change");
        b.lock().front = "Notes".into();
        assert_eq!(b.version(), v + 1);
        b.lock().push_log(Entry::new(clock(), Kind::Info, "hi"));
        assert_eq!(b.version(), v + 2);
        b.touch();
        assert_eq!(b.version(), v + 3);
        b.lock().pause.clone().set(true, "an app");
        assert_eq!(b.version(), v + 4, "a pause shows at once");
    }

    /// Once every `Handle` is gone, nothing can steer the engine: it quits.
    #[test]
    fn the_engine_quits_without_handles() {
        let (h, link) = linked();
        assert!(link.next_cmd().is_none());
        drop(h);
        assert!(matches!(link.next_cmd(), Some(Cmd::Quit)));
    }

    /// The log keeps the newest entries; their numbers stay.
    #[test]
    fn the_log_numbers_its_entries() {
        let mut s = Shared::default();
        for i in 0..LOG_KEPT + 3 {
            s.push_log(Entry::new(clock(), Kind::Info, i.to_string()));
        }
        assert_eq!((s.log().len(), s.log_dropped(), s.log_end()), (LOG_KEPT, 3, LOG_KEPT as u64 + 3));
        let (n, e) = s.entries_from(0).next().unwrap();
        assert_eq!((n, e.text.as_str()), (3, "3"), "the dropped ones are gone");
    }

    /// Cleared, nothing is left but the spending and what you sent since.
    #[test]
    fn clearing_starts_fresh() {
        let entry = |kind, text: &str| Entry::new(clock(), kind, text);
        let mut s = Shared { looks: 3, commands: 2, action_batches: 1, note: "a page".into(), context: Some((9_000, 32_000)), spent_hour: 0.2, ..Shared::default() };
        s.push_log(entry(Kind::User, "old"));
        s.push_log(entry(Kind::Look, "a page"));
        let asked = s.log_end();
        s.push_log(entry(Kind::Look, "one that was under way"));
        s.show_session(vec![], s.sent_since(asked));
        assert_eq!((s.log().len(), s.log_end()), (0, 3), "numbers go on");
        assert_eq!((s.looks, s.commands, s.action_batches, s.note.as_str(), s.context, s.spent_hour), (0, 0, 0, "", None, 0.2));
        let asked = s.log_end();
        s.push_log(entry(Kind::Look, "another"));
        s.push_log(entry(Kind::User, "new"));
        s.show_session(vec![], s.sent_since(asked));
        let shown = |s: &Shared| s.entries_from(0).map(|(n, e)| (n, e.text.clone())).collect::<Vec<_>>();
        assert_eq!(shown(&s), [(4, "new".to_string())]);
        // An older session's log comes before it, under numbers no reader has seen.
        let old = Entry { restored: true, ..entry(Kind::Tell, "from last week") };
        s.show_session(vec![old], s.sent_since(asked));
        assert_eq!(shown(&s), [(5, "from last week".to_string()), (6, "new".to_string())]);
    }

    /// Notifications skip what a connected app shows; its pid is Cube's own.
    #[test]
    fn connected_apps() {
        let (_h, link) = linked();
        assert!(!link.shown_by_app(Notice::Reply) && link.app_pids().is_empty());
        link.frontends.lock().unwrap().push(Frontend { id: 1, pid: Some(42), shows: vec![Notice::Reply], ..Default::default() });
        link.frontends.lock().unwrap().push(Frontend { id: 2, ..Default::default() });
        assert!(link.shown_by_app(Notice::Reply) && !link.shown_by_app(Notice::Approval));
        assert_eq!(link.app_pids(), [42]);
    }

    fn a_character(name: &str, expressions: &[&str]) -> Character {
        Character { name: name.into(), persona: format!("{name} is a pet."), expressions: expressions.iter().map(|e| e.to_string()).collect() }
    }

    /// The last pet to say hello has the word, and gives it back as it leaves.
    /// None of them makes the engine do anything.
    #[test]
    fn the_last_character_has_the_word() {
        let (h, link) = linked();
        let name = || link.character().map(|c| c.name);
        assert_eq!(name(), None);
        let pet = |id, character| Frontend { id, character, ..Default::default() };
        h.frontends.lock().unwrap().push(pet(1, Some(a_character("Rex", &[]))));
        h.frontends.lock().unwrap().push(pet(2, Some(a_character("Mia", &[]))));
        h.frontends.lock().unwrap().push(pet(3, None));
        assert_eq!(name().as_deref(), Some("Mia"), "an app without one takes nothing over");
        h.frontends.lock().unwrap().retain(|f| f.id != 2);
        assert_eq!(name().as_deref(), Some("Rex"));
        h.frontends.lock().unwrap().clear();
        assert_eq!(name(), None);
        assert!(link.next_cmd().is_none(), "no look, and an ended conversation stays ended");
    }

    /// The model hears of each change once: not of a pet that restarted, or
    /// whose persona was edited, since the last call.
    #[test]
    fn a_takeover_is_told_once() {
        let (rex, mia) = (a_character("Rex", &[]), a_character("Mia", &[]));
        assert_eq!(takeover(None, None), None);
        assert_eq!(takeover(Some(&rex), Some(&rex)), None);
        assert_eq!(takeover(Some(&rex), Some(&Character { persona: "Older now.".into(), ..rex.clone() })), None);
        for (was, now) in [(None, Some(&rex)), (Some(&rex), Some(&mia)), (Some(&mia), None)] {
            assert!(takeover(was, now).is_some());
        }
    }

    /// Messages and questions take an expression only if the pet lists some;
    /// nothing else in the schema changes. One it didn't list isn't passed on.
    #[test]
    fn expressions_come_from_the_pets_list() {
        let on: Vec<&str> = crate::config::TOOLS.iter().map(|t| t.0).collect();
        let plain = schemas(&on, Scope::Window);
        let rex = a_character("Rex", &["glad", "Sad"]);
        assert_eq!(tools(&on, Scope::Window, Some(&a_character("Mia", &[])), "/scratch".as_ref(), &Access::default()), plain);
        for (with, without) in tools(&on, Scope::Window, Some(&rex), "/scratch".as_ref(), &Access::default()).as_array().unwrap().iter().zip(plain.as_array().unwrap()) {
            let f = &with["function"];
            if f["name"] == "ask" {
                assert_eq!(f["parameters"]["properties"]["expression"]["enum"], json!(["glad", "Sad"]));
                assert!(f["parameters"]["required"].as_array().unwrap().contains(&json!("expression")));
            } else {
                assert_eq!(with, without);
            }
        }
        let face = |args: Value| rex.expression(&args);
        assert_eq!(face(json!({"expression": "glad"})).as_deref(), Some("glad"));
        assert_eq!(face(json!({"expression": " sad "})).as_deref(), Some("Sad"), "as the pet spells it");
        assert_eq!((face(json!({"expression": "smug"})), face(json!({}))), (None, None));
    }

    /// Any thread can flip the switch; the model client and the TUI see it at once.
    #[test]
    fn pause_is_a_switch_anyone_flips() {
        let p = Pause::default();
        assert!(p.toggle("Esc in Cube") && p.is_on() && p.how() == "Esc in Cube");
        assert!(!p.set(true, "again"), "already on");
        assert_eq!(p.how(), "Esc in Cube");
        assert!(p.set(false, "gesture") && !p.is_on() && p.how() == "gesture");
        assert!(p.toggle("x") && p.is_on());
    }

    /// The header shows a pause or resume the moment you ask for it.
    #[test]
    fn shown_state_runs_ahead_of_the_engine() {
        let mut s = Shared { state: State::Looking("the window"), ..Default::default() };
        assert_eq!(s.shown_state(), State::Looking("the window"));
        s.pause.toggle("Esc in Cube");
        assert_eq!(s.shown_state(), State::Pausing);
        s.state = State::Paused("Esc in Cube".into());
        assert_eq!(s.shown_state(), State::Paused("Esc in Cube".into()));
        s.pause.toggle("Esc in Cube");
        assert_eq!(s.shown_state(), State::Resuming);
        s.state = State::Watching;
        assert_eq!(s.shown_state(), State::Watching);
        s.pause.toggle("x");
        s.state = State::Unavailable("no key".into());
        assert_eq!(s.shown_state(), State::Unavailable("no key".into()), "nothing to stop");
    }

    #[test]
    fn a_zoomed_plan_checks_both_the_target_and_the_whole_view() {
        let whole = plain(100, 100, 255);
        let zoom = screen::Zoom::from_whole(whole.bounds, agent::MAX_SIDE, [0., 0., 25., 25.]).unwrap();
        let crop = |f| zoom.crop(f, agent::MAX_SIDE).unwrap();
        let planned = crop(&whole);
        let change = |f| plan_change(&planned, &crop(f), Some((&whole, f)), [None, None]);
        assert_eq!(change(&whole), 0.0);
        let outside = painted(100, 100, [255, 0], &[[0, 50, 100, 50]]);
        assert_eq!(plan_change(&planned, &crop(&outside), None, [None, None]), 0.0);
        assert!(change(&outside) > STALE);
        let inside = painted(100, 100, [255, 0], &[[0, 0, 100, 10]]);
        assert!(plan_change(&whole, &inside, None, [None, None]) < STALE);
        assert!(change(&inside) > STALE);
    }

    /// Lab 55: a video beside the plan's target made every plan stale. What
    /// changed since the look and again a moment later is left out; a dialog
    /// that came up meanwhile still counts.
    #[test]
    fn what_moves_by_itself_does_not_make_a_plan_stale() {
        let shot = |t: u8, dialog: bool| {
            let (w, h) = (160, 100);
            let mut px = vec![0u8; w * h * 4];
            for (i, p) in px.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let x = i % w;
                let v = if x < 80 { 40 + t * 60 } else if dialog && x >= 100 { 255 } else { 0 };
                p[..3].fill(v);
            }
            Frame::new(w, h, px, ax::Rect { x: 0.0, y: 0.0, w: w as f64, h: h as f64 })
        };
        let stale = |planned: &Frame, pre: &Frame, later: &Frame| {
            let moving = screen::Moving::between((planned, pre), (pre, later));
            (plan_change(planned, pre, None, [None, None]), plan_change(planned, later, None, [moving.as_ref(), None]))
        };
        let (before, after) = stale(&shot(0, false), &shot(1, false), &shot(2, false));
        assert!(before > STALE && after == 0.0, "{before} {after}");
        let (_, after) = stale(&shot(0, false), &shot(1, true), &shot(2, true));
        assert!(after > STALE, "the dialog: {after}");
    }

    #[test]
    fn watch_tracks_small_changes_and_resets() {
        let sample = |count: usize| painted(50, 20, [0, 255], &[[0, 0, count, 1]]);
        let (a, b, c) = (sample(0), sample(2), sample(3));
        assert_eq!(watch_change(None, None, &a, CHANGED), (true, true));
        assert_eq!(watch_change(Some(&a), Some(&a), &b, CHANGED), (false, false));
        assert_eq!(watch_change(Some(&b), Some(&a), &sample(2), CHANGED), (false, false));
        assert_eq!(watch_change(Some(&b), Some(&a), &c, CHANGED), (false, true));
        assert_eq!(watch_change(Some(&c), Some(&c), &a, CHANGED), (true, true));
        assert_eq!(watch_change(Some(&a), None, &sample(0), CHANGED), (false, true));
        // While the model watches for something, less is enough.
        assert_eq!(watch_change(Some(&a), Some(&a), &b, CHANGED_WATCHING), (false, true));
    }

    /// What the user said outlasts its look: once the look is dropped, it
    /// moves to the conversation's head, the newest `USER_KEPT`.
    #[test]
    fn what_the_user_said_outlasts_its_look() {
        let said = |n: u128| (n, format!("12:00:{n:02}"), format!("say {n}"));
        let mut heard: Vec<_> = (1..=12).map(said).collect();
        let mut earlier = vec![("11:00:00".to_string(), "be brief".to_string())];
        let gone = |ids: std::ops::Range<u128>| ids.map(|id| Look { id, ..Default::default() }).collect::<Vec<_>>();
        assert!(!keep_earlier(&mut earlier, &mut heard, &gone(20..22)), "no message in those looks");
        assert!(keep_earlier(&mut earlier, &mut heard, &gone(0..4)));
        assert_eq!((earlier.len(), heard[0].0), (4, 4));
        assert!(keep_earlier(&mut earlier, &mut heard, &gone(4..12)));
        assert_eq!((earlier.last().unwrap().1.as_str(), heard.len()), ("say 11", 1));
        assert!(head(&earlier).ends_with(" 12:00:11] say 11"));
        assert_eq!(earlier[0].0, format!("{} 12:00:02", clock::date(2)), "with its date");
        assert_eq!(head(&[]), "");
    }

    fn schemas(on: &[&str], scope: Scope) -> Value {
        tools(on, scope, None, "/scratch".as_ref(), &Access::default())
    }

    #[test]
    fn an_answer_outlasts_its_look_without_repeating_the_users_message() {
        let c = Client::new("http://localhost:5000/v1", "", "m");
        let mut t = Transcript::new("", cube_llm::Ttl::Hour);
        t.fit(&c, Some(4096));
        let said = [("12:00:00".into(), "check the draft".into())];
        let look = look_of(&said, None, "Notes", "", "the window", &plain(4, 4, 255), vec![1]);
        let mut heard = vec![(look.id, said[0].0.clone(), said[0].1.clone())];
        let mut earlier = vec![];
        let call = super::tests::said("computer", json!({"note":"save draft","steps":[]}), "");
        t.push(&c, look, &call);
        t.note_user("The user answered: not yet");
        t.push(&c, Look { jpeg: Some(vec![2]), ..Default::default() }, &call);
        let done = t.compact(&c, "sys", &mut |_| Err("off".into()));
        assert!(keep_earlier(&mut earlier, &mut heard, &done.looks));
        t.head = head(&earlier);
        let messages = t.messages(&c, "sys", &Look::default());
        let text = messages[1]["content"][0]["text"].as_str().unwrap();
        assert_eq!(text.matches("check the draft").count(), 1);
        assert!(text.contains("In front: Notes") && text.contains("not yet"));
    }

    #[test]
    fn what_the_user_said_comes_first() {
        let look = look_of(&[("12:00:00".into(), "what's in front?".into())], None, "Notes · window \"x\"", "t1 OK", "the window", &plain(4, 4, 255), vec![1]);
        assert!(look.preface.ends_with("[12:00:00] what's in front?"));
        assert!(look.text.ends_with("Notes · window \"x\""));
        assert_eq!(look.detail, "t1 OK");
        let plain = look_of(&[], None, "Notes", "", "the window", &plain(4, 4, 255), vec![1]);
        assert!(plain.preface.is_empty() && plain.detail.is_empty() && plain.caption == look.caption);
    }

    #[test]
    fn a_command_that_changed_nothing_brings_no_screenshot() {
        let look = same_look_of("Other open windows: w2 Files");
        assert!(look.jpeg.is_none() && look.preface.is_empty() && look.caption.is_empty());
        assert!(look.text.contains("hasn't changed") && look.text.contains("ids still hold"), "{}", look.text);
        assert_eq!(look.detail, "Other open windows: w2 Files");
    }

    #[test]
    fn a_chat_has_no_screenshot() {
        let look = chat_look(&[("12:00:00".into(), "hi".into())], None, TERMINAL_IN_FRONT, &["computer"], None);
        assert!(look.preface.ends_with("[12:00:00] hi"));
        assert!(look.jpeg.is_none() && look.detail.is_empty() && look.caption.is_empty());
    }

    #[test]
    fn the_model_takes_the_screen_itself() {
        let text = |why, on: &[&str], windows| chat_look(&[], None, why, on, windows).text;
        for windows in [None, Some("w2 Sheets")] {
            assert!(text(NO_SCREEN, &["computer"], windows).contains("Only if the task needs the screen, call computer"));
        }
        assert!(!text(AWAY, &["computer"], None).contains("call computer"));
        let idle = |on: &[&str]| schemas(on, Scope::Window).to_string().contains("\"watch\"");
        assert!(idle(&["computer", "idle"]) && !idle(&["idle", crate::tools::NAME]), "with computer off there is nothing to watch");
    }

    /// Lab 30: only a change-look right after another change-look arms a
    /// settle look; a forced look (after acting, a wake, a message) or one
    /// change on its own doesn't.
    #[test]
    fn looks_wait_their_turn_except_after_a_step_that_worked() {
        assert!(!may_look(true, 1.0, 3.0, false), "too soon");
        assert!(may_look(true, 3.0, 3.0, false));
        assert!(may_look(true, 1.0, 3.0, true), "Cube's own step changed the view");
        assert!(!may_look(false, 1.0, 3.0, true), "you are busy");
        assert!(!may_look(false, 60.0, 3.0, false));
    }

    /// What Cube says it waits for is when `may_look` lets it look.
    #[test]
    fn says_when_it_looks_while_you_are_busy() {
        let last = Instant::now();
        let after = |secs| last + Duration::from_secs(secs);
        let mut cfg = Config { busy_look_secs: 30.0, min_look_secs: 3.0, ..Config::default() };
        assert_eq!(if_busy(Some(last), cfg.busy_look(), after(10)), IfBusy::ChecksAt(after(30)));
        assert_eq!(if_busy(Some(last), cfg.busy_look(), after(30)), IfBusy::LooksOnChange);
        assert_eq!(if_busy(None, cfg.busy_look(), last), IfBusy::LooksOnChange, "no look yet");
        cfg.min_look_secs = 60.0;
        assert_eq!(if_busy(Some(last), cfg.busy_look(), after(30)), IfBusy::ChecksAt(after(60)), "the longer one counts");
        cfg.busy_look_secs = 0.0;
        assert_eq!(if_busy(Some(last), cfg.busy_look(), after(90)), IfBusy::Waits);
        for endless in [1e19, 1e300] {
            cfg.busy_look_secs = endless;
            assert_eq!(if_busy(Some(last), cfg.busy_look(), after(90)), IfBusy::Waits);
        }
    }

    #[test]
    fn settle_only_after_a_stretch_of_change() {
        let recent = Some(Instant::now() - Duration::from_secs(6));
        assert!(in_burst(true, true, recent));
        assert!(!in_burst(false, true, recent), "a forced look");
        assert!(!in_burst(true, false, recent), "the first change after a forced look");
        assert!(!in_burst(true, true, Some(Instant::now() - BURST_GAP - Duration::from_secs(1))), "too far apart");
        assert!(!in_burst(true, true, None));
    }

    #[test]
    fn a_due_wake_is_in_the_look() {
        let look = look_of(&[], Some("Your wake for 12:10:00 is due: check the video ended"), "Firefox", "", "the window", &plain(4, 4, 255), vec![1]);
        assert!(look.text.ends_with(". Your wake for 12:10:00 is due: check the video ended. In front: Firefox"), "{}", look.text);
        let plain = look_of(&[], None, "Firefox", "", "the window", &plain(4, 4, 255), vec![1]);
        assert!(!plain.text.contains("wake"));
    }

    #[test]
    fn clock_at_reads_future_and_past() {
        let secs = |c: String| -> i64 {
            let p: Vec<i64> = c.split(':').map(|x| x.parse().unwrap()).collect();
            p[0] * 3600 + p[1] * 60 + p[2]
        };
        let now = Instant::now();
        let (later, earlier, here) = (secs(clock_at(now + Duration::from_secs(600))), secs(clock_at(now - Duration::from_secs(600))), secs(clock_at(now)));
        assert!(matches!((later - here).rem_euclid(86_400), 599..=601));
        assert!(matches!((here - earlier).rem_euclid(86_400), 599..=601));
    }

    #[test]
    fn ambient_rules_follow_enabled_tools_and_scope() {
        for scope in Scope::ALL {
            let shell = system_prompt(&[crate::tools::NAME], scope, None);
            assert!(shell.contains("call a tool or reply in words") && !shell.contains(agent::POINTING));
            assert!(!shell.contains("Use window") && !shell.contains("wake"));
            let desktop = system_prompt(&["computer"], scope, None);
            assert!(desktop.contains("call a tool or reply in words") && desktop.contains(agent::POINTING));
            assert!(!desktop.contains(agent::RULES) && !desktop.contains("tell"), "one way to write");
            let forced = system_prompt(&["computer", "idle", TELL], scope, None);
            assert!(forced.contains(agent::RULES) && forced.contains("Use tell") && !forced.contains("in words"));
            assert!(!desktop.contains(agent::ASK));
            assert_eq!(desktop.contains("Use window"), scope == Scope::Auto);
            assert_eq!(desktop.contains("the first window the user goes to"), scope == Scope::Window);
            assert!(desktop.contains("On computer,") && desktop.contains("replaces the previous"));
            let schema = schemas(&["computer"], scope).to_string();
            assert_eq!(schema.contains("window ID"), scope == Scope::Auto);
            assert!(!schema.contains("app name") && !schema.contains("display number"));
        }
    }

    /// With `computer` off nothing the model reads speaks of acting on screen.
    #[test]
    fn nothing_is_said_of_a_computer_tool_that_is_off() {
        let on: Vec<&str> = crate::config::TOOLS.iter().map(|t| t.0).filter(|t| *t != "computer").collect();
        let mut sent = vec![chat_look(&[], None, TERMINAL_IN_FRONT, &on, None).text, busy_look(&["shell"]).text];
        for scope in Scope::ALL {
            sent.push(system_prompt(&on, scope, None));
            sent.push(schemas(&on, scope).to_string());
        }
        for s in sent {
            for word in ["computer tool", "Use computer", "On computer", "esktop action", "click", "typing", "Pointer", "pixels", "zoom", " ids", "IDs", "switch"] {
                assert!(!s.contains(word), "{word:?} in {s}");
            }
        }
    }

    #[test]
    fn user_facing_calls_require_nonblank_text() {
        for (name, key) in [("ask", "question"), ("tell", "message")] {
            for args in [json!({}), json!({key:42}), json!({key:"  "})] {
                assert_eq!(missing_text(name, &args), Some(key));
            }
            assert_eq!(missing_text(name, &json!({key:"Hello"})), None);
        }
        assert_eq!(missing_text("idle", &json!({})), None);
    }

    #[test]
    fn ambient_tools_have_no_open_app() {
        let t = schemas(&Config::default().tools_on(), Scope::Window);
        let s = t.to_string();
        assert!(!s.contains("open_app"));
        let actions = agent::tests::step_actions(&t);
        assert!(actions.iter().any(|a| a == "scroll") && actions.iter().any(|a| a == "zoom"));
        let branches = t.pointer("/0/function/parameters/properties/steps/items/anyOf").unwrap().as_array().unwrap();
        assert!(branches.iter().filter(|b| b["properties"]["action"]["enum"] == json!(["scroll"])).all(|b| b["required"].to_string().contains("\"dy\"")));
        assert!(s.contains("\"idle\"") && !s.contains("\"tell\""), "words need no tool");
        let has_wake = |i: usize| t[i]["function"]["parameters"]["properties"]["wake"]["properties"]["minutes"].is_object();
        assert!(has_wake(0) && has_wake(2), "computer and idle take a wake");
        assert!(!has_wake(1), "ask doesn't");
        assert!(t.get(3).is_none(), "nothing ends the conversation");
        assert!(!s.contains("\"done\"") && !s.contains("\"shell\"") && !s.contains(crate::tools::VIEW));
        assert_eq!(t[1], agent::ask_tool());
        assert_eq!(s, schemas(&Config::default().tools_on(), Scope::Window).to_string());
    }

    /// The schema has exactly the tools that are on, in `TOOLS` order.
    #[test]
    fn ambient_tools_are_those_turned_on() {
        let names = |on: &[&str]| schemas(on, Scope::Window).as_array().unwrap().iter().map(|t| t["function"]["name"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        let mut all: Vec<&str> = crate::config::TOOLS.iter().map(|t| t.0).collect();
        let given = names(&all);
        assert_eq!(all.pop(), Some(subagent::TOOL), "it stands for three");
        all.extend([EDIT, crate::tools::VIEW, "start_agent", "message", "stop_agent"]);
        assert_eq!(given, all);
        assert_eq!(names(&["tell", "computer"]), ["computer", "tell"]);
        assert_eq!(names(&[crate::tools::NAME]), [crate::tools::NAME, EDIT, crate::tools::VIEW], "one comes with the other");
        assert!(names(&[]).is_empty());
    }

    #[test]
    fn the_same_refusal_in_a_row_reaches_the_limit() {
        let mut r = None;
        assert_eq!(count_refusal(&mut r, "shell"), 1);
        assert_eq!(count_refusal(&mut r, "shell"), 2);
        assert_eq!(count_refusal(&mut r, "ask"), 1, "another tool starts over");
        let counts: Vec<u32> = (0..REFUSALS).map(|_| count_refusal(&mut r, "ask")).collect();
        assert_eq!(counts.last(), Some(&(REFUSALS + 1)));
        assert_eq!(r, Some(("ask".into(), REFUSALS + 1)));
    }

    /// Told twice that it repeats itself, then Cube waits until you write.
    #[test]
    fn the_same_steps_over_and_over_wait_for_you() {
        cube!(root, _h, link, e, "repeats", Last);
        let frame = plain(100, 100, 0);
        let args = json!({"note":"","steps":[{"action":"click","x":50,"y":50},{"action":"type_text","text":"milk"}]});
        let did = Plan::new(&args, &[], &e.ctx).did(&[], &frame);
        for _ in 0..5 {
            e.repeats.ran(e.ctx.win.id, did.clone(), Instant::now());
        }
        for n in 1..=REFUSALS {
            // Each in a reply of its own.
            e.counted = false;
            e.act(1, &args, &Observation::default(), &frame, 0, Instant::now()).unwrap();
            assert_eq!(e.refused, Some((LOOPING.into(), n)));
        }
        e.hear("go on".into(), 1, vec![]);
        assert!(e.refused.is_none());
        assert_eq!(e.repeats.too_often(e.ctx.win.id, &did, Instant::now()), None);
    }

    /// The model hears once that it goes in circles; then Cube waits for you.
    #[test]
    fn the_same_calls_over_and_over_wait_for_you() {
        cube!(root, _h, link, e, "circles", Last);
        e.cfg.notify = false;
        let args = json!({"command": "tail -1 log"});
        let rounds = |e: &mut Engine, n| (0..n).for_each(|_| e.circles("shell", &args, Some(7), Duration::ZERO));
        rounds(&mut e, 11);
        assert!(e.refused.is_none());
        rounds(&mut e, 1);
        assert_eq!(e.refused, Some((CIRCLING.into(), REFUSALS)));
        e.hear("go on".into(), 1, vec![]);
        assert!(e.refused.is_none());
        rounds(&mut e, 11);
        assert!(e.refused.is_none(), "it starts over");
        e.refused = Some((CIRCLING.into(), REFUSALS));
        assert!(e.follow_front().is_err_and(|why| why.contains("Write to go on")));
    }

    /// A model stuck in its reply isn't asked for the same again and again.
    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn a_model_that_rambles_waits_for_you() {
        let fake = Fake::new(|_| Answer::Rambling);
        let (root, cfg) = (Temp::new("ambient-rambles"), fake.config("m"));
        let (h, link) = started_with(&cfg, &root, Session::New, false);
        let mut e = engine_with(cfg.clone(), &link);
        e.hear("hello".into(), 1, vec![]);
        assert!(e.chat(TERMINAL_IN_FRONT).is_err());
        assert_eq!((fake.asked().len(), &e.refused), (2, &Some((RAMBLING.into(), REFUSALS))));
        assert_eq!(e.inbox.len(), 1, "what you wrote is still to be read");
        {
            let s = h.shared.lock();
            let thoughts: Vec<_> = s.log().iter().filter(|e| e.kind == Kind::Thought).collect();
            assert!(thoughts.len() == 2 && thoughts.iter().all(|e| e.text.starts_with("Wait, let me check")), "one for each try");
            assert!(s.thinking.entry().is_none());
        }
        let mut other = cfg.clone();
        other.set_model(Role::Cube, "another");
        e.apply(other);
        assert!(e.refused.is_none(), "another model may do better");
        // A summary gets a second try too: without one, only a line per turn is left.
        let fake = Fake::new(|r| if fake::told(r).contains("over and over") { Answer::Words("The user said hi.") } else { Answer::Rambling });
        let client = link.client(&fake.config("m"));
        let summary = client.prose(cube_llm::Piece::Summary, &[json!({"role": "user", "content": "Sum it up."})], &json!([]));
        assert_eq!(summary.unwrap().text, "The user said hi.");
    }

    /// Words alone hand you the turn in one request, and the model has no
    /// other way to write. Where every reply has to be a call, `TELL` carries them.
    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn a_reply_is_one_request_and_one_message() {
        for forced in [false, true] {
            let fake = Fake::new(move |_| if forced { Answer::Call(TELL, json!({"message": "[Glad] It is 42."})) } else { Answer::Words("[Glad] It is 42.") });
            let (root, mut cfg) = (Temp::new("ambient-words"), fake.config("m"));
            if forced {
                cfg.set_options(Role::Cube, cube_llm::options::Options { tool_choice: cube_llm::options::ToolChoice::Forced, ..Default::default() });
            }
            let (h, link) = started_with(&cfg, &root, Session::New, false);
            link.frontends.lock().unwrap().push(Frontend { id: 1, character: Some(a_character("Rex", &["glad"])), ..Default::default() });
            let mut e = engine_with(cfg, &link);
            e.hear("which number is it?".into(), 1, vec![]);
            e.set_sight(Sight::Working);
            e.chat(NO_SCREEN).unwrap();
            assert_eq!((e.sight, e.unread_result, e.follow_up, e.ended.is_none()), (Sight::Off, false, false, true));
            let asked = fake.asked();
            assert_eq!(asked.len(), 1);
            assert_eq!(asked[0]["tools"].to_string().contains("\"tell\""), forced);
            assert_eq!(fake::told(&asked[0]).contains("Use tell"), forced);
            let s = h.shared.lock();
            let said: Vec<_> = s.log().iter().filter(|e| e.kind == Kind::Tell).map(|e| (e.text.as_str(), e.expression.as_deref())).collect();
            assert_eq!(said, [("It is 42.", Some("glad"))]);
        }
    }

    /// `idle` lets go of all that would bring the model back.
    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn idle_cancels_the_wake() {
        let fake = Fake::new(|_| Answer::Call("idle", json!({"note": "", "watch": false, "wake": {"minutes": 0, "check": ""}})));
        let (root, cfg) = (Temp::new("ambient-cancels"), fake.config("m"));
        let (h, link) = started_with(&cfg, &root, Session::New, false);
        let mut e = engine_with(cfg, &link);
        e.set_wake(&json!({"minutes": 5, "check": "the bread"}));
        assert!(e.wake.is_some() && h.shared.lock().wake.is_some());
        for told in ["is cancelled.", "No wake was set."] {
            e.hear("forget the bread".into(), 1, vec![]);
            e.set_sight(Sight::Watching);
            e.chat(NO_SCREEN).unwrap();
            assert!(e.wake.is_none() && h.shared.lock().wake.is_none() && e.sight == Sight::Off);
            assert!(request(&e).contains(told), "{}", request(&e));
        }
    }

    /// `min_look_secs` spaces out looks, not what you write. A call that
    /// failed is still not tried again at once.
    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn messages_dont_wait_for_the_time_between_looks() {
        cube!(root, h, link, e, "message-wait", Last);
        let up = Arc::new(AtomicBool::new(true));
        let serves = up.clone();
        let fake = Fake::new(move |_| if serves.load(Ordering::SeqCst) { Answer::Words("Hi.") } else { Answer::Refused(400) });
        e.apply(Config { min_look_secs: 60.0, ..fake.config("m") });
        for n in 1..=2 {
            takes(&mut e, h.say("hello"));
            e.tick().unwrap();
            assert_eq!((fake.asked().len(), e.inbox.len()), (n, 0), "answered at once");
        }
        e.tick().unwrap();
        assert_eq!(fake.asked().len(), 2, "nothing new to read");
        // Sent together, they are read together.
        takes(&mut e, h.say("one"));
        takes(&mut e, h.say("two"));
        e.tick().unwrap();
        assert_eq!((fake.asked().len(), e.inbox.len()), (3, 0));
        up.store(false, Ordering::SeqCst);
        takes(&mut e, h.say("still there?"));
        assert!(e.tick().is_err());
        let tried = fake.asked().len();
        e.tick().unwrap();
        assert_eq!((fake.asked().len(), e.inbox.len()), (tried, 1), "the next try waits");
    }

    #[test]
    fn a_message_may_start_with_a_face() {
        let rex = a_character("Rex", &["glad", "Sad"]);
        let face = |text| rex.face(text);
        assert_eq!(face("[glad] Hi."), (Some("glad".into()), "Hi."));
        assert_eq!(face(" [ sad ]\nOh."), (Some("Sad".into()), "Oh."));
        for own in ["[Image 2] shows it.", "Hi [glad]", "[glad]", "Hi."] {
            assert_eq!(face(own), (None, own));
        }
    }

    /// The model has the screen while it acts or watches, and no longer (lab 83).
    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn the_screen_goes_back_once_it_isnt_needed() {
        let fake = Fake::new(|r| match r["messages"].as_array().unwrap().last().unwrap().to_string() {
            t if t.contains("] watch it") => Answer::Call("idle", json!({"note": "waiting", "watch": true})),
            t if t.contains("] wait") => Answer::Call("idle", json!({"note": "waiting", "watch": false})),
            _ => Answer::Words("hi"),
        });
        let (root, cfg) = (Temp::new("ambient-sight"), fake.config("m"));
        let (_h, link) = started_with(&cfg, &root, Session::New, false);
        let mut e = engine_with(cfg.clone(), &link);
        let mut after = |had, text: &str| {
            e.hear(text.into(), 1, vec![]);
            assert_eq!(e.sight, Sight::Off, "each message starts without it");
            e.set_sight(had);
            e.chat(NO_SCREEN).unwrap();
            e.sight
        };
        assert_eq!(after(Sight::Working, "hello"), Sight::Off, "a reply gives it back");
        assert_eq!(after(Sight::Watching, "hello again"), Sight::Off, "from a watch too");
        assert_eq!(after(Sight::Watching, "wait"), Sight::Off);
        assert_eq!(after(Sight::Off, "watch it"), Sight::Watching);
        let mut off = cfg.clone();
        off.set_tool("computer", false);
        e.apply(off);
        assert_eq!(e.sight, Sight::Off);
        e.go(None, Instant::now(), vec![]);
        assert_eq!(e.sight, Sight::Off, "a run takes no screen with computer off");
        e.apply(cfg);
        e.go(None, Instant::now(), vec![]);
        assert_eq!(e.sight, Sight::Working);
    }

    /// Displays: the model takes the display as it is. The app you were in
    /// before stays where it is, whether the model asks or you run something.
    #[test]
    fn displays_brings_no_app_forward() {
        cube!(root, h, link, e, "displays-free", Last);
        e.cfg.api_keys.insert(e.cfg.endpoint(), "k".into());
        e.set_target(i32::MAX, "Spectacle");
        assert_eq!(h.shared.lock().target, "Spectacle");
        let displays = Config { scope: Scope::Displays, ..e.cfg.clone() };
        let window = e.cfg.clone();
        e.apply(displays);
        assert_eq!(h.shared.lock().target, "", "a run goes to no app");
        // One it worked in before is no reason to go back either.
        e.place = Some(Place { window: (i32::MAX, 7), seen: 0, acted: 0 });
        assert!(!e.looks_past_own(), "not without the screen");
        e.act_from_chat(1, &json!({"note": "open a page", "steps": [{"action": "key", "text": "ctrl+t"}]}), 0);
        assert_eq!((e.sight, e.run), (Sight::Working, Some(Run::Look)));
        assert!(e.looks_past_own());
        assert!(!texts(&h).iter().any(|t| t.contains("Spectacle")), "{:?}", texts(&h));
        e.failed_looks = FAILED_LOOK_RETRIES + 1;
        assert!(!e.looks_past_own(), "what Cube logs of a failure must not bring the next");
        e.failed_looks = 0;
        e.set_sight(Sight::Watching);
        assert!(!e.looks_past_own());
        e.set_sight(Sight::Off);
        e.go(None, Instant::now(), vec![]);
        assert_eq!((e.sight, e.run), (Sight::Working, Some(Run::Look)));
        e.apply(window);
        assert_eq!(h.shared.lock().target, "Spectacle", "the other scopes go back to it");
        assert!(!e.looks_past_own());
        e.go(None, Instant::now(), vec![]);
        assert!(matches!(e.run, Some(Run::Switch(_))));
    }

    /// Active window: the first window you go to after you write is shown to
    /// the model, once. In the other scopes, or with `computer` off, none is.
    #[test]
    fn the_window_you_go_to_after_writing_is_shown() {
        cube!(root, _h, link, e, "shown", Last);
        e.cfg.api_keys.insert(e.cfg.endpoint(), "k".into());
        let (files, browser) = ((i32::MAX, 7), (i32::MAX - 1, 8));
        assert!(!e.went_to(files) && e.sight == Sight::Off, "nothing said yet");
        e.hear("sort these files".into(), 1, vec![]);
        assert!(e.shows_next() && e.went_to(files));
        assert_eq!((e.sight, e.run), (Sight::Shown, Some(Run::Look)), "at once, also while you're busy");
        assert_eq!(e.place.map(|p| p.window), Some(files));
        // Seen, and given back.
        e.show_next = false;
        e.run = None;
        e.set_sight(Sight::Off);
        for window in [files, browser] {
            assert!(!e.went_to(window) && e.sight == Sight::Off, "once for each message");
        }
        e.hear("now this page".into(), 2, vec![]);
        assert!(e.went_to(browser));
        e.not_shown("no permission");
        assert_eq!((e.sight, e.run, e.went_to(browser)), (Sight::Off, None, false), "nothing waits for it");
        assert!(e.inbox.len() == 2 && request(&e).contains("no permission"), "the model hears, with what you wrote");
        for (scope, computer) in [(Scope::Displays, true), (Scope::Window, false)] {
            let mut cfg = Config { scope, ..e.cfg.clone() };
            cfg.set_tool("computer", computer);
            e.apply(cfg);
            e.hear("and here".into(), 3, vec![]);
            assert!(!e.shows_next() && !e.went_to(files) && e.sight == Sight::Off);
        }
    }

    /// The screen taken for you to show a window is for one look: only
    /// `computer`, or a watch the model asks for, keeps it.
    #[test]
    #[ignore = "requires permission to bind a loopback socket"]
    fn a_shown_window_is_for_one_look() {
        let fake = Fake::new(|r| match r["messages"].as_array().unwrap().last().unwrap().to_string() {
            t if t.contains("] watch it") => Answer::Call("idle", json!({"note": "", "watch": true})),
            t if t.contains("] not this") => Answer::Call("idle", json!({"note": ""})),
            _ => Answer::Words("hi"),
        });
        let (root, cfg) = (Temp::new("ambient-shown-once"), fake.config("m"));
        let (_h, link) = started_with(&cfg, &root, Session::New, false);
        let mut e = engine_with(cfg, &link);
        for (text, then) in [("not this", Sight::Off), ("hello", Sight::Off), ("watch it", Sight::Watching)] {
            e.hear(text.into(), 1, vec![]);
            assert!(e.went_to((i32::MAX, 7)));
            let said = e.unread();
            let look = look_of(&said, None, "Files", "", "the window", &plain(4, 4, 255), vec![1]);
            e.call(look, said, None, Instant::now()).unwrap();
            assert_eq!((e.sight, e.show_next), (then, false), "{text}");
        }
        e.hear("hello".into(), 1, vec![]);
        e.chat(TERMINAL_IN_FRONT).unwrap();
        assert!(e.shows_next(), "a chat shows it no window");
        assert!(fake.asked().last().unwrap().to_string().contains("The next window the user goes to is shown to you"));
    }

    /// Only auto window has `window`, and a chat there can go to one (lab 65).
    #[test]
    fn auto_window_offers_other_windows() {
        let on = Config::default().tools_on();
        let actions = |scope| agent::tests::step_actions(&schemas(&on, scope));
        assert!(actions(Scope::Auto).iter().any(|a| a == "window"));
        for scope in [Scope::Window, Scope::Displays] {
            assert!(!actions(scope).iter().any(|a| a == "window"));
        }
        let chat = chat_look(&[], None, TERMINAL_IN_FRONT, &["computer"], Some("w2 Sheets"));
        assert!(chat.detail.contains("w2 Sheets"), "it is told what is open");
    }

    /// Only your own doing takes switching away: not a dialog that the app or
    /// Cube's step opened, nor your input in the window Cube works in.
    #[test]
    fn using_another_window_yourself_is_a_move() {
        let seen = 100_000;
        let place = |acted| Place { window: (7, 1), seen, acted };
        let input_at = |t: u64| move |since: u64| t > since;
        assert!(place(0).left_for((8, 2), input_at(seen + 500)));
        assert!(place(0).left_for((7, 2), input_at(seen + 500)), "another window of the same app");
        assert!(place(0).left_for((8, 2), input_at(seen - 4000)), "an app you started before the last check");
        assert!(place(seen - 2000).left_for((8, 2), input_at(seen - 100)), "you clicked after Cube's step");
        // You started an app, then Cube acted, then the app's window came up:
        // it may be Cube's doing, until you use it.
        assert!(!place(seen - 2000).left_for((8, 2), input_at(seen - 4000)));
        assert!(place(seen - 2000).left_for((8, 2), input_at(seen + 9000)));
        assert!(!place(0).left_for((8, 2), input_at(seen - OPENS_WITHIN - 1)), "it came up by itself");
        assert!(!place(0).left_for((7, 1), input_at(seen + 500)), "you used Cube's window");
    }

    fn said(name: &str, args: Value, text: &str) -> cube_llm::ToolCall {
        cube_llm::ToolCall { name: name.into(), args, message: json!({"role":"assistant"}), text: text.into(), ..Default::default() }
    }

    /// All a reply says to the user is one message, however it is carried.
    #[test]
    fn what_a_reply_says_is_one_message() {
        let answer = "Checked the catalog: /vcg/ has the most replies.";
        let shown = |name: &str, args: Value, text: &str| words(&said(name, args, text));
        assert_eq!(shown("", Value::Null, answer).as_deref(), Some(answer));
        assert_eq!(shown("idle", json!({"watch":false}), answer).as_deref(), Some(answer));
        assert_eq!(shown("computer", json!({}), "  Opening the catalog.\n").as_deref(), Some("Opening the catalog."));
        assert_eq!(shown("idle", json!({}), " \n"), None);
        // Where every reply has to be a call.
        assert_eq!(shown(TELL, json!({"message": answer}), "").as_deref(), Some(answer));
        assert_eq!(shown(TELL, json!({"message": answer}), answer).as_deref(), Some(answer));
        assert_eq!(shown(TELL, json!({"message":"Done."}), answer), Some(format!("{answer}\n\nDone.")));
        assert_eq!(shown(TELL, json!({}), ""), None);
    }

    /// Lab 44: replay a saved look (kept in debug mode) against a
    /// live model and print what Cube would show.
    /// `CUBE_LOOK=~/.config/cube/looks/<id>.json`, optionally
    /// `CUBE_ENDPOINT` (default http://localhost:5000/v1) and `CUBE_MODEL`
    /// (default: the look's model), `CUBE_API_KEY`, `CUBE_TIMES` (default 1).
    #[test]
    #[ignore = "needs a saved look and a model endpoint"]
    fn replay_look() {
        let path = std::path::PathBuf::from(std::env::var("CUBE_LOOK").expect("CUBE_LOOK"));
        let saved: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let dir = path.parent().unwrap();
        let mut messages = vec![cube_llm::system_message(&system_prompt(&["computer", "ask", "idle"], Scope::Displays, None), cube_llm::Ttl::Hour)];
        for m in saved["conversation"].as_array().unwrap() {
            let mut m = m.clone();
            if let Some(parts) = m["content"].as_array_mut() {
                for p in parts.iter_mut() {
                    let Some(id) = p["image_url"]["url"].as_str().and_then(|u| u.strip_prefix("look:")) else { continue };
                    *p = match std::fs::read(dir.join(format!("{id}.jpg"))) {
                        Ok(jpeg) => cube_llm::image_part(&jpeg),
                        Err(_) => json!({"type":"text","text":"(screenshot no longer kept)"}),
                    };
                }
            }
            messages.push(m);
        }
        let endpoint = std::env::var("CUBE_ENDPOINT").unwrap_or("http://localhost:5000/v1".into());
        let model = std::env::var("CUBE_MODEL").unwrap_or(saved["model"].as_str().unwrap().into());
        let client = Client::new(&endpoint, &std::env::var("CUBE_API_KEY").unwrap_or_default(), &model);
        for _ in 0..std::env::var("CUBE_TIMES").ok().and_then(|n| n.parse().ok()).unwrap_or(1) {
            let call = client.reply(&messages, &schemas(&["computer", "ask", "idle"], Scope::Displays)).unwrap();
            println!("tool: {}\nargs: {}\nshown as reply: {:?}", call.name, call.args, words(&call));
        }
    }
}
