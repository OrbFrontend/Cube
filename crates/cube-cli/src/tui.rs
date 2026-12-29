//! `cube` with no arguments: the TUI. One screen to talk to Cube (what you
//! type is what it follows) and watch what it sees and does; settings and
//! help behind tab. Answer approvals, pause and resume.
//! The mouse works where a click has one obvious meaning: the buttons of an
//! approval or a confirmation, the keys in the footer, entries that open in the activity log,
//! a long message of yours, and settings rows; the wheel scrolls what is
//! under it. A message that starts with "/" may be a command (`commands`):
//! a list of them opens over the activity log, for `/cd` one of folders, and
//! after an `@` one of files.
//! Dragging over text in a box copies it (`select`). On Windows the right
//! button pastes (`paste`). Everything else stays keyboard only.
//! The always-on engine runs on the main thread (AppKit needs it); the TUI
//! draws and reads keys on its own thread.

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::ops::Range;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::time::{Duration, Instant};

use ratatui::Frame;
use ratatui::buffer::{Buffer, CellDiffOption};
use ratatui::crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
#[cfg(unix)]
use ratatui::crossterm::event::{DisableBracketedPaste, EnableBracketedPaste};
use ratatui::crossterm::execute;
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Block, BorderType, Clear, Padding, Paragraph, Wrap};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use cube_core::ambient::{self, Approval, Board, Handle, Hearing, IfBusy, Kind, RewindPoint, Shared, State};
#[cfg(test)]
use cube_core::ambient::Cmd;
use cube_core::agent::{Scope, over_ssh};
use cube_core::config::{Config, KeySource, Role, TOOLS};
use cube_core::folders::{self, Finder, Folder, Why};
use cube_core::images::{self, Pasted};
use cube_core::mentions;
use cube_core::{clock, files, sessions};

use crate::commands::{self, COMMANDS, Command, Parsed};
use crate::diffs::{self, Changes};
use crate::markdown;
use crate::select::{Join, Row, TextArea};
use crate::update::{self, Release};
use cube_core::subagent::{AgentLog, Doing as Working, Status};
use cube_core::access::{self, Level, Privilege};
use cube_core::secrets::{self, Hidden};
use cube_core::security::{Action, BUILTIN, Rule, pattern_error};
use cube_llm::options::{Options, RESERVED, ToolChoice, effort, efforts};
use cube_llm::route::{PRESETS, Protocol};
use cube_llm::transcript::CONTEXT;
use cube_llm::Client;

use cube_host::Voice;

/// Open the TUI in `session`; with `choose`, on the list of sessions.
pub fn run(session: ambient::Session, choose: bool) -> Result<(), String> {
    let cfg = Config::load();
    // Now, while it is in front (macOS): an update may end behind another app.
    #[cfg(target_os = "macos")]
    let _ = TERMINAL.set(platform::session::terminal_pid());
    // Anything printed to stderr would scribble over the screen.
    let log_path = redirect_stderr();
    let (host, link) = cube_host::start(&cfg);
    let offered = crate::update::check();
    let ui = {
        let (cube, voice, cfg, log_path) = (host.cube.clone(), host.voice.clone(), cfg.clone(), log_path.clone());
        let tui = std::thread::Builder::new().name(TUI.into());
        tui.spawn(move || {
            let _ends = Ends(cube.clone());
            ui_main(cube, voice, cfg, log_path, offered, choose)
        })
        .map_err(|e| format!("Couldn’t start the terminal UI: {e}"))?
    };
    // No engine (e.g. no API key) keeps the TUI up to show why; changed
    // settings may fix it, and the engine starts again with them.
    let start = ambient::Start { paused: true, session, ..Default::default() };
    let engine = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| ambient::run_until_quit(cfg, &link, &start)));
    // Without an engine the TUI ends too, not to draw over what follows.
    GONE.fetch_or(engine.is_err(), Ordering::SeqCst);
    let ui = ui.join();
    let last = host.cube.session().0;
    drop(host);
    match (engine, ui) {
        (Ok(()), Ok(ended)) => {
            if let Some(exe) = ended? {
                restart(&exe);
            }
            Ok(())
        }
        // Not to stderr: that goes to the log.
        _ => {
            println!("{}", crashed(&last, sessions::root().join(&last).is_dir(), &log_path));
            Err("Cube crashed".into())
        }
    }
}

/// The TUI's thread.
const TUI: &str = "tui";

/// However the TUI ends, an error or a panic included, the engine ends with
/// it: it would go on, and spend, with no window to stop it from.
struct Ends(Handle);

impl Drop for Ends {
    fn drop(&mut self) {
        self.0.quit();
    }
}

/// What the terminal says once Cube has crashed. `saved`: the session is on disk.
fn crashed(session: &str, saved: bool, log: &str) -> String {
    let resume = if saved && !session.is_empty() { format!(" Your session is saved. To continue it: cube --resume {session}\n") } else { "\n".into() };
    format!("Cube crashed.{resume}What happened is at the end of {log}")
}

/// Whether a panic on this thread takes the terminal down with it: the TUI's
/// own thread, and the main one, whose end ends Cube. After one on any other
/// (a subagent's, the voice's) the TUI is still drawing.
fn ends_the_screen(thread: &std::thread::Thread) -> bool {
    matches!(thread.name(), Some(TUI | "main"))
}

/// The terminal's stderr, while the TUI's goes to the log.
static STDERR: Mutex<Option<Stdio>> = Mutex::new(None);
/// The session open as Cube quits.
static LAST: Mutex<String> = Mutex::new(String::new());
/// The terminal is gone (a dropped SSH connection, a closed window), or
/// something asks Cube to end.
static GONE: AtomicBool = AtomicBool::new(false);

#[cfg(unix)]
extern "C" fn gone(_: libc::c_int) {
    GONE.store(true, Ordering::SeqCst);
}

/// End as if you quit when the terminal goes, so everything is saved.
#[cfg(unix)]
fn follow_terminal(cube: Handle) {
    let handler = gone as extern "C" fn(libc::c_int) as libc::sighandler_t;
    unsafe {
        libc::signal(libc::SIGHUP, handler);
        libc::signal(libc::SIGTERM, handler);
    }
    // The TUI sees to it, unless it is stuck on the terminal that went.
    std::thread::spawn(move || {
        while !GONE.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(100));
        }
        std::thread::sleep(QUIT_GRACE);
        cube.quit();
        std::thread::sleep(QUIT_GRACE);
        crate::exit(1);
    });
}

/// The app Cube runs in, found at start where a restart can't tell (macOS).
static TERMINAL: OnceLock<Option<i32>> = OnceLock::new();

/// Restart into the updated cube, once the terminal is restored. Comes back
/// only if that failed, having said so.
fn restart(exe: &std::path::Path) {
    // Held until this process ends: the engine's end and the last resort in
    // `ui_main` may both get here.
    let mut stderr = STDERR.lock().unwrap();
    // Its own session, not the last one used: that may be another Cube's.
    let id = LAST.lock().unwrap().clone();
    let args = if sessions::root().join(&id).is_dir() && !id.is_empty() { vec!["--resume".into(), id] } else { vec!["--new".into()] };
    let e = update::restart(exe, &args, stderr.take().unwrap_or_else(Stdio::inherit), TERMINAL.get().copied().flatten());
    println!("Cube was updated but couldn’t restart: {e}. Run cube to open it.");
}

/// Send stderr to Cube's log file while the TUI owns the terminal (capped by
/// `config::open_log`).
fn redirect_stderr() -> String {
    let path = cube_core::config::dir().join("cube.log");
    if let Some(f) = cube_core::config::open_log("cube.log") {
        #[cfg(unix)]
        let kept = std::os::fd::AsFd::as_fd(&std::io::stderr()).try_clone_to_owned();
        #[cfg(windows)]
        let kept = std::os::windows::io::AsHandle::as_handle(&std::io::stderr()).try_clone_to_owned();
        *STDERR.lock().unwrap() = kept.ok().map(Stdio::from);
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            unsafe { libc::dup2(f.as_raw_fd(), 2) };
        }
        // Rust looks the stderr handle up on every write, so swapping it is enough.
        #[cfg(windows)]
        {
            use std::os::windows::io::IntoRawHandle;
            #[link(name = "kernel32")]
            unsafe extern "system" {
                fn SetStdHandle(which: u32, handle: *mut std::ffi::c_void) -> i32;
            }
            const STD_ERROR_HANDLE: u32 = -12i32 as u32;
            unsafe { SetStdHandle(STD_ERROR_HANDLE, f.into_raw_handle()) };
        }
    }
    path.display().to_string()
}

/// A one-line text editor with the keys people bring from shells and text
/// fields: readline's (^A ^E ^B ^F, ^H ^D, ^W ^U ^K, ^Y, Alt+B/F/D,
/// Alt+Backspace) and the PC ones (Home/End, Ctrl or Alt with the arrows,
/// Backspace and Delete), and undo on ^Z or ^_. Most terminals send
/// Ctrl+Backspace as ^H, so ^H takes a word like Ctrl+Backspace does.
#[derive(Clone, Default)]
struct Editor {
    text: Vec<char>,
    at: usize,
    /// The last text cut by a word or line key, for ^Y.
    killed: Vec<char>,
    /// Earlier states, for undo. A run of typing is one step.
    undo: Vec<(Vec<char>, usize)>,
    typing: bool,
}

impl Editor {
    fn new(s: &str) -> Self {
        let text: Vec<char> = s.chars().collect();
        Self { at: text.len(), text, ..Self::default() }
    }
    fn value(&self) -> String {
        self.text.iter().collect()
    }
    fn key(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        // With an arrow, Backspace or Delete, either modifier means a word.
        let word = ctrl || alt;
        let end = self.text.len();
        let before = (self.text.clone(), self.at);
        let typing = std::mem::take(&mut self.typing);
        match k.code {
            _ if Self::undoes(&k) => {
                if let Some((text, at)) = self.undo.pop() {
                    (self.text, self.at) = (text, at);
                }
                return;
            }
            KeyCode::Char('a') if ctrl && !alt => self.at = 0,
            KeyCode::Char('e') if ctrl && !alt => self.at = end,
            KeyCode::Char('b') if ctrl && !alt => self.at = self.at.saturating_sub(1),
            KeyCode::Char('f') if ctrl && !alt => self.at = (self.at + 1).min(end),
            KeyCode::Char('b') if alt && !ctrl => self.at = self.word_back(char::is_alphanumeric),
            KeyCode::Char('f') if alt && !ctrl => self.at = self.word_forward(),
            KeyCode::Char('d') if ctrl && !alt => self.cut_quietly(self.at, (self.at + 1).min(end)),
            KeyCode::Char('d') if alt && !ctrl => self.cut(self.at, self.word_forward()),
            KeyCode::Char('h') if ctrl => self.cut(self.word_back(char::is_alphanumeric), self.at),
            KeyCode::Char('w') if ctrl && !alt => self.cut(self.word_back(|c| !c.is_whitespace()), self.at),
            KeyCode::Char('u') if ctrl && !alt => self.cut(0, self.at),
            KeyCode::Char('k') if ctrl && !alt => self.cut(self.at, end),
            KeyCode::Char('y') if ctrl && !alt => {
                let killed = self.killed.clone();
                self.put(&killed);
            }
            // Windows sends AltGr as Ctrl+Alt: what it types is text. A
            // letter held with Ctrl or Alt is not.
            KeyCode::Char(c) if !ctrl && !alt || cfg!(windows) && ctrl && alt => {
                self.put(&[c]);
                self.typing = true;
            }
            KeyCode::Backspace if word => self.cut(self.word_back(char::is_alphanumeric), self.at),
            KeyCode::Backspace => self.cut_quietly(self.image_back().unwrap_or(self.at.saturating_sub(1)), self.at),
            KeyCode::Delete if word => self.cut(self.at, self.word_forward()),
            KeyCode::Delete => self.cut_quietly(self.at, (self.at + 1).min(end)),
            KeyCode::Left if word => self.at = self.word_back(char::is_alphanumeric),
            KeyCode::Right if word => self.at = self.word_forward(),
            KeyCode::Left => self.at = self.at.saturating_sub(1),
            KeyCode::Right => self.at = (self.at + 1).min(end),
            KeyCode::Home => self.at = 0,
            KeyCode::End => self.at = end,
            _ => {}
        }
        if self.text != before.0 && !(typing && self.typing) {
            self.remember(before);
        }
    }
    /// `s` in place of the characters in `range`, with the cursor after it.
    fn replace(&mut self, range: Range<usize>, s: &str) {
        self.remember((self.text.clone(), self.at));
        self.at = range.start + s.chars().count();
        self.text.splice(range, s.chars());
        self.typing = false;
    }
    /// Other text instead, which undo takes back.
    fn set(&mut self, s: &str) {
        self.remember((self.text.clone(), self.at));
        self.text = s.chars().collect();
        self.at = self.text.len();
        self.typing = false;
    }
    /// Pasted text with its secrets hidden, `hidden`: undo shows it as it was.
    fn paste_hiding(&mut self, s: &str, hidden: &str) {
        let from = self.at;
        self.paste(s);
        if hidden != s && self.at > from {
            self.remember((self.text.clone(), self.at));
            self.text.drain(from..self.at);
            self.at = from;
            self.put(&on_one_line(hidden));
        }
    }
    /// Whether `k` undoes an edit.
    fn undoes(k: &KeyEvent) -> bool {
        k.modifiers.contains(KeyModifiers::CONTROL) && !k.modifiers.contains(KeyModifiers::ALT) && matches!(k.code, KeyCode::Char('z' | '7' | '_' | '/'))
    }
    /// Pasted text, on one line.
    fn paste(&mut self, s: &str) {
        let flat = on_one_line(s);
        if !flat.is_empty() {
            self.remember((self.text.clone(), self.at));
            self.put(&flat);
        }
    }
    /// The marker of a pasted image, apart from the words around it.
    fn paste_image(&mut self, n: u32) {
        let apart = self.at > 0 && !self.text[self.at - 1].is_whitespace();
        let marker = format!("{}{} ", if apart { " " } else { "" }, images::marker(n));
        self.remember((self.text.clone(), self.at));
        self.put(&marker.chars().collect::<Vec<_>>());
    }
    /// Where the image marker that ends at the cursor starts: it is deleted whole.
    fn image_back(&self) -> Option<usize> {
        let from = self.text[..self.at].iter().rposition(|&c| c == '[')?;
        let last: String = self.text[from..self.at].iter().collect();
        images::mentioned(&last).first().is_some_and(|&n| images::marker(n) == last).then_some(from)
    }
    fn remember(&mut self, state: (Vec<char>, usize)) {
        if self.undo.len() == 100 {
            self.undo.remove(0);
        }
        self.undo.push(state);
    }
    fn put(&mut self, s: &[char]) {
        self.text.splice(self.at..self.at, s.iter().copied());
        self.at += s.len();
    }
    /// Cut to the kill buffer, as ^U ^K ^W and the word keys do.
    fn cut(&mut self, from: usize, to: usize) {
        if from < to {
            self.killed = self.text[from..to].to_vec();
        }
        self.cut_quietly(from, to);
    }
    fn cut_quietly(&mut self, from: usize, to: usize) {
        self.text.drain(from..to);
        self.at = from;
    }
    /// Where the word before the cursor starts, as readline sees words:
    /// runs of letters and digits (`in_word`; Ctrl+W: of anything but spaces).
    fn word_back(&self, in_word: fn(char) -> bool) -> usize {
        let last = self.text[..self.at].iter().rposition(|&c| in_word(c)).unwrap_or(0);
        self.text[..last].iter().rposition(|&c| !in_word(c)).map_or(0, |i| i + 1)
    }
    /// Where the word after the cursor ends.
    fn word_forward(&self) -> usize {
        let start = self.at + self.text[self.at..].iter().take_while(|c| !c.is_alphanumeric()).count();
        start + self.text[start..].iter().take_while(|c| c.is_alphanumeric()).count()
    }
    /// The text as dots: for a key.
    fn masked(&self) -> Self {
        Editor { text: vec!['•'; self.text.len()], at: self.at, ..Self::default() }
    }
    /// The text with a block cursor.
    fn spans(&self) -> Line<'static> {
        let before: String = self.text[..self.at].iter().collect();
        let under: String = self.text.get(self.at).map(|c| c.to_string()).unwrap_or(" ".into());
        let after: String = self.text.get(self.at + 1..).map(|r| r.iter().collect()).unwrap_or_default();
        Line::from(vec![Span::raw(before), Span::styled(under, Style::new().add_modifier(Modifier::REVERSED)), Span::raw(after)])
    }
    /// The text with its cursor on one row of `width` columns. Longer text
    /// scrolls with the cursor, with "…" where some is hidden.
    fn scrolled(&self, width: usize) -> Line<'static> {
        let cols = |c: &char| c.width().unwrap_or(0);
        let len = self.text.len();
        if self.text.iter().map(cols).sum::<usize>() < width {
            return self.spans();
        }
        // A column at each end is for the "…".
        let room = width.saturating_sub(2);
        let (mut from, mut to) = (0, (self.at + 1).min(len));
        let mut used = self.text[..self.at].iter().map(cols).sum::<usize>() + self.text.get(self.at).map_or(1, cols);
        while used > room && from < self.at {
            used -= cols(&self.text[from]);
            from += 1;
        }
        while to < len && used + cols(&self.text[to]) <= room {
            used += cols(&self.text[to]);
            to += 1;
        }
        let mut line = Editor { text: self.text[from..to].to_vec(), at: self.at - from, ..Self::default() }.spans();
        if from > 0 {
            line.spans.insert(0, Span::raw("…"));
        }
        if to < len {
            line.spans.push(Span::raw("…"));
        }
        line
    }
    /// The text with its cursor, word-wrapped to `width` columns, and the row
    /// the cursor is on. Every character is kept, so the cursor can be on any
    /// of them. Only a space takes the last column: after a word there is
    /// always room for the cursor.
    fn wrapped(&self, width: usize) -> (Vec<Line<'static>>, usize) {
        let mut starts = vec![0];
        let (mut start, mut word, mut used) = (0, 0, 0);
        // The space at the end stands for the cursor there.
        for (i, &c) in self.text.iter().chain(&[' ']).enumerate() {
            let w = c.width().unwrap_or(0);
            let room = if c == ' ' { width } else { width.saturating_sub(1) };
            while used + w > room && i > start {
                // A word longer than a row is split.
                start = if word > start { word } else { i };
                starts.push(start);
                used = self.text[start..i].iter().map(|c| c.width().unwrap_or(0)).sum();
            }
            used += w;
            if c == ' ' {
                word = i + 1;
            }
        }
        let row = starts.iter().rposition(|&s| s <= self.at).unwrap_or(0);
        let ends = starts.iter().skip(1).copied().chain([self.text.len()]);
        let lines = starts.iter().zip(ends).enumerate().map(|(n, (&from, to))| {
            let text = self.text[from..to].to_vec();
            if n == row { Editor { text, at: self.at - from, ..Self::default() }.spans() } else { Line::from(text.into_iter().collect::<String>()) }
        });
        (lines.collect(), row)
    }
}

fn on_one_line(s: &str) -> Vec<char> {
    s.trim_end_matches(['\r', '\n']).replace("\r\n", " ").chars().map(|c| if c.is_whitespace() { ' ' } else { c }).collect()
}

#[derive(Clone, Copy, PartialEq)]
enum Field {
    /// Opens the panel with the endpoint, key, model and options (`Part`).
    Model(Role),
    Screen,
    Cursor,
    Tools,
    /// Opens the panel with what shell commands may do.
    Access,
    Quiet,
    MinLook,
    BusyLook,
    Budget,
    Suggest,
    Security,
    Notify,
    Speak,
    Sessions,
    Updates,
}

/// Each setting, with its label and help (empty where each choice has its
/// own: `Field::help`).
const FIELDS: [(Field, &str, &str); 16] = [
    (Field::Model(Role::Cube), "Model", "Choose where Cube’s requests go: the endpoint, API key, model and request options."),
    (Field::Model(Role::Agents), "Subagent model", "Background agents use this once the agents tool is on. It is the same as Cube’s until you give them an endpoint, model or request options of their own. Del goes back to Cube’s."),
    (Field::Budget, "Hourly model budget", "Cube waits when reported costs reach this limit over the past 60 minutes. Unreported costs don’t count."),
    (Field::Suggest, "Suggest messages", "After a reply, suggest your next message in the empty message box. Press → to use it. Each one is another short request to Cube’s model."),
    (Field::Tools, "Tools", "Choose what Cube can do in always-on mode."),
    (Field::Access, "Shell access", "Choose when shell commands need permission to access files, the network, apps and environment variables. Enable the shell in Tools."),
    (Field::Security, "Security", "Choose how Cube handles sensitive text before sharing your screen with the model. Cube may miss small or stylized text."),
    (Field::Screen, "Capture scope", ""),
    (Field::Cursor, "Borrow cursor", "Let Cube move your pointer when you’re idle, for example to drag an item. Human-like moves it the way a hand would, which is slower."),
    (Field::Quiet, "Idle time before desktop actions", "How long you have to stop typing or using the mouse before Cube acts. It waits as long before it looks, unless the interval below comes first."),
    (Field::MinLook, "Minimum time between looks", "Space out looks to reduce costs. Once you’re idle, Cube can still look right after it changes the screen. Your messages don’t wait for this."),
    (Field::BusyLook, "Look interval while you’re busy", "How often Cube can look while you type or use the mouse, both when it watches and during a task. It’s never shorter than the minimum time between looks."),
    (Field::Notify, "Desktop notifications", cube_core::os::NOTIFY_HELP),
    (Field::Speak, "Speak replies", "Read replies and questions aloud."),
    (Field::Sessions, "Save sessions", "Keep conversations on this computer to continue them later. They include messages, pasted images, replies, window titles and command output, but no screenshots."),
    (Field::Updates, "Check for updates", "Look for updates when Cube starts. You choose when to update."),
];

/// The settings in two columns, for a window with the width: each group's
/// heading and how many of `FIELDS` it takes, in order.
const COLUMNS: [[(&str, usize); 2]; 2] = [[("Models and cost", 4), ("Safety", 3)], [("Looks and actions", 5), ("App", 4)]];
/// Rows in the taller column, with a blank one between groups. The second
/// ones start side by side.
const COLUMN_ROWS: u16 = 12;
/// The right column's width, and the least the left one is worth having.
const RIGHT: u16 = 56;
const LEFT: u16 = 60;

/// Beside what Capture scope says, while it keeps background agents off the
/// screen (`subagent::on_screen`).
const SHELL_ONLY: &str = "Cube captures one app window. With this setting background agents don’t use the screen, only the shell. With another they take turns on the computer.";
/// What background agents use where they have nothing of their own.
const SAME_MODEL: &str = "Same as Cube’s";

impl Field {
    /// ←→ step through values (shown in ‹ ›).
    fn steps(self) -> bool {
        !matches!(self, Field::Model(_) | Field::Tools | Field::Security | Field::Access)
    }
    /// What the setting does, or what the choice it is on does.
    fn help(self, c: &Config) -> &'static str {
        match self {
            Field::Screen if c.tool_on(cube_core::subagent::TOOL) && c.scope == Scope::Window => SHELL_ONLY,
            Field::Screen => c.scope.describe(),
            _ => FIELDS.iter().find(|f| f.0 == self).map_or("", |f| f.2),
        }
    }
    /// Every text `help` can give, so the box for it keeps its height.
    fn helps() -> impl Iterator<Item = &'static str> {
        FIELDS.iter().map(|f| f.2).chain(Scope::ALL.map(Scope::describe)).chain([SHELL_ONLY])
    }
    fn value(self, c: &Config) -> String {
        let onoff = |b: bool| if b { "On" } else { "Off" }.to_string();
        match self {
            Field::Model(role) => model_line(c, role),
            Field::Screen => c.scope.label().into(),
            Field::Cursor if c.allow_cursor && c.human_cursor => "Human-like".into(),
            Field::Cursor => onoff(c.allow_cursor),
            Field::Tools if c.tools_on().is_empty() => "None".into(),
            Field::Tools => c.tools_on().join(", "),
            Field::Access => access_line(c),
            Field::Quiet => format!("{:.1} s", c.quiet_secs),
            Field::MinLook => format!("{:.0} s", c.min_look_secs),
            // What counts, where the minimum is longer.
            Field::BusyLook => c.busy_look().map_or("When you pause".into(), |s| format!("{s:.0} s")),
            Field::Budget if c.budget_per_hour <= 0.0 => "No limit".into(),
            Field::Budget => format!("${:.2}", c.budget_per_hour),
            Field::Security => {
                let actions: Vec<Action> = c.rules().iter().map(|r| r.action).collect();
                tally(&Action::ALL, &actions, Action::label).unwrap_or_else(|all| format!("{} rules, all {all}", actions.len()))
            }
            Field::Suggest => onoff(c.suggest),
            Field::Notify => onoff(c.notify),
            Field::Speak => onoff(c.speak),
            Field::Sessions => onoff(c.save_sessions),
            Field::Updates => onoff(c.check_updates),
        }
    }
    /// Left/right (dir -1/+1) or enter (dir 0, toggles).
    fn adjust(self, c: &mut Config, dir: i32) {
        let d = if dir == 0 { 1.0 } else { dir as f64 };
        let way = if dir < 0 { -1 } else { 1 };
        match self {
            Field::Screen => c.scope = step(&Scope::ALL, &c.scope, way),
            Field::Cursor => {
                let now = (c.allow_cursor, c.allow_cursor && c.human_cursor);
                (c.allow_cursor, c.human_cursor) = step(&[(false, false), (true, false), (true, true)], &now, way);
            }
            Field::Suggest => c.suggest = !c.suggest,
            Field::Notify => c.notify = !c.notify,
            Field::Speak => c.speak = !c.speak,
            Field::Sessions => c.save_sessions = !c.save_sessions,
            Field::Updates => c.check_updates = !c.check_updates,
            Field::Quiet => c.quiet_secs = (c.quiet_secs + 0.5 * d).clamp(0.5, 10.0),
            Field::MinLook => c.min_look_secs = (c.min_look_secs + d).clamp(1.0, 60.0),
            Field::BusyLook => {
                // Tens, but none below the minimum: it would change nothing.
                let (now, min) = (c.busy_look().unwrap_or(0.0), c.min_look_secs);
                c.busy_look_secs = if way > 0 {
                    ((now / 10.0).floor() * 10.0 + 10.0).min(300.0).max(min)
                } else if now <= min.max(10.0) {
                    0.0
                } else {
                    ((now / 10.0).ceil() * 10.0 - 10.0).max(min)
                };
            }
            Field::Budget => c.budget_per_hour = ((c.budget_per_hour + 0.05 * d) * 100.0).round().clamp(0.0, 1000.0) / 100.0,
            Field::Model(_) | Field::Tools | Field::Security | Field::Access => {}
        }
    }
}

/// A row of Shell access.
#[derive(Clone, Copy, PartialEq, Debug)]
enum AccessRow {
    /// Whether every command asks, where not all they do can be limited.
    Each,
    Level(Privilege),
    /// What is open besides: one of `ALSO`.
    List(usize),
}

/// The rows of Shell access. A privilege that can't be limited here has one,
/// too, which says so.
fn access_rows() -> Vec<AccessRow> {
    let each = (!access::all_limited()).then_some(AccessRow::Each);
    let lists = (0..ALSO.len()).filter(|i| access::limited(ALSO[*i].0).is_ok()).map(AccessRow::List);
    each.into_iter().chain(Privilege::ALL.map(AccessRow::Level)).chain(lists).collect()
}

/// What a row is set to, if it has a level.
fn level_of(c: &Config, row: AccessRow) -> Option<Level> {
    match row {
        AccessRow::Each if c.ask_commands => Some(Level::Ask),
        AccessRow::Each => Some(Level::Allow),
        AccessRow::Level(p) => access::limited(p).is_ok().then(|| c.shell_access.get(p)),
        AccessRow::List(_) => None,
    }
}

/// One line on what commands may do.
fn access_line(c: &Config) -> String {
    let levels: Vec<Level> = access_rows().into_iter().filter_map(|r| level_of(c, r)).collect();
    tally(&Level::ALL, &levels, Level::label).unwrap_or_else(|all| format!("All set to {all}"))
}

/// How many are set to each of `all`, like "Ask 3, Allow 2". Err: what every one is set to.
fn tally<T: Copy + PartialEq>(all: &[T], set: &[T], label: fn(T) -> &'static str) -> Result<String, &'static str> {
    let counts: Vec<_> = all.iter().map(|&a| (label(a), set.iter().filter(|&&s| s == a).count())).filter(|c| c.1 > 0).collect();
    match counts[..] {
        [(one, _)] => Err(one),
        _ => Ok(counts.iter().map(|(label, n)| format!("{label} {n}")).collect::<Vec<_>>().join(", ")),
    }
}

/// What a privilege is set to that can't be limited here.
const NOT_LIMITED: &str = if cfg!(windows) { "Not limited on Windows" } else { "Not limited here" };

/// What a row of Shell access is about, and what its choice does.
fn access_help(c: &Config, row: AccessRow) -> String {
    let p = match row {
        AccessRow::Each if c.ask_commands => return "Cube asks before each command, unless you allow all for the session. Windows can’t limit everything below, so read what a command does.".into(),
        AccessRow::Each => return "Commands start without asking. Cube still asks before one goes past what is set below.".into(),
        AccessRow::List(i) => return ALSO[i].2.into(),
        AccessRow::Level(p) => p,
    };
    if let Err(why) = access::limited(p) {
        return why.into();
    }
    let lead = match c.shell_access.get(p) {
        Level::Block => "Commands can’t",
        Level::Ask => "Cube asks before a command can",
        Level::Allow => "Commands can",
    };
    let warning = if c.shell_access.all(Level::Allow) {
        Some("All permissions are set to Allow. Commands run with your permissions outside the sandbox.")
    } else {
        c.shell_access.undoes(p)
    };
    let warning = warning.map(|w| format!("{w} ")).unwrap_or_default();
    format!("{warning}{lead} {}", access::help(p))
}

type AlsoList = fn(&mut access::Also) -> &mut Vec<String>;

/// What is open to commands besides: each list of `shell_also`, after the
/// privileges in the panel, and the one it is about.
const ALSO: [(Privilege, &str, &str, AlsoList); 4] = [
    (Privilege::Write, "Writable paths", if cfg!(windows) { "Commands can read and edit these files and folders even when other paths are blocked. Separate paths with commas, e.g. ~\\Reports, D:\\data." } else { "Commands can read and edit these files and folders even when other paths are blocked. Separate paths with commas, e.g. ~/Reports, /data/out." }, |a| &mut a.write),
    (Privilege::Read, "Readable paths", if cfg!(windows) { "Commands can read these files and folders even when other paths are blocked. Separate paths with commas, e.g. ~\\Documents, ~\\data." } else { "Commands can read these files and folders even when other paths are blocked. Separate paths with commas, e.g. ~/Documents, ~/data." }, |a| &mut a.read),
    (Privilege::Network, "Allowed hosts", "Allow connections on ports 80 and 443 even if Network is set to Block. Separate hosts with commas, e.g. github.com, *.crates.io.", |a| &mut a.hosts),
    (Privilege::Env, "Shared variables", "Share these variables with commands even when other variables are blocked. Separate names with commas, e.g. EDITOR, PAGER.", |a| &mut a.env),
];

/// An endpoint by its provider's name, else by its URL.
fn endpoint_name(url: &str) -> &str {
    PRESETS.iter().find(|p| p.url == url).map_or(url, |p| p.name)
}

/// One line on the model for `role`, or on what it still needs.
fn model_line(c: &Config, role: Role) -> String {
    if role == Role::Agents && c.agents_follow() {
        return SAME_MODEL.into();
    }
    let url = c.endpoint_of(role);
    let at = endpoint_name(&url);
    if c.missing_key(role).is_some() {
        return format!("No API key for {at}. Press Enter to add one.");
    }
    if c.missing_model(role).is_some() {
        return format!("No model chosen for {at}. Press Enter to choose one.");
    }
    let o = c.options_of(role);
    let options = if o.is_default() { String::new() } else { format!(" ({})", o.summary()) };
    format!("{} at {at}{options}", c.model_of(role))
}

/// The protocol a role's endpoint speaks, by its URL.
fn protocol_of(c: &Config, role: Role) -> Protocol {
    cube_llm::route::deterministic(&c.endpoint_of(role)).protocol
}

/// A row in the panel of a model.
#[derive(Clone, Copy, PartialEq)]
enum Part {
    Endpoint,
    ApiKey,
    Model,
    Opt(Opt),
}

impl Part {
    fn all() -> Vec<Part> {
        [Part::Endpoint, Part::ApiKey, Part::Model].into_iter().chain(OPTS.map(|o| Part::Opt(o.0))).collect()
    }
    fn label(self) -> &'static str {
        match self {
            Part::Endpoint => "Endpoint",
            Part::ApiKey => "API key",
            Part::Model => "Model",
            Part::Opt(opt) => OPTS.iter().find(|x| x.0 == opt).map_or("", |x| x.1),
        }
    }
    fn help(self, c: &Config, role: Role) -> &'static str {
        match (self, role) {
            (Part::Opt(opt), _) => opt.help(&c.options_of(role)),
            _ => self.fixed_help(role),
        }
    }
    fn fixed_help(self, role: Role) -> &'static str {
        match (self, role) {
            (Part::Endpoint, _) => "Choose a provider or enter an OpenAI-compatible or Anthropic server URL.",
            (Part::ApiKey, _) => "Cube saves one key for each endpoint, for every model used there. Leave blank to use an environment variable or connect without a key.",
            (Part::Model, Role::Cube) => "Choose a model that can read screenshots, or enter its ID.",
            (Part::Model, Role::Agents) => "Choose a model, or enter its ID. To use the computer it must read screenshots.",
            (Part::Opt(_), _) => "",
        }
    }
    /// Every text `help` can give, so the space for it stays the same.
    fn helps(role: Role) -> impl Iterator<Item = &'static str> {
        Part::all().into_iter().map(move |p| p.fixed_help(role)).chain(Opt::helps())
    }
    /// ←→ step through values.
    fn steps(self) -> bool {
        match self {
            Part::Endpoint => true,
            Part::ApiKey | Part::Model => false,
            Part::Opt(opt) => opt.steps(),
        }
    }
    fn value(self, c: &Config, role: Role) -> String {
        let e = c.endpoint_of(role);
        match self {
            Part::Endpoint if role == Role::Agents && c.agent_endpoint.trim().is_empty() => format!("{SAME_MODEL} ({})", endpoint_name(&e)),
            Part::Endpoint => {
                let from = role == Role::Cube && c.endpoint.trim().is_empty() && std::env::var_os("CUBE_LLM_URL").is_some();
                let from = from.then(|| "from CUBE_LLM_URL".to_string());
                match endpoint_name(&e) {
                    name if name == e => with_facts(&e, from),
                    name => with_facts(name, std::iter::once(e.clone()).chain(from)),
                }
            }
            Part::ApiKey => match c.key_of(role) {
                (k, KeySource::Settings) => format!("Saved (••••{})", k.chars().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect::<String>()),
                (_, KeySource::Env(var)) => format!("From {var}"),
                (_, KeySource::NotNeeded) => "None (endpoint on this machine)".into(),
                (_, KeySource::Missing) => match cube_llm::route::preset(&e).map(|p| p.keys_page).filter(|u| !u.is_empty()) {
                    Some(page) => format!("Not set (make one at {page})"),
                    None => "Not set".into(),
                },
            },
            Part::Model => match c.model_of(role) {
                m if m.is_empty() => "None chosen. Press Enter to list the endpoint’s models.".into(),
                m if role == Role::Agents && c.own_model(role).is_none() && e == c.endpoint() => format!("{SAME_MODEL} ({m})"),
                m => m,
            },
            Part::Opt(opt) => opt.value(&c.options_of(role), protocol_of(c, role)),
        }
    }
}

enum Screen {
    /// What you told Cube, what it does, and the input.
    Home,
    Settings { sel: usize },
    Sessions(SessionPicker),
    /// Your messages, to go back to before one.
    Rewind(RewindPicker),
    /// The background agents.
    Agents(AgentList),
    /// What changed in this session, and which part of it shows.
    Diff(RefCell<Changes>, RefCell<Pane>),
    Help,
    /// A newer release, and whether to install it.
    Update,
}

/// A newer release. The main screen says there is one and nothing opens by
/// itself, as you may be typing: `/update` opens its screen.
struct Offer {
    release: Arc<Release>,
    state: Install,
}

/// What is confirmed before it is done: only what loses or stops something.
/// What can be undone or resumed just happens, and the message says how.
#[derive(Clone)]
enum Doubt {
    /// A security rule of yours, by its place among them.
    DeleteRule(usize),
    /// The endpoint in use for a role.
    DeleteEndpoint(Role),
    DeleteSession(sessions::Listed),
    /// Open this session: what another Cube runs in it stops, and the
    /// conversation here is lost if `loses`.
    OpenSession { session: sessions::Listed, runs: Option<String>, loses: bool },
    /// Go back to before a message, where this session isn't saved.
    Rewind(RewindPoint),
    /// Start a new session, where this one isn't saved. `typed`: with /clear.
    NewSession { typed: bool },
    /// Quit, or restart into the updated cube (`App::restart`), with commands left running.
    Quit(Vec<String>),
    /// Install the release offered.
    Update,
}

/// A question before something is done, over the screen it is about. `y` does
/// it, `n` and Esc never do, and a variant has a letter of its own.
struct Confirm {
    what: Doubt,
    /// What waited for your answer when it opened. Anything newer goes first.
    over: Asks,
    /// It came up by itself, or from under something else: its keys count only
    /// once it has been in view for `CLICK_GUARD`, as clicks always do.
    waits: Cell<bool>,
    /// Since when it is in view.
    since: Cell<Option<Instant>>,
    pane: RefCell<Pane>,
}

impl Confirm {
    /// Whether it has been in view long enough for a key or click to be meant for it.
    fn settled(&self) -> bool {
        self.since.get().is_some_and(|at| at.elapsed() >= CLICK_GUARD)
    }
}

/// A confirmation in words.
struct Asking {
    title: &'static str,
    /// The question, then what is lost or stopped.
    lines: Vec<String>,
    /// Keys and what they do; `n` is always the last.
    buttons: Vec<(char, &'static str)>,
}

enum Install {
    Asked,
    /// Hands back the updated cube, to restart into.
    Running(mpsc::Receiver<Result<PathBuf, String>>),
    Failed(String),
}

struct Perms {
    ax: bool,
    screen: bool,
    input: bool,
    key: KeySource,
    /// A command that makes capture cheap (Linux: KWin's screenshot grant).
    capture_fix: Option<String>,
}

impl Perms {
    /// Nothing left to set up.
    fn ready(&self) -> bool {
        self.ax && self.screen && self.input && self.key != KeySource::Missing && self.capture_fix.is_none()
    }
    fn check(cfg: &Config) -> Self {
        Self {
            ax: platform::ax::is_trusted(),
            screen: platform::session::can_record_screen(),
            input: platform::session::can_listen_to_input(),
            key: cfg.api_key().1,
            capture_fix: platform::session::capture_fix(),
        }
    }
}

/// Cut text to `width` columns, line by line.
pub fn wrap_hard(text: &str, width: usize) -> Vec<(Join, String)> {
    let width = width.max(1);
    let mut rows = vec![];
    for line in text.lines() {
        let (mut start, mut used, mut join) = (0, 0, Join::Break);
        for (i, c) in line.char_indices() {
            let cols = c.width().unwrap_or(0);
            if used + cols > width && used > 0 {
                rows.push((join, line[start..i].to_string()));
                join = Join::Split;
                start = i;
                used = 0;
            }
            used += cols;
        }
        rows.push((join, line[start..].to_string()));
    }
    rows
}

type Flash = Option<(String, Color)>;

/// Something was done.
fn green(text: impl Into<String>) -> Flash {
    Some((text.into(), Color::Green))
}

/// You need to do something.
fn yellow(text: impl Into<String>) -> Flash {
    Some((text.into(), Color::Yellow))
}

/// It failed.
fn red(text: impl Into<String>) -> Flash {
    Some((text.into(), Color::LightRed))
}

struct App {
    shared: Arc<Board>,
    /// Everything sent to Cube goes through here.
    cube: Handle,
    /// The board version last drawn, and the seconds left in its countdown.
    drawn: Cell<(u64, Option<u64>)>,
    voice: Voice,
    cfg: Config,
    /// The session whose draft was looked for.
    draft_of: String,
    /// As last read or saved: what differs is this Cube's change.
    saved: Config,
    screen: Screen,
    perms: Perms,
    log_path: String,
    /// One message in the bottom border of the lowest box, cleared by the
    /// next key. There it never takes the footer's keys or moves anything.
    flash: Flash,
    /// What you're typing to Cube; kept while you visit settings.
    input: Editor,
    reply: Editor,
    /// The images pasted into either, by the number in their marker there.
    pasted: Vec<Pasted>,
    /// What was hidden in the text you are writing.
    hidden: Vec<Hidden>,
    /// The question `reply` was typed for.
    reply_for: Option<String>,
    /// What waits for your yes or no before it is done.
    confirm: Option<Confirm>,
    /// Keys go to Cube's question only from then: it came up over a
    /// confirmation or from under one, and they may be meant for that.
    question_from: Option<Instant>,
    /// The updated cube: quitting restarts into it.
    restart: Option<PathBuf>,
    /// `/exit` was typed, and nothing is left to ask about.
    exits: bool,
    /// An endpoint stepped to with ←→ is saved but reaches the engine only
    /// once you leave its row: passing a provider doesn't switch to it.
    unsent: bool,
    /// The setting selected when help opened, to go back to. None: it opened
    /// from the main screen.
    help_back: Option<usize>,
    /// What you did in the list of commands.
    slash: SlashList,
    /// Finds folders for `/cd`.
    finder: Finder,
    folders: RefCell<FoldersFound>,
    /// Finds files for an `@`.
    file_finder: mentions::Finder,
    files: RefCell<FilesFound>,
    /// The approval on screen: a new question starts at the top.
    approval: RefCell<Option<Shown>>,
    /// The entry selected in the activity log and shown in full, by its number
    /// (see `Shared::log_dropped`), so new entries don't move it. Replies are
    /// in full without it.
    expanded: Option<u64>,
    /// The message opened under "Your messages": a newer one starts closed.
    told_open: Option<String>,
    help: RefCell<Pane>,
    /// Cube's question.
    asked: RefCell<Pane>,
    /// The settings, what the selected one does (or the selected request
    /// option), and the setup.
    list: RefCell<Pane>,
    about: RefCell<Pane>,
    setup: RefCell<Pane>,
    /// The request options, tools or security rules.
    opt_list: RefCell<Pane>,
    now_view: RefCell<Pane>,
    log_view: Cell<LogView>,
    reply_rows: RefCell<ReplyRows>,
    /// Clickable regions of the last frame.
    hits: RefCell<Vec<(Rect, Hit)>>,
    /// Text that can be selected in the last frame, and the frame itself.
    texts: RefCell<Vec<TextArea>>,
    last: RefCell<Buffer>,
    /// What waited for your answer in it.
    last_asks: RefCell<Asks>,
    /// The left button is down on text.
    select: Option<Select>,
    /// Text to put on the clipboard (`ui_main` does).
    copy: Option<String>,
    /// Choosing a model from the endpoint's list.
    picker: Option<Picker>,
    /// `/model` opened it: from there it goes back to the main screen.
    picker_only: bool,
    /// The endpoint's model list, fetched in the background.
    models: Arc<Mutex<ModelList>>,
    panel: Option<Panel>,
    /// A newer release (`update::check`), and the screen that offers it.
    offer: Option<Offer>,
    update_view: RefCell<Pane>,
}

/// The left button went down on text: letting go there is a click, and
/// dragging selects. Until then the screen stays as it was, so the text
/// doesn't move under the pointer.
struct Select {
    text: TextArea,
    from: Position,
    to: Position,
    dragged: bool,
    /// What a click there does.
    hit: Option<Hit>,
    screen: Buffer,
    /// What waits for your answer in `screen`. Anything new has to show at once.
    asks: Asks,
    /// When the pointer last moved.
    at: Instant,
}

/// What the list over the activity log offers.
enum Choice {
    Command(&'static commands::Entry),
    Folder(Folder),
    /// A file or folder, as `mentions::Finder` lists it.
    File(String),
}

/// The folders found for `/cd`, and what for: they are looked up on disk, and
/// the list is asked for several times a frame.
#[derive(Default)]
struct FoldersFound {
    of: Option<(String, u64, Option<PathBuf>)>,
    folders: Vec<Folder>,
}

/// The same for the files found for an `@`.
#[derive(Default)]
struct FilesFound {
    of: Option<(String, u64, Option<PathBuf>)>,
    files: Vec<String>,
}

/// The list of commands, open while you type the name of one, of folders,
/// while you type one for `/cd`, or of files, after an `@`. What you did in
/// it is about one text in the message box: with another it starts afresh.
#[derive(Default)]
struct SlashList {
    of: String,
    sel: usize,
    /// Esc closed it.
    shut: bool,
}

/// Whether the key was pressed alone, Shift aside: Ctrl+Y is an editor's
/// yank, not a yes.
fn alone(k: &KeyEvent) -> bool {
    !k.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER)
}

/// The approval and the question waiting for your answer.
type Asks = (Option<Approval>, Option<String>);

fn asks(s: &Shared) -> Asks {
    (s.pending.clone(), if let State::Question(q) = &s.state { Some(q.clone()) } else { None })
}

/// Whether anything waits for your answer.
fn asking(s: &Shared) -> bool {
    s.pending.is_some() || matches!(s.state, State::Question(_))
}

/// Some terminals don't say when the button is let go outside the window:
/// a selection left alone this long ends, so the screen goes on.
const SELECT_IDLE: Duration = Duration::from_secs(10);

/// An approval as drawn, and when it first showed.
struct Shown {
    q: Approval,
    at: Instant,
    pane: Pane,
}

/// Rows in a box that may be too short for them, as last drawn: the rest
/// scrolls.
#[derive(Default)]
struct Pane {
    /// The text it shows: another one starts at its top.
    of: String,
    area: Rect,
    /// The first row shown, how many fit, and how many there are.
    top: usize,
    rows: usize,
    all: usize,
}

impl Pane {
    fn show(&mut self, of: &str) {
        if self.of != of {
            *self = Self { of: of.into(), ..Self::default() };
        }
    }
    fn fit(&mut self, area: Rect, rows: usize, all: usize) {
        (self.area, self.rows, self.all) = (area, rows, all);
        self.top = self.top.min(self.max());
    }
    /// How far it can scroll: 0 when everything shows.
    fn max(&self) -> usize {
        self.all.saturating_sub(self.rows)
    }
    /// Scroll as little as shows `rows`, or their start if they don't fit.
    fn follow(&mut self, rows: Range<usize>) {
        self.top = self.top.max(rows.end.saturating_sub(self.rows)).min(rows.start).min(self.max());
    }
    /// False when it is already as far as it goes.
    fn scroll(&mut self, by: isize) -> bool {
        let to = self.top.saturating_add_signed(by).min(self.max());
        std::mem::replace(&mut self.top, to) != to
    }
    fn key(&mut self, code: KeyCode) -> bool {
        scroll_step(code, self.rows).is_some_and(|by| self.scroll(by))
    }
    fn range(&self) -> String {
        format!("lines {}–{} of {}", self.top + 1, self.top + self.rows, self.all)
    }
}

/// Which part of the activity log shows.
#[derive(Clone, Copy, Default)]
struct LogView {
    /// Keep the first line of this entry on this row, which may be out of
    /// view. None: at the end, so new entries move it along, an open one too.
    hold: Option<(u64, isize)>,
    /// An entry was just opened: scroll as little as shows it.
    reveal: bool,
    /// The same for the first entry shown, and how many rows and columns
    /// fit, as last drawn.
    first: (u64, isize),
    rows: usize,
    width: usize,
    /// The last entry shown.
    last: u64,
}

/// How many rows each reply in the activity log takes, by its number, in a
/// log this wide: laying out all their Markdown for every frame would be slow.
#[derive(Default)]
struct ReplyRows {
    width: usize,
    rows: HashMap<u64, usize>,
}

impl ReplyRows {
    /// Forget those of another width, and entries before number `oldest`.
    fn keep(&mut self, width: usize, oldest: u64) {
        if self.width != width {
            *self = Self { width, ..Self::default() };
        }
        self.rows.retain(|id, _| *id >= oldest);
    }

    fn of(&mut self, id: u64, e: &ambient::Entry) -> usize {
        let width = self.width;
        *self.rows.entry(id).or_insert_with(|| entry_lines(e, false, width).len())
    }
}

/// The endpoint and key a model list was fetched with.
type ListOf = (String, String);

#[derive(Default)]
struct ModelList {
    from: ListOf,
    state: Models,
}

#[derive(Clone, Default)]
enum Models {
    #[default]
    Loading,
    Ready(Vec<String>),
    Failed(String),
}

struct Picker {
    filter: Editor,
    /// The highlighted match; None: the model in use, else the first.
    sel: Option<usize>,
    /// Whose model it chooses.
    role: Role,
}

/// A match contains every word of the filter, in any order.
fn search(filter: &Editor) -> impl Fn(&str) -> bool {
    let words: Vec<_> = filter.value().split_whitespace().map(str::to_lowercase).collect();
    move |s| words.iter().all(|word| s.to_lowercase().contains(word))
}

impl Picker {
    /// Models with every word of the filter in them.
    fn matches<'a>(&self, models: &'a [String]) -> Vec<&'a String> {
        let matches = search(&self.filter);
        models.iter().filter(|m| matches(m)).collect()
    }

    fn selected(&self, matches: &[&String], current: &str) -> usize {
        self.sel.unwrap_or_else(|| matches.iter().position(|m| *m == current).unwrap_or(0)).min(matches.len().saturating_sub(1))
    }
}

/// The background agents of this session, in the order they were started:
/// see what one did, or stop it.
#[derive(Default)]
struct AgentList {
    sel: usize,
    /// The one whose log is open, and which part of that shows.
    open: Option<String>,
    log: RefCell<Pane>,
    rows: RefCell<LogRows>,
}

/// An agent's log in rows, kept between frames: wrapping all of a long one
/// for each would make scrolling lag.
#[derive(Default)]
struct LogRows {
    /// See `AgentLog::of`.
    of: u64,
    width: usize,
    /// The number of the first entry.
    start: u64,
    entries: VecDeque<Vec<Row>>,
    /// What its model thinks now, which grows.
    thinking: Vec<Row>,
}

impl LogRows {
    /// What `Handle::agent_log` can leave out at this width.
    fn had(&self, width: usize) -> (u64, u64) {
        if width == self.width { (self.of, self.start + self.entries.len() as u64) } else { (0, 0) }
    }
    /// `log` has what came after `had(width)`.
    fn update(&mut self, log: AgentLog, width: usize) {
        if (log.of, width) != (self.of, self.width) {
            *self = Self { of: log.of, width, start: log.start, ..Self::default() };
        }
        let gone = (log.start.saturating_sub(self.start) as usize).min(self.entries.len());
        self.entries.drain(..gone);
        self.start = log.start;
        self.entries.extend(log.new.into_iter().map(|e| agent_entry(e, width)));
        self.thinking = log.thinking.map(|e| agent_entry(e, width)).unwrap_or_default();
    }
    fn len(&self) -> usize {
        self.entries.iter().map(Vec::len).sum::<usize>() + self.thinking.len()
    }
    fn iter(&self) -> impl Iterator<Item = &Row> {
        self.entries.iter().flatten().chain(&self.thinking)
    }
}

/// The saved sessions: open, rename or delete one.
struct SessionPicker {
    filter: Editor,
    sel: usize,
    rename: Option<Editor>,
    /// Read in the background: counting their files can take a moment.
    list: Arc<Mutex<Option<Vec<sessions::Listed>>>>,
}

/// The messages the conversation can go back to, newest first.
struct RewindPicker {
    points: Vec<RewindPoint>,
    sel: usize,
}

impl RewindPicker {
    fn selected(&self) -> Option<&RewindPoint> {
        self.points.get(self.sel)
    }
}

impl SessionPicker {
    fn new(cube: &Handle) -> Self {
        let p = Self { filter: Editor::default(), sel: 0, rename: None, list: Default::default() };
        p.load(cube);
        p
    }

    fn load(&self, cube: &Handle) {
        let (list, cube) = (self.list.clone(), cube.clone());
        std::thread::spawn(move || {
            let all = cube.sessions();
            *list.lock().unwrap() = Some(all);
            cube.shared.touch();
        });
    }

    /// Sessions with every word of the filter in their title. None: not read yet.
    fn matches(&self) -> Option<Vec<sessions::Listed>> {
        let matches = search(&self.filter);
        let list = self.list.lock().unwrap();
        let all = list.as_ref()?.iter();
        Some(all.filter(|s| matches(&s.title)).cloned().collect())
    }

    fn selected(&self) -> Option<sessions::Listed> {
        let mut found = self.matches()?;
        let at = self.sel.min(found.len().checked_sub(1)?);
        Some(found.swap_remove(at))
    }
}

fn match_count(title: &str, found: usize, all: usize) -> String {
    if found == all { format!("{title} ({all})") } else { format!("{title} ({found} of {all})") }
}

/// A session as the list names it.
fn title_shown(title: &str) -> &str {
    if title.is_empty() { "(untitled)" } else { title }
}

/// A panel over the settings: one of its rows selected, maybe being typed.
struct Panel {
    of: PanelOf,
    sel: usize,
    edit: Option<Editor>,
    /// The security rule being typed, a draft until all three fields have
    /// been confirmed, and the field `edit` is for.
    rule: Rule,
    field: RuleField,
}

#[derive(Clone, Copy, PartialEq)]
enum PanelOf {
    /// The endpoint, key, model and options of one role: `Part::all`.
    Model(Role),
    /// `config::TOOLS`.
    Tools,
    /// What shell commands may do: `access_rows`.
    Access,
    /// Cube's rules, yours, then the row for adding one.
    Security,
}

impl Panel {
    fn new(of: PanelOf) -> Self {
        Self { of, sel: 0, edit: None, rule: Rule::default(), field: RuleField::Name }
    }

    fn rows(&self, c: &Config) -> usize {
        match self.of {
            PanelOf::Model(_) => Part::all().len(),
            PanelOf::Tools => TOOLS.len(),
            PanelOf::Access => access_rows().len(),
            PanelOf::Security => BUILTIN.len() + c.security_rules.len() + 1,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum RuleField {
    Name,
    Pattern,
    Until,
}

#[derive(Clone, Copy, PartialEq)]
enum Opt {
    Temperature,
    TopP,
    MaxTokens,
    Context,
    Reasoning,
    ToolChoice,
    KeepReasoning,
    Extra,
}

/// Each request option, with its label and help (as in `FIELDS`).
const OPTS: [(Opt, &str, &str); 8] = [
    (Opt::Temperature, "Temperature", "Higher values make responses more varied."),
    (Opt::TopP, "Top P", "Lower values narrow the range of words the model considers."),
    (Opt::MaxTokens, "Max output tokens", "Limit the length of each reply."),
    (Opt::Context, "Soft context limit", "Lower limits summarize older activity sooner and can reduce costs."),
    (Opt::Reasoning, "Reasoning effort", "Choose how much effort the model spends thinking. Models take different levels."),
    (Opt::ToolChoice, "Tool choice", ""),
    (Opt::KeepReasoning, "Keep reasoning", "Share earlier reasoning with the model on later turns."),
    (Opt::Extra, "Extra fields", "Add or override request fields with a JSON object like {\"top_k\": 40}. Use null to remove a field."),
];

/// What each always-on tool lets the model do, by its name in `config::TOOLS`.
fn tool_help(name: &str) -> &'static str {
    match name {
        "computer" => "See and control apps when a request needs it. Off: Cube never sees the screen.",
        "ask" => "Ask a question and wait for your answer.",
        "idle" => "Wait, keep watching the screen, and set or cancel a timer.",
        cube_core::tools::NAME => cube_core::os::CODE_HELP,
        cube_core::subagent::TOOL => "Start background agents that work on tasks of their own while Cube goes on. Each makes its own model calls, so this costs more. They have a shell if it is on, and take turns on screen unless Capture scope is Active window. They use at most 80 % of the hourly budget.",
        _ => "",
    }
}

const TEMPERATURES: [Option<f64>; 5] = [None, Some(0.0), Some(0.5), Some(0.7), Some(1.0)];
const TOP_PS: [Option<f64>; 4] = [None, Some(0.9), Some(0.95), Some(1.0)];
const MAX_TOKENS: [Option<u64>; 9] = [None, Some(1024), Some(2048), Some(4096), Some(8192), Some(16384), Some(32_000), Some(64_000), Some(cube_llm::options::MAX_TOKENS)];
const CONTEXTS: [u64; 8] = [8_000, 16_000, 32_000, 64_000, CONTEXT, 200_000, 400_000, 1_000_000];
const TOOL_CHOICES: [ToolChoice; 3] = [ToolChoice::Off, ToolChoice::Auto, ToolChoice::Forced];

/// Whether a protocol has this level of reasoning effort, as far as Cube knows.
fn takes(protocol: Protocol, level: &str) -> bool {
    protocol == Protocol::OpenAi || efforts(protocol).iter().any(|e| e.eq_ignore_ascii_case(level.trim()))
}

fn tool_choice_help(choice: ToolChoice) -> &'static str {
    match choice {
        ToolChoice::Auto => "The model decides when to use a tool.",
        ToolChoice::Forced => "The model must use a tool on every turn.",
        ToolChoice::Off => "Cube leaves this out of the request, so the provider’s default applies.",
    }
}

/// The next value in `list` from `cur` (one not in the list starts before it).
fn step<T: PartialEq + Clone>(list: &[T], cur: &T, dir: i32) -> T {
    let n = list.len() as i32;
    let next = match list.iter().position(|x| x == cur) {
        Some(i) => (i as i32 + dir).rem_euclid(n),
        None if dir < 0 => n - 1,
        None => 0,
    };
    list[next as usize].clone()
}

fn tokens(n: u64) -> String {
    format!("{} tokens", cube_llm::options::token_count(n))
}

/// A typed token count: 16000 or 16k.
fn typed_tokens(v: &str) -> Option<u64> {
    let (digits, scale) = v.strip_suffix(['k', 'K']).map_or((v, 1), |digits| (digits, 1000));
    digits.parse::<u64>().ok()?.checked_mul(scale)
}

impl Opt {
    /// What the option does, or what the choice it is on does.
    fn help(self, o: &Options) -> &'static str {
        match self {
            Opt::ToolChoice => tool_choice_help(o.tool_choice),
            _ => OPTS.iter().find(|x| x.0 == self).map_or("", |x| x.2),
        }
    }
    /// Every text `help` can give.
    fn helps() -> impl Iterator<Item = &'static str> {
        OPTS.iter().map(|o| o.2).chain(TOOL_CHOICES.map(tool_choice_help))
    }
    fn value(self, o: &Options, protocol: Protocol) -> String {
        match self {
            Opt::MaxTokens if let Some(n) = o.max_tokens => tokens(n),
            // Messages requires one.
            Opt::MaxTokens if protocol == Protocol::Anthropic => "The model’s maximum".into(),
            Opt::Context => tokens(o.context.unwrap_or(CONTEXT)),
            Opt::ToolChoice if o.tool_choice == ToolChoice::Auto => "Auto".into(),
            Opt::ToolChoice if o.tool_choice == ToolChoice::Forced => "Required".into(),
            Opt::Reasoning if let Some(level) = o.reasoning.as_deref().filter(|e| !takes(protocol, e)) => match effort(protocol, level, &Default::default()) {
                Some(sent) => format!("{level} (sent as {sent})"),
                None => format!("{level} (not sent)"),
            },
            Opt::KeepReasoning => if o.drop_reasoning { "Off" } else { "On" }.into(),
            Opt::Extra if o.extra.is_empty() => "None".into(),
            _ => self.set(o).unwrap_or_else(|| "Provider default".into()),
        }
    }
    fn steps(self) -> bool {
        self != Opt::Extra
    }
    /// What typing starts from: the value you set, if you did.
    fn set(self, o: &Options) -> Option<String> {
        match self {
            Opt::Temperature => o.temperature.map(|v| v.to_string()),
            Opt::TopP => o.top_p.map(|v| v.to_string()),
            Opt::MaxTokens => o.max_tokens.map(|n| n.to_string()),
            Opt::Context => o.context.map(|n| n.to_string()),
            Opt::Reasoning => o.reasoning.clone(),
            Opt::ToolChoice | Opt::KeepReasoning => None,
            Opt::Extra => (!o.extra.is_empty()).then(|| serde_json::Value::Object(o.extra.clone()).to_string()),
        }
    }
    fn adjust(self, o: &mut Options, protocol: Protocol, dir: i32) {
        match self {
            Opt::Temperature => o.temperature = step(&TEMPERATURES, &o.temperature, dir),
            Opt::TopP => o.top_p = step(&TOP_PS, &o.top_p, dir),
            Opt::MaxTokens => o.max_tokens = step(&MAX_TOKENS, &o.max_tokens, dir),
            Opt::Context => {
                let current = o.context.unwrap_or(CONTEXT);
                let next = if dir < 0 {
                    CONTEXTS.iter().rev().find(|&&n| n < current)
                } else {
                    CONTEXTS.iter().find(|&&n| n > current)
                };
                if let Some(&size) = next {
                    o.context = (size != CONTEXT).then_some(size);
                }
            }
            Opt::Reasoning => {
                let levels: Vec<Option<&str>> = std::iter::once(None).chain(efforts(protocol).iter().copied().map(Some)).collect();
                o.reasoning = step(&levels, &o.reasoning.as_deref(), dir).map(String::from);
            }
            Opt::ToolChoice => o.tool_choice = step(&TOOL_CHOICES, &o.tool_choice, dir),
            Opt::KeepReasoning => o.drop_reasoning = !o.drop_reasoning,
            Opt::Extra => {}
        }
    }
    /// Read what was typed; empty is as if never set.
    fn set_text(self, o: &mut Options, protocol: Protocol, v: &str) -> Result<(), String> {
        let v = v.trim();
        let number = || v.parse::<f64>().ok().filter(|x| x.is_finite()).ok_or_else(|| format!("“{v}” isn’t a number"));
        match self {
            Opt::Temperature => o.temperature = if v.is_empty() { None } else { Some(number()?) },
            Opt::TopP => o.top_p = if v.is_empty() { None } else { Some(number()?) },
            Opt::MaxTokens => o.max_tokens = if v.is_empty() { None } else { Some(typed_tokens(v).ok_or_else(|| format!("“{v}” isn’t a whole number"))?) },
            Opt::Context if v.is_empty() => o.context = None,
            Opt::Context => {
                let size = typed_tokens(v)
                    .filter(|&n| n >= CONTEXTS[0])
                    .ok_or("Enter at least 8,000 tokens, like 16k or 16000")?;
                o.context = (size != CONTEXT).then_some(size);
            }
            Opt::Reasoning if v.is_empty() => o.reasoning = None,
            Opt::Reasoning => {
                if !takes(protocol, v) {
                    return Err(format!("Anthropic doesn’t take “{v}”. Enter one of these: {}.", efforts(protocol).join(", ")));
                }
                o.reasoning = effort(protocol, v, &Default::default()).map(String::from);
            }
            // Never typed: only reset.
            Opt::ToolChoice => o.tool_choice = ToolChoice::default(),
            Opt::KeepReasoning => o.drop_reasoning = false,
            Opt::Extra => {
                o.extra = match serde_json::from_str(if v.is_empty() { "{}" } else { v }) {
                    Ok(serde_json::Value::Object(m)) => m,
                    Ok(_) => return Err("Extra fields must be a JSON object: {…}".into()),
                    Err(e) => return Err(format!("Not JSON: {e}")),
                };
                if let Some(k) = o.extra.keys().find(|k| RESERVED.contains(&k.as_str())) {
                    return Err(format!("“{k}” carries the conversation and can’t be set here"));
                }
            }
        }
        Ok(())
    }
}

/// What a click on a drawn region does. Regions are recorded as each frame
/// is drawn, so a click always means what was on screen.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Hit {
    /// The same as pressing this key.
    Key(KeyCode, KeyModifiers),
    /// An approval button: its key, once the request has been on screen
    /// for `CLICK_GUARD`.
    Answer(char),
    /// A button of the confirmation, by its key; it has to be settled too.
    Confirm(char),
    /// Open or close this activity entry (by number), whose first line is
    /// on this row of the log.
    Entry(u64, isize),
    /// Open or close the newest of your messages, where it is cut.
    Told,
    /// A settings row: select it; once selected, change it (the arrows
    /// step down or up, the rest of the row is Enter).
    Field(usize, i32),
    /// A model in the picker, by its place among the matches: choose it.
    Model(usize),
    /// A command, by its place in the list: put it in the message box.
    Slash(usize),
    /// A saved session, by its place among the matches: select it; once
    /// selected, open it.
    Session(usize),
    /// A message to go back to, by its place in the list: the same.
    Point(usize),
    /// A background agent: select it; once selected, open its log.
    Agent(usize),
    /// A row of the panel: select it; once selected, change or edit it.
    Row(usize),
}

/// How long quitting waits for the engine to stop on its own.
const QUIT_GRACE: Duration = Duration::from_millis(1500);

/// An approval can pop up under a click or a key meant for something else,
/// such as the request before it: it takes neither until it has been visible
/// this long.
const CLICK_GUARD: Duration = Duration::from_millis(600);

/// Whether ↑↓ or a click opens this entry in full: replies, reasoning, looks
/// and your messages always, any other where it has more to show or its line is cut at
/// `width`.
fn expands(e: &ambient::Entry, width: usize) -> bool {
    e.more.is_some() || e.diff.is_some() || matches!(e.kind, Kind::Tell | Kind::End | Kind::Thought | Kind::Look | Kind::Idle | Kind::User) || one_line(&entry_text(e)).width() > entry_room(width)
}

/// An entry's text, and the background agent it is about.
fn entry_text(e: &ambient::Entry) -> Cow<'_, str> {
    match &e.agent {
        // Those name it themselves.
        Some(name) if e.kind != Kind::Agent => format!("{name}: {}", e.text).into(),
        _ => e.text.as_str().into(),
    }
}

/// The activity log's entries with their numbers (see `Shared::log_dropped`).
/// What a background agent does along the way is only in its own log: here it
/// starts, ends, writes or has an error. What the model thinks now comes last.
fn activity_entries(s: &Shared) -> Vec<(u64, &ambient::Entry)> {
    let shown = |e: &ambient::Entry| e.agent.is_none() || matches!(e.kind, Kind::Agent | Kind::Error);
    (s.log_dropped()..).zip(s.log()).filter(|(_, e)| shown(e)).chain(s.thinking.entry().map(|e| (LIVE, e))).collect()
}

/// The number of what the model thinks now: it has none in the log yet.
const LIVE: u64 = u64::MAX;

/// The rows its newest words get while it isn't open.
const LIVE_ROWS: usize = 4;

/// Clock and tag before each entry's text in the activity log: "hh:mm:ss ",
/// the tag in seven columns, and a space.
const ENTRY_INDENT: usize = 17;

/// Columns for text in a box: less its border and padding.
fn text_width(area: Rect) -> usize {
    area.width.saturating_sub(4) as usize
}

/// Columns for an entry's text in a log this wide.
fn entry_room(width: usize) -> usize {
    width.saturating_sub(ENTRY_INDENT).max(1)
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `offered`: a newer release, if the check at start finds one (`update::check`).
/// Hands back the updated cube, if quitting was to restart into it.
fn ui_main(cube: Handle, voice: Voice, cfg: Config, log_path: String, offered: mpsc::Receiver<Release>, choose: bool) -> Result<Option<PathBuf>, String> {
    // ratatui's own hook restores the terminal whichever thread panics, and
    // leaves the mouse captured: this one takes its place.
    let hook = std::panic::take_hook();
    let mut term = ratatui::init();
    std::panic::set_hook(Box::new(move |info| {
        if ends_the_screen(&std::thread::current()) {
            let _ = execute!(std::io::stdout(), DisableMouseCapture);
            #[cfg(unix)]
            let _ = execute!(std::io::stdout(), DisableBracketedPaste);
            ratatui::restore();
        }
        hook(info);
    }));
    let _ = execute!(std::io::stdout(), EnableMouseCapture);
    // A paste arrives whole, so a line break in it doesn't send the message.
    // The Windows console has no such mode: there `paste::Reader` sees to it.
    #[cfg(unix)]
    let _ = execute!(std::io::stdout(), EnableBracketedPaste);
    #[cfg(unix)]
    follow_terminal(cube.clone());
    let mut app = App::new(cube, voice, cfg, log_path);
    app.shared.lock().suggests = true;
    app.finder = Finder::new();
    if app.cfg.save_sessions
        && let Some(folder) = cube_core::tools::launched()
    {
        app.finder.remember(&folder);
    }
    if choose {
        app.screen = Screen::Sessions(SessionPicker::new(&app.cube));
    }
    if update::just_updated() {
        app.flash = green(format!("Updated to {}", update::version()));
    }
    let mut input = true;
    let mut wide = vec![];
    let mut copying: Option<mpsc::Receiver<(String, Result<(), String>)>> = None;
    #[cfg(windows)]
    let mut reader = crate::paste::Reader::default();
    #[cfg(not(windows))]
    let read = next_event;
    #[cfg(windows)]
    let mut read = |wait| reader.next(wait, next_event, platform::clipboard::text);
    // Read after the wheel, and for after the next frame.
    let mut held = None;
    let r = loop {
        if GONE.load(Ordering::SeqCst) {
            break Ok(app.quit());
        }
        app.forget_stale_reply();
        input |= app.restore_draft();
        input |= app.tend_select();
        input |= app.tend_thought();
        if let Some(Ok((text, set))) = copying.as_ref().map(mpsc::Receiver::try_recv) {
            copying = None;
            app.flash = copied(&text, set);
            input = true;
        }
        if let Ok(r) = offered.try_recv() {
            app.offer = Some(Offer { release: Arc::new(r), state: Install::Asked });
            input = true;
        }
        input |= app.tend_offer();
        if app.restart.is_some() && app.confirm.is_none() {
            break Ok(app.quit());
        }
        if (app.needs_draw() || input)
            && let Err(e) = term.draw(|f| {
                app.draw(f);
                redraw_tails(f.buffer_mut(), &mut wide);
            })
        {
            break Err(e.to_string());
        }
        input = false;
        let next = held.take().map_or_else(|| read(Duration::from_millis(120)), |ev| Ok(Some(ev)));
        let ev = match next {
            Ok(Some(ev)) => ev,
            Ok(None) => continue,
            Err(e) => break Err(e.to_string()),
        };
        // Redraw for anything but the pointer moving (resizes included),
        // unless it is selecting.
        input = app.select.is_some() || !matches!(&ev, Event::Mouse(m) if matches!(m.kind, MouseEventKind::Moved | MouseEventKind::Drag(_)));
        let mut quits = false;
        match ev {
            Event::Key(k) if asks_for_image(&k) && app.takes_images() => app.paste_image(clipboard_image(), true),
            // What some terminals make of pasting an image.
            Event::Paste(text) if text.is_empty() && app.takes_images() => app.paste_image(clipboard_image(), false),
            Event::Key(k) if k.kind == KeyEventKind::Press => quits = !app.key(k),
            Event::Mouse(m) if is_wheel(&m) => {
                let (turns, after) = wheel_turns(m, || read(Duration::ZERO));
                held = after;
                quits = !turns.into_iter().all(|m| app.mouse(m));
            }
            Event::Mouse(m) => quits = !app.mouse(m),
            Event::Paste(text) if app.takes_images() && app.paste_files(&text) => {}
            Event::Paste(text) => app.paste(&text),
            Event::Resize(..) => app.select = None,
            _ => {}
        }
        if quits {
            break Ok(app.quit());
        }
        // One at a time, so the last one stays on the clipboard.
        if copying.is_none()
            && let Some(text) = app.copy.take()
        {
            copying = Some(copy(text));
        }
        app.settle();
    };
    if r.is_err() {
        // The terminal failed: nobody chose to drop this.
        app.keep_draft(true);
    }
    let _ = execute!(std::io::stdout(), DisableMouseCapture);
    #[cfg(unix)]
    let _ = execute!(std::io::stdout(), DisableBracketedPaste);
    ratatui::restore();
    r
}

/// Ctrl+V: terminals paste only text themselves, with other keys. Alt+V is
/// for those that keep Ctrl+V (Windows Terminal).
fn asks_for_image(k: &KeyEvent) -> bool {
    k.kind == KeyEventKind::Press && matches!(k.code, KeyCode::Char('v' | 'V')) && matches!(k.modifiers, KeyModifiers::CONTROL | KeyModifiers::ALT)
}

fn clipboard_image() -> Result<Option<platform::screen::Frame>, String> {
    // Over SSH this machine's clipboard isn't yours: only the terminal reaches it.
    if over_ssh() { Err("the clipboard can’t be read over SSH".into()) } else { platform::clipboard::image() }
}

/// Put `text` on the clipboard, on a thread as another app can hold it up.
/// Hands back what was copied and how it went, for `copied`.
fn copy(mut text: String) -> mpsc::Receiver<(String, Result<(), String>)> {
    // Control characters don't show, so you can't know they are there: a
    // carriage return would run what you paste in a shell.
    text.retain(|c| !c.is_control() || matches!(c, '\n' | '\t'));
    let (tx, rx) = mpsc::channel();
    if over_ssh() {
        let _ = tx.send((text, Err("over SSH".into())));
        return rx;
    }
    std::thread::spawn(move || {
        let set = platform::clipboard::set(&text);
        let _ = tx.send((text, set));
    });
    rx
}

/// What to say about a copy, which the terminal gets to make if Cube couldn't.
fn copied(text: &str, set: Result<(), String>) -> Flash {
    let Err(why) = set else { return green("Copied") };
    // Terminals don't answer, and some ignore it.
    match execute!(std::io::stdout(), crossterm::clipboard::CopyToClipboard::to_clipboard_from(text)) {
        Ok(()) => yellow(format!("Asked the terminal to copy it ({why})")),
        Err(e) => red(format!("Couldn’t copy: {why} ({e})")),
    }
}

/// Wait for a key, or the terminal to go: crossterm reads one that is gone
/// over and over, and never comes back. Returns how long is left to wait for.
#[cfg(unix)]
fn wait_for_input(wait: Duration) -> Duration {
    let mut stdin = libc::pollfd { fd: libc::STDIN_FILENO, events: libc::POLLIN, revents: 0 };
    // A signal, like a resize, ends it early.
    unsafe { libc::poll(&mut stdin, 1, wait.as_millis() as libc::c_int) };
    // Some systems can't wait for a terminal this way.
    if stdin.revents & libc::POLLNVAL != 0 {
        return wait;
    }
    if stdin.revents & (libc::POLLHUP | libc::POLLERR) != 0 {
        GONE.store(true, Ordering::SeqCst);
    }
    Duration::ZERO
}

/// The terminal's next event, waiting up to `wait` for one.
fn next_event(wait: Duration) -> std::io::Result<Option<Event>> {
    #[cfg(unix)]
    let wait = if event::poll(Duration::ZERO)? { wait } else { wait_for_input(wait) };
    if GONE.load(Ordering::SeqCst) {
        return Ok(None);
    }
    if event::poll(wait)? { event::read().map(Some) } else { Ok(None) }
}

fn is_wheel(m: &MouseEvent) -> bool {
    matches!(m.kind, MouseEventKind::ScrollUp | MouseEventKind::ScrollDown)
}

/// The turns of the wheel that wait to be read after `first`, for one frame
/// to show: with a frame for each, a fast wheel gets ahead of the screen. Also
/// the first event that is no turn, for once that frame is drawn, as a click
/// means what is on screen by then. An error comes again at the next read.
fn wheel_turns(first: MouseEvent, mut read: impl FnMut() -> std::io::Result<Option<Event>>) -> (Vec<MouseEvent>, Option<Event>) {
    let mut turns = vec![first];
    loop {
        match read() {
            Ok(Some(Event::Mouse(m))) if is_wheel(&m) => turns.push(m),
            // The pointer trembles as the wheel turns.
            Ok(Some(Event::Mouse(MouseEvent { kind: MouseEventKind::Moved, .. }))) => {}
            Ok(after) => return (turns, after),
            Err(_) => return (turns, None),
        }
    }
}

/// Redraw the second half of every double-width character that has gone since
/// the last frame (`wide`: where those began). ratatui writes only the first
/// half, as most terminals then clear the second; the Windows console leaves
/// it on screen.
fn redraw_tails(buf: &mut Buffer, wide: &mut Vec<Position>) {
    let is_wide = |buf: &Buffer, p: Position| buf.cell(p).is_some_and(|c| c.symbol().width() > 1);
    for p in wide.drain(..) {
        if !is_wide(buf, p)
            && let Some(tail) = buf.cell_mut(Position::new(p.x + 1, p.y))
        {
            tail.set_diff_option(CellDiffOption::AlwaysUpdate);
        }
    }
    wide.extend(buf.area.positions().filter(|&p| is_wide(buf, p)));
}

/// Columns of a running command in the Now panel: a script can be pages long,
/// and the panel takes its rows from the log.
const COMMAND_SHOWN: usize = 240;

/// A command for the Now panel, with a dot at each line break: run together,
/// its lines would read as one other command.
fn command_line(cmd: &str) -> String {
    let lines: Vec<String> = cmd.lines().map(one_line).filter(|l| !l.is_empty()).collect();
    ellipsize(&lines.join(" · "), COMMAND_SHOWN)
}

/// The seconds left until `at`, as a countdown shows them: never 0.
fn secs_to(at: Instant) -> u64 {
    at.saturating_duration_since(Instant::now()).as_millis().div_ceil(1000).max(1) as u64
}

/// A state's badge, its colour, and what it means.
fn state_shown(st: &State) -> (&'static str, Color, String) {
    match st {
        State::Starting => ("STARTING", Color::Blue, "Starting Cube.".into()),
        State::Unavailable(why) => ("NOT READY", Color::Yellow, why.split(cube_core::config::KEYS_PAGE).next().unwrap_or(why).into()),
        State::Held(why) => ("ON HOLD", Color::Blue, why.clone()),
        State::HeldUntil { until, .. } => ("ON HOLD", Color::Blue, until.clone()),
        State::Ready(why) if why.starts_with(ambient::LENT) => ("READY", Color::Green, format!("Ready for your message. {why}.")),
        State::Ready(why) => ("READY", Color::Green, if why == ambient::AWAY { "Ready for your message. Cube looks again once you’re back in the window it works in." } else { "Ready for your message. Cube doesn’t see your screen." }.into()),
        State::Ended(_) => ("ENDED", Color::Blue, "Waiting for your next message.".into()),
        State::WaitingForApp(app) => ("WAITING FOR APP", Color::Blue, format!("Switch back to {app} to continue the plan.")),
        State::Switching(app) => ("SWITCHING", Color::Blue, format!("Switching to {app}.")),
        State::Paused(how) => {
            let by = if how.starts_with(ambient::SECURITY_PAUSE) { format!(" by {how}") } else { String::new() };
            ("PAUSED", Color::Yellow, format!("Paused{by}. Resume with Esc or {}.", cube_core::os::PAUSE_SHORT))
        }
        State::Pausing => ("PAUSING", Color::Yellow, "Pausing.".into()),
        State::Resuming => ("RESUMING", Color::Green, "Resuming.".into()),
        State::Watching => ("WATCHING", Color::Green, "Cube sees the screen, and looks when it changes.".into()),
        State::Spacing(at) => ("WATCHING", Color::Green, format!("Cube sees the screen. It can look again in {} s.", secs_to(*at))),
        State::Yielding(then) => ("WAITING FOR IDLE", Color::Cyan, match then {
            IfBusy::Waits => "Cube looks once you stop typing or using the mouse.".into(),
            IfBusy::ChecksAt(at) => format!("Cube looks once you stop typing or using the mouse, or checks for changes in {} s.", secs_to(*at)),
            IfBusy::LooksOnChange => "Cube looks once the screen changes.".into(),
            IfBusy::DropsSteps => "Cube acts once you stop typing or using the mouse.".into(),
        }),
        State::Looking(view) => ("LOOKING", Color::Magenta, format!("Looking at {view}.")),
        State::Thinking => ("THINKING", Color::Magenta, "Thinking.".into()),
        State::Question(_) => ("WAITING FOR ANSWER", Color::LightYellow, "Waiting for your answer.".into()),
        State::Approval => ("WAITING FOR APPROVAL", Color::LightYellow, "Answer the request below.".into()),
        State::Acting => ("ACTING", Color::LightRed, "Taking desktop actions.".into()),
        State::Running(cmd) => ("RUNNING", Color::LightRed, format!("Running: {}", command_line(cmd))),
    }
}

fn kind_style(k: Kind) -> Style {
    match k {
        Kind::Info | Kind::Idle | Kind::Files => DIM,
        Kind::Look | Kind::Thought => Style::new().magenta(),
        Kind::Act | Kind::Shell => Style::new().light_red().bold(),
        Kind::Step => Style::new().red(),
        Kind::Edit => Style::new().light_cyan().bold(),
        Kind::Tell => Style::new().light_yellow().bold(),
        Kind::Yield => Style::new().cyan(),
        Kind::Hold => Style::new().blue(),
        Kind::End | Kind::Pause => Style::new().yellow(),
        Kind::Agent => Style::new().light_blue().bold(),
        Kind::User => Style::new().green().bold(),
        Kind::Error => Style::new().light_red(),
    }
}

/// What matters less, and what a setting is set to.
pub(crate) const DIM: Style = Style::new().fg(Color::DarkGray);
const CYAN: Style = Style::new().fg(Color::Cyan);

fn panel(title: &str) -> Block<'static> {
    Block::bordered().border_type(BorderType::Rounded).border_style(DIM).padding(Padding::horizontal(1)).title(Span::styled(format!(" {title} "), Style::new().bold()))
}

/// How far a key scrolls text in a box of `rows`, if it does. A page keeps
/// one row of the last.
fn scroll_step(code: KeyCode, rows: usize) -> Option<isize> {
    movement(code, rows.saturating_sub(1).max(1) as isize)
}

fn movement(code: KeyCode, page: isize) -> Option<isize> {
    match code {
        KeyCode::Up => Some(-1),
        KeyCode::Down => Some(1),
        KeyCode::PageUp => Some(-page),
        KeyCode::PageDown => Some(page),
        _ => None,
    }
}

/// Pickers stop at the ends and move ten items per page. Other keys
/// go to the filter where there is one.
fn list_key(k: KeyEvent, at: usize, len: usize, filter: Option<&mut Editor>) -> usize {
    let last = len.saturating_sub(1);
    match movement(k.code, 10) {
        Some(by) => at.min(last).saturating_add_signed(by).min(last),
        None if let Some(ed) = filter => {
            ed.key(k);
            0
        }
        None => at,
    }
}

/// Settings wrap at the ends. Translate their alternate keys only when
/// no editor is taking text.
fn settings_move(code: KeyCode, sel: &mut usize, len: usize) -> KeyCode {
    match code {
        KeyCode::Up | KeyCode::Char('k') => *sel = (*sel + len - 1) % len,
        KeyCode::Down | KeyCode::Char('j') => *sel = (*sel + 1) % len,
        KeyCode::Char('h') => return KeyCode::Left,
        KeyCode::Char('l') => return KeyCode::Right,
        KeyCode::Char('q') => return KeyCode::Esc,
        KeyCode::Char(' ') => return KeyCode::Enter,
        KeyCode::Backspace => return KeyCode::Delete,
        _ => {}
    }
    code
}

/// What scrolls a box, in its title where the footer has no room for it.
const PAGE_KEYS: &str = "PgUp PgDn";

/// `title` with what else there is to say of it in parentheses: a count, a
/// state, which lines show.
fn with_facts(title: &str, facts: impl IntoIterator<Item = String>) -> String {
    let facts: Vec<String> = facts.into_iter().filter(|f| !f.is_empty()).collect();
    if facts.is_empty() { title.to_string() } else { format!("{title} ({})", facts.join(", ")) }
}

/// Share `room` rows among boxes. Each step, in order, raises a box to a
/// height, as far as the rows go; a box too short for its frame gets none.
fn share<const N: usize>(mut room: u16, steps: &[(usize, u16)]) -> [u16; N] {
    let mut heights = [0; N];
    for &(i, to) in steps {
        let more = if heights[i] == 0 && room < 3 { 0 } else { to.saturating_sub(heights[i]).min(room) };
        heights[i] += more;
        room -= more;
    }
    heights
}

/// The most rows "Your messages" takes, unless you open a longer message.
const TOLD_ROWS: usize = 6;

/// The column text starts in: past a box's border and padding. The rows under
/// the boxes start there too, so everything lines up.
const INSET: u16 = 2;

/// A footer key: what to press, what it does, and the key a click presses.
type FootKey = (&'static str, &'static str, Option<(KeyCode, KeyModifiers)>);

/// Lay out footer keys in `width` columns: the gap between keys, and for
/// each row the column and index of each key. Keys stay on one row with wide
/// gaps when they fit, and wrap with narrower gaps when they don't; a key
/// never splits from what it does.
fn pack_keys(keys: &[FootKey], width: u16) -> (u16, Vec<Vec<(u16, usize)>>) {
    let widths: Vec<u16> = keys.iter().map(|(k, what, _)| (k.width() + 1 + what.width()) as u16).collect();
    let one_row = INSET + widths.iter().sum::<u16>() + 3 * widths.len().saturating_sub(1) as u16;
    let gap = if one_row <= width { 3 } else { 2 };
    let mut rows: Vec<Vec<(u16, usize)>> = vec![Vec::new()];
    let mut x = INSET;
    for (i, &w) in widths.iter().enumerate() {
        if x + w > width && !rows.last().is_some_and(Vec::is_empty) {
            rows.push(Vec::new());
            x = INSET;
        }
        if let Some(row) = rows.last_mut() {
            row.push((x, i));
        }
        x += w + gap;
    }
    (gap, rows)
}

/// The last thing you said, read or not.
fn newest_told(s: &Shared) -> Option<&String> {
    s.sent.last().or(s.said.last()).map(|(_, text)| text)
}

/// The most rows of text a message box grows to; past that it scrolls.
const INPUT_ROWS: u16 = 6;

/// What you're typing, boxed: the box's height, what its title says of the
/// lines that show, and its rows. It grows with the text up to `rows` (at
/// least one, at most `INPUT_ROWS`), then scrolls with the cursor, and only
/// then there is something to say.
fn input_box(ed: &Editor, width: u16, rows: u16) -> (u16, Option<String>, Vec<Row>) {
    let (lines, at) = ed.wrapped(width.saturating_sub(4) as usize);
    let all = lines.len();
    let rows = all.min(rows.clamp(1, INPUT_ROWS) as usize);
    let top = (at + 1).saturating_sub(rows);
    let lines_shown = (rows < all).then(|| format!("lines {}–{} of {all}", top + 1, top + rows));
    let shown = lines.into_iter().skip(top).take(rows).map(|l| Row { join: Join::Split, ..l.into() }).collect();
    (rows as u16 + 2, lines_shown, shown)
}

impl App {
    fn new(cube: Handle, voice: Voice, cfg: Config, log_path: String) -> Self {
        let perms = Perms::check(&cfg);
        Self { shared: cube.shared.clone(), cube, drawn: Cell::default(), voice, draft_of: String::new(), saved: cfg.clone(), cfg, screen: Screen::Home, perms, log_path, flash: None, input: Editor::default(), reply: Editor::default(), pasted: vec![], hidden: vec![], reply_for: None, confirm: None, question_from: None, restart: None, exits: false, unsent: false, help_back: None, slash: Default::default(), finder: Finder::default(), folders: Default::default(), file_finder: Default::default(), files: Default::default(), approval: Default::default(), expanded: None, told_open: None, help: Default::default(), asked: Default::default(), list: Default::default(), about: Default::default(), setup: Default::default(), opt_list: Default::default(), now_view: Default::default(), log_view: Default::default(), reply_rows: Default::default(), hits: Default::default(), texts: Default::default(), last: Default::default(), last_asks: Default::default(), select: None, copy: None, picker: None, picker_only: false, models: Default::default(), panel: None, offer: None, update_view: Default::default() }
    }

    fn list_of(&self, role: Role) -> ListOf {
        (self.cfg.endpoint_of(role), self.cfg.key_of(role).0)
    }

    /// The models at `role`'s endpoint, fetching them if they aren't in hand.
    fn models(&self, role: Role) -> Models {
        let from = self.list_of(role);
        let mut list = self.models.lock().unwrap();
        if list.from == from {
            return list.state.clone();
        }
        *list = ModelList { from: from.clone(), state: Models::Loading };
        let (models, shared) = (self.models.clone(), self.shared.clone());
        std::thread::spawn(move || {
            let (endpoint, key) = &from;
            let state = match Client::new(endpoint, key, "").list_models() {
                Ok(ids) if ids.is_empty() => Models::Failed("the endpoint listed no models".into()),
                Ok(ids) => Models::Ready(ids),
                Err(e) => Models::Failed(e),
            };
            let mut list = models.lock().unwrap();
            if list.from == from {
                list.state = state;
            }
            shared.touch();
        });
        Models::Loading
    }

    /// Why the endpoint refused to list its models with the key saved for it:
    /// a key that may be wrong, found without sending a screenshot.
    fn key_trouble(&self, role: Role) -> Option<String> {
        let list = self.models.lock().unwrap();
        match &list.state {
            Models::Failed(e) if list.from == self.list_of(role) && self.cfg.key_of(role).1 == KeySource::Settings => Some(e.clone()),
            _ => None,
        }
    }

    /// Choose the model of `role`.
    fn open_picker(&mut self, role: Role) {
        // A failed list is fetched again each time the picker opens.
        {
            let mut list = self.models.lock().unwrap();
            if matches!(list.state, Models::Failed(_)) {
                list.from = Default::default();
            }
        }
        self.models(role);
        self.picker = Some(Picker { filter: Editor::default(), sel: None, role });
    }

    fn close_picker(&mut self) {
        self.picker = None;
        if std::mem::take(&mut self.picker_only) {
            self.screen = Screen::Home;
        }
    }

    fn picker_key(&mut self, k: KeyEvent) {
        let Some(p) = &mut self.picker else { return };
        let models = match self.models.lock().unwrap().state.clone() {
            Models::Ready(m) => m,
            _ => vec![],
        };
        let role = p.role;
        let current = self.cfg.model_of(role);
        let matches = p.matches(&models);
        let at = p.selected(&matches, &current);
        match k.code {
            KeyCode::Esc => self.close_picker(),
            KeyCode::Enter => {
                // Nothing listed or nothing matches: what you typed is the model.
                let typed = p.filter.value().trim().to_string();
                let chosen = matches.get(at).map(|m| m.to_string()).or(Some(typed).filter(|t| !t.is_empty()));
                self.close_picker();
                if let Some(model) = chosen {
                    let mut cfg = self.cfg.clone();
                    cfg.set_model(role, &model);
                    self.commit(cfg);
                }
            }
            _ => p.sel = Some(list_key(k, at, matches.len(), Some(&mut p.filter))),
        }
    }

    fn panel_key(&mut self, k: KeyEvent) {
        let Some(p) = &mut self.panel else { return };
        if let Some(ed) = &mut p.edit {
            return match k.code {
                KeyCode::Esc => p.edit = None,
                KeyCode::Enter => self.typed(),
                _ => ed.key(k),
            };
        }
        let (sel, rows) = (p.sel, p.rows(&self.cfg));
        match settings_move(k.code, &mut p.sel, rows) {
            KeyCode::Esc => self.panel = None,
            KeyCode::Left => self.change(sel, -1, false),
            KeyCode::Right => self.change(sel, 1, false),
            KeyCode::Enter => self.change(sel, 1, true),
            KeyCode::Delete => self.change(sel, 0, false),
            _ => {}
        }
    }

    /// Step row `sel` of the panel `way`, reset it (0), or with `enter`, do
    /// what Enter does there.
    fn change(&mut self, sel: usize, way: i32, enter: bool) {
        let Some(p) = &mut self.panel else { return };
        let mut cfg = self.cfg.clone();
        match p.of {
            PanelOf::Model(role) => {
                let (mut o, protocol) = (cfg.options_of(role), protocol_of(&cfg, role));
                match Part::all()[sel] {
                    Part::Endpoint if enter => return p.edit = Some(Editor::new(&cfg.endpoint_of(role))),
                    Part::Endpoint if way == 0 => return self.delete_endpoint(role),
                    Part::Endpoint => {
                        cfg.step_endpoint(role, way);
                        return self.browse(cfg);
                    }
                    // A key is typed afresh.
                    Part::ApiKey if enter => return p.edit = Some(Editor::default()),
                    Part::Model if enter => return self.open_picker(role),
                    Part::Model if way == 0 => cfg.set_model(role, ""),
                    Part::Opt(opt) if way == 0 => _ = opt.set_text(&mut o, protocol, ""),
                    Part::Opt(opt) if enter && !matches!(opt, Opt::ToolChoice | Opt::KeepReasoning) => return p.edit = Some(Editor::new(&opt.set(&o).unwrap_or_default())),
                    Part::ApiKey | Part::Model | Part::Opt(Opt::Extra) => return,
                    Part::Opt(opt) => opt.adjust(&mut o, protocol, way),
                }
                if matches!(Part::all()[sel], Part::Opt(_)) {
                    cfg.set_options(role, o);
                }
            }
            PanelOf::Tools if way == 0 => return,
            PanelOf::Tools => {
                cfg.set_tool(TOOLS[sel].0, !cfg.tool_on(TOOLS[sel].0));
                if cfg.tools_on().is_empty() {
                    return self.flash = yellow("Keep at least one tool on. With none, Cube can’t answer a look.");
                }
            }
            PanelOf::Access => match access_rows()[sel] {
                AccessRow::Each => cfg.ask_commands = way == 0 || !cfg.ask_commands,
                AccessRow::Level(p) if access::limited(p).is_err() => return,
                AccessRow::Level(p) => {
                    let level = if way == 0 { Level::default() } else { step(&Level::ALL, &cfg.shell_access.get(p), way) };
                    cfg.shell_access.set(p, level);
                    cfg.shell_access.notes.clear();
                }
                AccessRow::List(i) if way == 0 => ALSO[i].3(&mut cfg.shell_also).clear(),
                AccessRow::List(i) => return p.edit = Some(Editor::new(&ALSO[i].3(&mut cfg.shell_also).join(", "))),
            },
            PanelOf::Security => match (BUILTIN.get(sel), cfg.security_rules.get_mut(sel.saturating_sub(BUILTIN.len()))) {
                (Some(b), _) => {
                    let action = if way == 0 { Action::Redact } else { step(&Action::ALL, &cfg.rules()[sel].action, way) };
                    cfg.set_builtin_action(b.id, action);
                }
                (None, rule) if enter => {
                    (p.rule, p.field) = (rule.cloned().unwrap_or_default(), RuleField::Name);
                    return p.edit = Some(Editor::new(&p.rule.name));
                }
                (None, None) => return,
                (None, Some(_)) if way == 0 => return self.ask(Doubt::DeleteRule(sel - BUILTIN.len())),
                (None, Some(rule)) => rule.action = step(&Action::ALL, &rule.action, way),
            },
        }
        self.commit(cfg);
    }

    /// Take what was typed in the panel. If it is refused, it stays.
    fn typed(&mut self) {
        let Some(p @ Panel { edit: Some(_), .. }) = &mut self.panel else { return };
        let text = p.edit.as_ref().map(Editor::value).unwrap_or_default();
        let mut cfg = self.cfg.clone();
        match p.of {
            PanelOf::Model(role) => match Part::all()[p.sel] {
                // Left as it was, they still follow Cube's.
                Part::Endpoint if role == Role::Agents && text.trim() == cfg.endpoint_of(role) => {}
                Part::Endpoint => cfg.set_endpoint(role, &text),
                Part::ApiKey => cfg.set_key(role, &text),
                Part::Opt(opt) => {
                    let mut o = cfg.options_of(role);
                    if let Err(e) = opt.set_text(&mut o, protocol_of(&cfg, role), &text) {
                        return self.flash = red(e);
                    }
                    cfg.set_options(role, o);
                }
                Part::Model => {}
            },
            PanelOf::Access => {
                if let AccessRow::List(i) = access_rows()[p.sel] {
                    *ALSO[i].3(&mut cfg.shell_also) = text.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
                    cfg.shell_also.notes.clear();
                }
            }
            PanelOf::Security => {
                let checked = p.field == RuleField::Pattern || p.field == RuleField::Until && !text.is_empty();
                if let Some(e) = pattern_error(&text).filter(|_| checked) {
                    return self.flash = red(capitalized(&e));
                }
                match p.field {
                    RuleField::Name => {
                        p.rule.name = text.trim().into();
                        p.field = RuleField::Pattern;
                        return p.edit = Some(Editor::new(&p.rule.pattern));
                    }
                    RuleField::Pattern => {
                        p.rule.pattern = text;
                        p.field = RuleField::Until;
                        return p.edit = Some(Editor::new(&p.rule.until));
                    }
                    RuleField::Until => p.rule.until = text,
                }
                let mut rule = std::mem::take(&mut p.rule);
                if rule.name.is_empty() {
                    rule.name.clone_from(&rule.pattern);
                }
                match cfg.security_rules.get_mut(p.sel - BUILTIN.len()) {
                    Some(old) => *old = rule,
                    None => cfg.security_rules.push(rule),
                }
            }
            PanelOf::Tools => {}
        }
        p.edit = None;
        self.commit(cfg);
    }

    /// Whether what Cube shows changed since the last draw: a countdown does
    /// by itself.
    fn needs_draw(&self) -> bool {
        let left = match self.shared.lock().state {
            State::Spacing(at) | State::Yielding(IfBusy::ChecksAt(at)) => Some(secs_to(at)),
            _ => None,
        };
        let now = (self.shared.version(), left);
        self.drawn.replace(now) != now
    }

    /// An endpoint stepped to: shown and saved, sent to the engine by `settle`.
    fn browse(&mut self, cfg: Config) {
        if cfg != self.cfg {
            self.save(cfg);
            self.unsent = true;
        }
    }

    /// Send a stepped-to endpoint once its row is left (or settings closed).
    fn settle(&mut self) {
        let browsing = matches!(&self.panel, Some(Panel { of: PanelOf::Model(_), sel, edit: None, .. }) if Part::all()[*sel] == Part::Endpoint);
        if self.unsent && !browsing {
            self.unsent = false;
            let _ = self.cube.configure(self.cfg.clone());
        }
    }

    fn commit(&mut self, cfg: Config) {
        if cfg == self.cfg {
            return;
        }
        self.save(cfg.clone());
        self.unsent = false;
        let _ = self.cube.configure(cfg);
    }

    /// Save settings and show them here; the engine hears of them separately.
    fn save(&mut self, cfg: Config) {
        // Tests change settings here: never over yours.
        let saved = if cfg!(test) { Ok(()) } else { cfg.save(&self.saved) };
        if saved.is_ok() {
            self.saved = cfg.clone();
        }
        // Whose settings these are: a key can be shared.
        let role = if let Some(Panel { of: PanelOf::Model(role), .. }) = self.panel { role } else { Role::Cube };
        let (moved, new_key) = (cfg.endpoint_of(role) != self.cfg.endpoint_of(role), cfg.key_of(role).0 != self.cfg.key_of(role).0);
        self.flash = match saved {
            Err(e) => red(format!("Couldn’t save settings: {e}")),
            Ok(()) if moved && cfg.model_of(role).is_empty() => yellow("Endpoint saved. Choose a model for it under Model."),
            Ok(()) if moved => green(format!("Endpoint saved. The model is {}.", cfg.model_of(role))),
            Ok(()) if new_key => green("API key saved"),
            Ok(()) => green("Settings saved"),
        };
        self.perms.key = cfg.api_key().1;
        if new_key && !moved && cfg.key_of(role).1 == KeySource::Settings {
            // A new key: try it on the model list, which sends nothing of yours.
            self.cfg = cfg.clone();
            self.models(role);
        }
        self.voice.set(&cfg);
        self.cfg = cfg;
    }

    /// A draft answer belongs to the question it was typed for: once that
    /// question is answered elsewhere (an app, the voice) or replaced, it goes.
    fn forget_stale_reply(&mut self) {
        let (_, asked) = asks(&self.shared.lock());
        if asked != self.reply_for {
            self.question_from = self.confirm.as_ref().and(asked.as_ref()).map(|_| Instant::now() + CLICK_GUARD);
            self.reply = Editor::default();
            self.reply_for = asked;
        }
    }

    /// Keep what is in the message box for the next time (`Handle::keep_draft`).
    fn keep_draft(&self, new: bool) {
        self.cube.keep_draft(&self.input.value(), &self.pasted, new);
    }

    /// Put the draft of a session just opened in the message box, once that is
    /// empty. True if there was one.
    fn restore_draft(&mut self) -> bool {
        let id = self.cube.session().0;
        if self.draft_of == id || !self.input.value().is_empty() {
            return false;
        }
        self.draft_of = id;
        let draft = self.cube.take_draft();
        draft.iter().for_each(|d| self.input.paste(d));
        draft.is_some()
    }

    /// Stop the engine: Cube ends, or restarts into the updated cube this hands back.
    fn quit(&mut self) -> Option<PathBuf> {
        self.keep_draft(GONE.load(Ordering::SeqCst) || self.restart.is_some());
        *LAST.lock().unwrap() = self.cube.session().0;
        self.cube.quit();
        let updated = self.restart.take();
        // The engine stops within a moment once its waits end. A wait nothing
        // interrupts mustn't keep the terminal from you: a last resort, and
        // the log says when it was needed.
        let (exe, voice) = (updated.clone(), self.voice.clone());
        std::thread::spawn(move || {
            std::thread::sleep(QUIT_GRACE);
            voice.end();
            match exe {
                // On Windows this waits for good if Cube has restarted.
                Some(exe) => restart(&exe),
                None => eprintln!("The engine didn't stop within {} s of quitting; exiting anyway.", QUIT_GRACE.as_secs_f64()),
            }
            crate::exit(0);
        });
        updated
    }

    /// Whether to quit now, as you asked. What commands left running is asked
    /// about first. Asked again, it quits: they stop, as when Cube ends any other way.
    fn may_quit(&mut self) -> bool {
        self.restart = None;
        let asked = matches!(&self.confirm, Some(Confirm { what: Doubt::Quit(_), .. }));
        let left = if asked { vec![] } else { platform::session::left_running() };
        if left.is_empty() {
            self.confirm = None;
            return true;
        }
        self.ask(Doubt::Quit(left));
        false
    }

    /// False means quit.
    fn key(&mut self, k: KeyEvent) -> bool {
        self.forget_stale_reply();
        self.flash = None;
        self.select = None;
        if k.code == KeyCode::Char('c') && k.modifiers.contains(KeyModifiers::CONTROL) {
            return !self.may_quit();
        }
        if self.confirming() {
            return self.confirm_key(k);
        }
        // Talk instead of typing: a message, or the answer to a question.
        // An approval takes only its keys.
        if k.code == KeyCode::Char('t') && k.modifiers.contains(KeyModifiers::CONTROL) && self.shared.lock().pending.is_none() {
            // Your own key: it may download Whisper the first time (the log says so).
            self.voice.listen(true);
            return true;
        }
        // The question `forget_stale_reply` just saw: one opening since waits for the next key.
        if self.reply_for.is_some() {
            if self.question_from.is_some_and(|from| Instant::now() < from) {
                return true;
            }
            match k.code {
                KeyCode::Enter | KeyCode::Esc => {
                    let reply = std::mem::take(&mut self.reply);
                    let text = if k.code == KeyCode::Esc { String::new() } else { reply.value() };
                    // It closed just now: what you wrote isn't lost.
                    if self.cube.reply_with(&text, &self.pasted).is_err() && !text.trim().is_empty() {
                        let had = self.input.value();
                        self.input.set(&if had.is_empty() { text } else { format!("{had} {text}") });
                        self.flash = yellow("The question closed before your answer was sent. It’s in the message box: press Enter to send it as a message.");
                    }
                    self.forget_images();
                }
                code => match scroll_step(code, self.asked.get_mut().rows) {
                    Some(by) => _ = self.asked.get_mut().scroll(by),
                    None => {
                        self.reply.key(k);
                        if Editor::undoes(&k) {
                            secrets::take_back(&self.reply.value(), &self.hidden);
                        }
                    }
                },
            }
            return true;
        }
        // An approval answers before anything else, on any screen.
        let pending = self.shared.lock().pending.clone();
        if let Some(q) = pending {
            let settled = self.settled(&q);
            match k.code {
                // Typed before you could read it.
                KeyCode::Char(_) | KeyCode::Esc if !settled => {}
                KeyCode::Char(c) if alone(&k) && q.scope.key(c).is_some() => _ = self.cube.answer(q.id, c),
                KeyCode::Esc => _ = self.cube.answer(q.id, 'n'),
                // Only what has been drawn scrolls.
                code => {
                    if let Some(v) = self.approval.get_mut().as_mut().filter(|v| v.q == q) {
                        v.pane.key(code);
                    }
                }
            }
            return true;
        }
        match self.screen {
            Screen::Home => {
                self.home_key(k);
                return !self.exits;
            }
            Screen::Sessions(_) => self.sessions_key(k),
            Screen::Rewind(_) => self.rewind_key(k),
            Screen::Agents(_) => self.agents_key(k),
            Screen::Diff(_, ref mut pane) => match k.code {
                KeyCode::Esc => self.screen = Screen::Home,
                KeyCode::Home => pane.get_mut().top = 0,
                KeyCode::End => pane.get_mut().top = usize::MAX,
                code => _ = pane.get_mut().key(code),
            },
            Screen::Settings { .. } if self.picker.is_some() => self.picker_key(k),
            Screen::Settings { .. } if matches!(k.code, KeyCode::PageUp | KeyCode::PageDown) => self.page_texts(k.code),
            Screen::Settings { .. } if self.panel.is_some() => self.panel_key(k),
            Screen::Settings { .. } => self.settings_key(k),
            Screen::Help => {
                let help = self.help.get_mut();
                match scroll_step(k.code, help.rows).filter(|_| help.max() > 0) {
                    Some(by) => _ = help.scroll(by),
                    // Back to the setting you were on, if it opened from there.
                    None => self.screen = self.help_back.map_or(Screen::Home, |sel| Screen::Settings { sel }),
                }
            }
            // Its question takes the keys; while it installs, none does anything.
            Screen::Update => {
                if !self.page_notes(k.code) && self.offer.is_none() {
                    self.screen = Screen::Home;
                }
            }
        }
        true
    }

    /// PgUp and PgDn on the update screen.
    fn page_notes(&mut self, code: KeyCode) -> bool {
        let pages = matches!(code, KeyCode::PageUp | KeyCode::PageDown);
        let pane = self.update_view.get_mut();
        _ = pages && pane.key(code);
        pages
    }

    /// Ask before doing `what`.
    fn ask(&mut self, what: Doubt) {
        let over = asks(&self.shared.lock());
        self.confirm = Some(Confirm { what, over, waits: Cell::new(false), since: Cell::new(None), pane: Default::default() });
    }

    /// The same, where no key of yours asked for it just now.
    fn ask_unasked(&mut self, what: Doubt) {
        self.ask(what);
        if let Some(c) = &self.confirm {
            c.waits.set(true);
        }
    }

    /// Whether a confirmation takes the keys: one is open, and nothing came
    /// up since that waits for your answer.
    fn confirming(&self) -> bool {
        self.on_top(&self.shared.lock()).is_some()
    }

    /// That confirmation. `s` is `shared`, which the caller may have locked.
    fn on_top(&self, s: &Shared) -> Option<&Confirm> {
        let (approval, question) = asks(s);
        let older = |c: &&Confirm| (approval.is_none() || approval == c.over.0) && (question.is_none() || question == c.over.1);
        self.confirm.as_ref().filter(older)
    }

    /// Whether the conversation open now is lost once another takes its place.
    fn loses_session(&self) -> bool {
        !self.cfg.save_sessions && !self.shared.lock().is_new()
    }

    /// What the confirmation says, and its buttons.
    fn asking(&self, what: &Doubt) -> Asking {
        const UNSAVED: &str = "Save sessions is off, so this conversation will be lost.";
        let mut title = "Confirm";
        let mut no = "Cancel";
        let (lines, mut buttons) = match what {
            Doubt::DeleteRule(_) => {
                (vec!["Delete this security rule?".into(), "Cube no longer looks for the text it covers.".into()], vec![('y', "Delete")])
            }
            Doubt::DeleteEndpoint(_) => {
                (vec!["Delete this endpoint?".into(), "The API key, model and request options saved for it are deleted too.".into()], vec![('y', "Delete")])
            }
            Doubt::DeleteSession(s) => {
                let mut lines = vec!["Delete the session?".into(), "Its conversation can’t be brought back.".into()];
                let mut buttons = vec![('y', "Delete")];
                if s.files > 0 {
                    lines.push("Its scratch files are deleted too, unless you keep them.".into());
                    buttons.push(('k', "Delete, keep scratch files"));
                }
                (lines, buttons)
            }
            Doubt::OpenSession { runs, loses, .. } => {
                let mut lines = vec!["Open this session here?".into()];
                lines.extend(runs.as_ref().map(|c| format!("The command another Cube runs in it stops: {}", ellipsize(&one_line(c), 80))));
                lines.extend(loses.then(|| UNSAVED.to_string()));
                (lines, vec![('y', if runs.is_some() { "Stop it and open" } else { "Open" })])
            }
            Doubt::Rewind(_) => {
                (vec!["Go back?".into(), "Save sessions is off, so what came after it will be lost.".into()], vec![('y', "Go back")])
            }
            Doubt::NewSession { .. } => (vec!["Start a new session?".into(), UNSAVED.into()], vec![('y', "Start a new session")]),
            Doubt::Quit(left) => {
                let (ask, buttons) = if self.restart.is_some() {
                    no = "Not now";
                    ("Restart Cube to finish updating?", vec![('y', "Stop them and restart"), ('l', "Leave them running and restart")])
                } else {
                    ("Quit Cube?", vec![('y', "Stop them and quit"), ('l', "Leave them running and quit")])
                };
                let lines = [ask.to_string(), "Commands Cube ran left these running:".into()];
                (lines.into_iter().chain(left.iter().map(|l| format!("  {}", one_line(l)))).collect(), buttons)
            }
            Doubt::Update => {
                no = "Not now";
                let tag = self.offer.as_ref().map_or("", |o| o.release.tag.as_str());
                let (ask, yes) = if matches!(&self.offer, Some(Offer { state: Install::Failed(_), .. })) {
                    title = "Update failed";
                    (format!("Try again to update Cube to {tag}?"), "Try again")
                } else {
                    title = "Update available";
                    (format!("Update Cube from {} to {tag}?", update::version()), "Update and restart")
                };
                (vec![ask, "Cube will restart.".into()], vec![('y', yes)])
            }
        };
        buttons.push(('n', no));
        Asking { title, lines, buttons }
    }

    /// A key while a confirmation is open. False means quit.
    fn confirm_key(&mut self, k: KeyEvent) -> bool {
        let Some(c) = &self.confirm else { return true };
        match k.code {
            KeyCode::Esc if alone(&k) => return self.decide('n'),
            KeyCode::Char(key) if alone(&k) && (!c.waits.get() || c.settled()) => return self.decide(key.to_ascii_lowercase()),
            // The update screen has the release notes to scroll.
            code if matches!(c.what, Doubt::Update) => _ = self.page_notes(code),
            code => _ = c.pane.borrow_mut().key(code),
        }
        true
    }

    /// Answer the confirmation with one of its keys; any other does nothing.
    /// False means quit.
    fn decide(&mut self, key: char) -> bool {
        let Some(c) = &self.confirm else { return true };
        if !self.asking(&c.what).buttons.iter().any(|b| b.0 == key) {
            return true;
        }
        let what = c.what.clone();
        self.confirm = None;
        // What it was over shows again: this key wasn't meant for that.
        if let Some(v) = self.approval.get_mut() {
            v.at = Instant::now();
        }
        self.question_from = self.reply_for.as_ref().map(|_| Instant::now() + CLICK_GUARD);
        match (what, key) {
            (Doubt::Quit(_), 'n') if self.restart.take().is_some() => {
                self.screen = Screen::Home;
                self.offer = None;
                self.flash = yellow("Updated. Restart Cube to finish.");
            }
            // It took the place of the question on that screen.
            (Doubt::Quit(_), 'n') if matches!(self.screen, Screen::Update) && self.offer.as_ref().is_some_and(|o| !matches!(o.state, Install::Running(_))) => self.ask_unasked(Doubt::Update),
            // The main screen still says how to update.
            (Doubt::Update, 'n') => self.screen = Screen::Home,
            (_, 'n') => {}
            (Doubt::Quit(_), key) => {
                if key == 'l' {
                    platform::session::leave_running();
                }
                return false;
            }
            (Doubt::DeleteRule(i), _) => {
                let mut cfg = self.cfg.clone();
                if i < cfg.security_rules.len() {
                    let name = cfg.security_rules.remove(i).name;
                    self.commit(cfg);
                    self.saved_as(format!("Deleted “{name}”"));
                }
            }
            (Doubt::DeleteEndpoint(role), _) => {
                let mut cfg = self.cfg.clone();
                match cfg.delete_endpoint(role) {
                    Ok(()) => {
                        self.commit(cfg);
                        self.saved_as(format!("Endpoint deleted, now using {}", endpoint_name(&self.cfg.endpoint_of(role))));
                    }
                    Err(why) => self.flash = yellow(why),
                }
            }
            (Doubt::DeleteSession(s), key) => self.delete_session(&s, key == 'k'),
            (Doubt::OpenSession { session, .. }, _) => self.open_session(&session),
            (Doubt::Rewind(point), _) => self.go_back(&point),
            (Doubt::NewSession { typed }, _) => {
                self.new_session();
                if typed {
                    self.written();
                }
            }
            (Doubt::Update, _) => {
                if let Some(o) = &mut self.offer {
                    let (tx, rx) = mpsc::channel();
                    let r = o.release.clone();
                    std::thread::spawn(move || tx.send(r.install()));
                    o.state = Install::Running(rx);
                }
            }
        }
        true
    }

    /// Say what a saved change was, unless there is something else to know of it.
    fn saved_as(&mut self, done: String) {
        if matches!(self.flash, Some((_, Color::Green))) {
            self.flash = green(done);
        }
    }

    /// `/update`: open the screen of the release found at start. False if there is none.
    fn open_update(&mut self) -> bool {
        if self.offer.is_none() {
            self.flash = yellow("No update to install. To check again, run: cube update --check");
            return false;
        }
        self.screen = Screen::Update;
        self.ask(Doubt::Update);
        true
    }

    /// Once the update you asked for is installed, and nothing waits for your
    /// answer, restart (`restart`), asking first about what commands left
    /// running, as quitting does; if it failed, say why.
    /// True when there is something new to draw.
    fn tend_offer(&mut self) -> bool {
        let Some(o) = &mut self.offer else { return false };
        if let Install::Running(rx) = &o.state
            && self.confirm.is_none()
            && !asking(&self.shared.lock())
            && let Ok(done) = rx.try_recv()
        {
            match done {
                Ok(exe) => {
                    self.restart = Some(exe);
                    let left = platform::session::left_running();
                    if !left.is_empty() {
                        self.ask_unasked(Doubt::Quit(left));
                    }
                }
                Err(e) => {
                    o.state = Install::Failed(e);
                    self.ask_unasked(Doubt::Update);
                }
            }
            return true;
        }
        false
    }

    /// PgDn goes through the text about the selected setting, then through
    /// the setup under it; PgUp goes back the same way.
    fn page_texts(&mut self, code: KeyCode) {
        let (about, setup) = (self.about.get_mut(), self.setup.get_mut());
        let order = if code == KeyCode::PageDown { [about, setup] } else { [setup, about] };
        for pane in order {
            if pane.key(code) {
                break;
            }
        }
    }

    fn scroll_log(&mut self, by: isize) {
        let v = self.log_view.get_mut();
        v.first.1 -= by;
        v.hold = Some(v.first);
    }

    /// A paste goes to the text field taking keys, if any.
    fn paste(&mut self, text: &str) {
        self.forget_stale_reply();
        self.flash = None;
        self.select = None;
        if self.confirming() {
            return;
        }
        let s = self.shared.lock();
        let (question, pending) = (self.reply_for.is_some(), s.pending.is_some());
        drop(s);
        if question {
            return self.paste_message(text, true);
        }
        if pending {
            return;
        }
        match &mut self.screen {
            Screen::Settings { .. } if let Some(p) = &mut self.picker => {
                p.filter.paste(text);
                p.sel = Some(0);
            }
            Screen::Settings { .. } if let Some(Panel { edit: Some(ed), .. }) = &mut self.panel => ed.paste(text),
            Screen::Home => self.paste_message(text, false),
            Screen::Sessions(SessionPicker { rename: Some(ed), .. }) => ed.paste(text),
            Screen::Sessions(p) => {
                p.filter.paste(text);
                p.sel = 0;
            }
            _ => {}
        }
    }

    /// Paste into the message, or the answer to a question, with the secrets in
    /// it hidden. That happens again as it is sent (`Handle::keep`): here you
    /// see it, and can undo it. Before the text is put on one line, as a
    /// private key is none without its lines.
    fn paste_message(&mut self, text: &str, reply: bool) {
        let ed = if reply { &mut self.reply } else { &mut self.input };
        let (pasted, mut hidden) = secrets::hide(text);
        ed.paste_hiding(text, &pasted);
        // `password=` was there already.
        let (whole, more) = secrets::hide(&ed.value());
        if !more.is_empty() {
            ed.set(&whole);
            hidden.extend(more);
        }
        self.say_hidden(&hidden, "Press Ctrl+Z to show it again and send it as it is.");
        self.hidden.extend(hidden);
    }

    fn say_hidden(&mut self, hidden: &[Hidden], then: &str) {
        if !hidden.is_empty() {
            let mut what: Vec<&str> = hidden.iter().map(|h| h.what.as_str()).collect();
            what.dedup();
            self.flash = green(format!("Hidden from the model and the saved session: {}. {then}", what.join(", ")));
        }
    }

    /// Whether an image can be pasted now: into a message, or the answer to a question.
    fn takes_images(&mut self) -> bool {
        self.forget_stale_reply();
        let free = matches!(self.screen, Screen::Home) && self.shared.lock().pending.is_none();
        !self.confirming() && (self.reply_for.is_some() || free)
    }

    /// Put the image from the clipboard where you are writing. `asked`: with
    /// the key for it, so it is said when there is none.
    fn paste_image(&mut self, image: Result<Option<platform::screen::Frame>, String>, asked: bool) {
        self.flash = None;
        self.select = None;
        match image.and_then(|i| i.map(|f| images::encode(&f)).transpose()) {
            Ok(Some(jpeg)) => self.attach(jpeg),
            Ok(None) if asked => self.flash = yellow("No image on the clipboard"),
            Ok(None) => {}
            Err(e) => self.flash = red(format!("Couldn’t paste the image: {e}")),
        }
    }

    /// Take a paste that is only the paths of image files, as dropping files
    /// on a terminal gives: the images, and the paths, which Cube may need to
    /// use the files. False if it is something else, for `paste`.
    fn paste_files(&mut self, text: &str) -> bool {
        let files = images::files(text);
        if files.is_empty() {
            return false;
        }
        let read: Result<Vec<_>, String> = files.iter().map(|f| images::read(f).map_err(|e| format!("Couldn’t attach {}: {e}", f.display()))).collect();
        match read {
            Ok(read) => {
                self.flash = None;
                self.select = None;
                for (file, jpeg) in files.iter().zip(read) {
                    self.attach(jpeg);
                    self.writing().paste(&format!("{} ", file.display()));
                }
            }
            // The path is still worth something.
            Err(e) => {
                self.paste(text);
                self.flash = red(e);
            }
        }
        true
    }

    /// The message suggested to you, while the message box is empty.
    fn suggested<'a>(&self, s: &'a Shared) -> Option<&'a str> {
        s.suggestion.as_deref().filter(|_| self.input.text.is_empty())
    }

    /// The answer you are writing, else the message.
    fn writing(&mut self) -> &mut Editor {
        if self.reply_for.is_some() { &mut self.reply } else { &mut self.input }
    }

    fn attach(&mut self, jpeg: Arc<[u8]>) {
        let n = self.pasted.iter().map(|(n, _)| n + 1).max().unwrap_or(0).max(self.cube.next_image());
        self.pasted.push((n, jpeg));
        self.writing().paste_image(n);
    }

    /// After sending: only images in what you are still writing are needed.
    fn forget_images(&mut self) {
        let (input, reply) = (images::mentioned(&self.input.value()), images::mentioned(&self.reply.value()));
        self.pasted.retain(|(n, _)| input.contains(n) || reply.contains(n));
    }

    /// The folders `typed` may mean.
    fn folders_for(&self, typed: &str) -> Vec<Folder> {
        let base = cube_core::tools::launched();
        let shared = self.shared.clone();
        self.finder.look(base.as_deref().unwrap_or(std::path::Path::new("")), move || shared.touch());
        let of = Some((typed.to_string(), self.finder.version(), base.clone()));
        let mut f = self.folders.borrow_mut();
        if f.of != of {
            // With the folder gone, only whole paths mean anything.
            f.folders = self.finder.find(typed, &base.unwrap_or_default());
            f.of = of;
        }
        f.folders.clone()
    }

    /// The files `typed` may mean.
    fn files_for(&self, typed: &str) -> Vec<String> {
        let base = cube_core::tools::launched();
        let shared = self.shared.clone();
        if let Some(base) = &base {
            self.file_finder.look(base, move || shared.touch());
        }
        let of = Some((typed.to_string(), self.file_finder.version(), base.clone()));
        let mut f = self.files.borrow_mut();
        if f.of != of {
            f.files = self.file_finder.find(typed, &base.unwrap_or_default());
            f.of = of;
        }
        f.files.clone()
    }

    /// The commands, folders or files listed over the activity log, and the one
    /// selected; none while the list is closed. `s` is `shared`, which the
    /// caller may have locked.
    fn slash_list(&self, s: &Shared) -> (Vec<Choice>, usize) {
        let input = self.input.value();
        let same = self.slash.of == input;
        if !matches!(self.screen, Screen::Home) || same && self.slash.shut {
            return (vec![], 0);
        }
        // The folder is chosen before you write.
        let new = s.is_new();
        let found: Vec<Choice> = match commands::folder(&input) {
            Some(typed) if new => self.folders_for(typed).into_iter().map(Choice::Folder).collect(),
            Some(_) => vec![],
            // Commands take no files.
            None if matches!(commands::parse(&input), Parsed::Message) => match mentions::typing(&self.input.text, self.input.at) {
                Some((_, typed)) => self.files_for(&typed).into_iter().map(Choice::File).collect(),
                None => vec![],
            },
            None => commands::matching(&input).into_iter().filter(|c| new || c.command != Command::Cd).map(Choice::Command).collect(),
        };
        let sel = if same { self.slash.sel.min(found.len().saturating_sub(1)) } else { 0 };
        (found, sel)
    }

    /// A key while the list of commands is open. False if it does there what
    /// it always does.
    fn slash_key(&mut self, code: KeyCode) -> bool {
        // As it was before this key: a text typed again opens the list again.
        let input = self.input.value();
        if self.slash.of != input {
            self.slash = SlashList { of: input.clone(), ..Default::default() };
        }
        let (found, sel) = self.slash_list(&self.shared.lock());
        if found.is_empty() {
            return false;
        }
        match code {
            KeyCode::Up => self.slash.sel = sel.saturating_sub(1),
            KeyCode::Down => self.slash.sel = (sel + 1).min(found.len() - 1),
            KeyCode::Esc => self.slash.shut = true,
            KeyCode::Enter if let Choice::Folder(f) = &found[sel] => {
                let folder = files::shown(&f.path);
                self.command(Command::Cd, Some(&folder));
            }
            // Typed in full, it is sent with the message.
            KeyCode::Enter if let Choice::File(f) = &found[sel] && self.typed_whole(f) => return false,
            // Typed in full, it runs.
            KeyCode::Enter if matches!(commands::parse(&input), Parsed::Command(..)) => return false,
            KeyCode::Tab | KeyCode::Enter => self.fill_in(sel),
            _ => return false,
        }
        true
    }

    /// Whether `file` is all typed already, and no folder to look into.
    fn typed_whole(&self, file: &str) -> bool {
        !mentions::is_folder(file) && mentions::typing(&self.input.text, self.input.at).is_some_and(|(_, typed)| typed == file)
    }

    /// Put this file in the message. After a folder, the list goes on with what
    /// is in it; choosing that same folder again is done with it.
    fn fill_file(&mut self, file: &str) {
        let Some((range, typed)) = mentions::typing(&self.input.text, self.input.at) else { return };
        let open = mentions::is_folder(file) && typed != file;
        let mut text = mentions::written(file, open);
        let spaced = self.input.text.get(range.end).is_some_and(|c| c.is_whitespace());
        if !open && !spaced {
            text.push(' ');
        }
        self.input.replace(range, &text);
        if !open && spaced {
            self.input.at += 1;
        }
    }

    /// Put this one of those listed in the message box. After a folder, the
    /// list goes on with what is in it.
    fn fill_in(&mut self, i: usize) {
        let (found, _) = self.slash_list(&self.shared.lock());
        let text = match found.get(i) {
            Some(Choice::Command(c)) => c.filled(),
            Some(Choice::Folder(f)) => {
                let folder = files::shown(&f.path);
                let end = if folder.ends_with(std::path::is_separator) { "" } else { std::path::MAIN_SEPARATOR_STR };
                format!("/cd {folder}{end}")
            }
            Some(Choice::File(f)) => return self.fill_file(f),
            None => return,
        };
        self.input.set(&text);
    }

    /// Send what you wrote, or with `now` have it done now (Ctrl+R); if it is
    /// a command, do that. With `computer` off there is no app to do it in:
    /// it is sent.
    fn submit(&mut self, now: bool) {
        let text = self.input.value();
        let acts = self.cfg.tool_on("computer");
        if now && !acts && text.trim().is_empty() {
            return self.flash = yellow("Ctrl+R needs the computer tool. Turn it on in Settings › Tools.");
        }
        let now = now && acts;
        // Sending does it; here to say so.
        let (_, hidden) = secrets::hide(&text);
        let sent = match commands::parse(&text) {
            Parsed::Message if now => self.cube.run_with(&text, &self.pasted),
            Parsed::Message => self.cube.say_with(&text, &self.pasted),
            Parsed::Command(command, text) => return self.command(command, text.as_deref()),
            Parsed::Wrong(why) => return self.flash = yellow(why),
        };
        match sent {
            Ok(true) => {
                self.written();
                self.log_view.get_mut().hold = None;
                self.say_hidden(&hidden, "Cube asks you before a command uses it.");
            }
            Ok(false) if now => self.flash = yellow("Nothing to act on yet. Write what Cube should do."),
            Ok(false) => {}
            Err(e) => self.flash = red(format!("Couldn’t send it: {e}")),
        }
    }

    /// What you wrote is where it belongs: start on the next message.
    fn written(&mut self) {
        self.input = Editor::default();
        self.hidden.clear();
        self.forget_images();
    }

    /// Do a command, given the text after it if there is any. One refused
    /// stays in the message box.
    fn command(&mut self, command: Command, text: Option<&str>) {
        let mut done = true;
        match command {
            Command::Compact if self.shared.lock().pause.is_on() => return self.flash = yellow(ambient::COMPACT_PAUSED),
            Command::Compact => match self.cube.compact(text) {
                Ok(()) => self.flash = green("Compacting the conversation. The activity log says when it is done."),
                Err(e) => return self.flash = red(format!("Couldn’t compact the conversation: {e}")),
            },
            Command::Clear if self.loses_session() => return self.ask(Doubt::NewSession { typed: true }),
            Command::Clear => self.new_session(),
            Command::Cd => done = self.change_folder(text),
            Command::Rewind => done = self.open_rewind(),
            Command::Agents => done = self.open_agents(),
            Command::Diff => done = self.open_diff(),
            Command::Resume => self.open_sessions(),
            Command::Model => {
                let sel = FIELDS.iter().position(|f| f.0 == Field::Model(Role::Cube)).unwrap_or(0);
                self.screen = Screen::Settings { sel };
                self.open_picker(Role::Cube);
                self.picker_only = true;
            }
            Command::Update => done = self.open_update(),
            Command::Help => self.open_help(None),
            Command::Exit => self.exits = self.may_quit(),
        }
        if done {
            self.written();
        }
    }

    /// Work in the folder `typed`; without one, list some to choose from.
    fn change_folder(&mut self, typed: Option<&str>) -> bool {
        if !self.shared.lock().is_new() {
            self.flash = yellow(ambient::NOT_NEW);
            return false;
        }
        let Some(typed) = typed else {
            self.input.set("/cd ");
            return false;
        };
        let base = cube_core::tools::launched().unwrap_or_default();
        let folder = match folders::resolve(typed, &base).and_then(|f| self.cube.work_in(&f).map(|()| f)) {
            Ok(f) => f,
            Err(e) => {
                self.flash = red(e);
                return false;
            }
        };
        if self.cfg.save_sessions {
            self.finder.remember(&folder);
        }
        let shell = if self.cfg.tool_on(cube_core::tools::NAME) { "" } else { ". Turn on the shell in Settings › Tools to use it." };
        self.flash = green(format!("Working in {}{shell}", files::shown(&folder)));
        true
    }

    fn new_session(&mut self) {
        let left = !self.cube.session().1.is_empty();
        self.flash = match self.cube.new_session() {
            Ok(()) if left && self.cfg.save_sessions => green("New session. Press Ctrl+S to open the one before."),
            Ok(()) => green("New session"),
            Err(e) => red(format!("Couldn’t start a new session: {e}")),
        };
    }

    /// Choose a message to go back to. False with none: it says why.
    fn open_rewind(&mut self) -> bool {
        let (points, said) = {
            let s = self.shared.lock();
            (s.rewind_points.iter().rev().cloned().collect::<Vec<_>>(), s.said.len() > s.unread)
        };
        if points.is_empty() {
            let why = if said { "Nothing to go back to. Your messages so far are only in the summary." } else { "Nothing to go back to. Cube hasn’t read a message yet." };
            self.flash = yellow(why);
            return false;
        }
        self.screen = Screen::Rewind(RewindPicker { points, sel: 0 });
        true
    }

    fn rewind_key(&mut self, k: KeyEvent) {
        let Screen::Rewind(p) = &mut self.screen else { return };
        match k.code {
            KeyCode::Esc => self.screen = Screen::Home,
            KeyCode::Enter => {
                let Some(point) = p.selected().cloned() else { return };
                if self.cfg.save_sessions { self.go_back(&point) } else { self.ask(Doubt::Rewind(point)) }
            }
            _ => p.sel = list_key(k, p.sel, p.points.len(), None),
        }
    }

    fn go_back(&mut self, point: &RewindPoint) {
        // The conversation went on while you chose.
        if !self.shared.lock().rewind_points.iter().any(|q| q.look == point.look) {
            self.flash = yellow("That message was summarized just now. Choose a newer one.");
            return self.refresh_rewind();
        }
        if let Err(e) = self.cube.rewind(point.look) {
            return self.flash = red(format!("Couldn’t go back: {e}"));
        }
        // To change and send again. Its images are in the new session too.
        self.input = Editor::default();
        self.input.paste(&commands::literal(&point.texts.join("\n")));
        self.log_view.get_mut().hold = None;
        self.screen = Screen::Home;
        self.flash = green("Going back. Change the message and send it, or write another.");
    }

    /// Show the messages there are now, or go back if there are none.
    fn refresh_rewind(&mut self) {
        let points: Vec<_> = self.shared.lock().rewind_points.iter().rev().cloned().collect();
        self.screen = if points.is_empty() { Screen::Home } else { Screen::Rewind(RewindPicker { sel: points.len() - 1, points }) };
    }

    /// Show the background agents. False with none: it says why.
    fn open_agents(&mut self) -> bool {
        if self.shared.lock().agents.is_empty() {
            let why = if self.cfg.tool_on(cube_core::subagent::TOOL) { "No background agents in this session. Cube starts them when a task calls for it, or when you ask." } else { "No background agents. Turn agents on in Settings › Tools, and Cube can start them." };
            self.flash = yellow(why);
            return false;
        }
        self.screen = Screen::Agents(AgentList::default());
        true
    }

    /// Show what changed in this session. False with nothing: it says why.
    fn open_diff(&mut self) -> bool {
        let changes = Changes::new(self.cube.edits());
        if changes.files.is_empty() {
            self.flash = yellow(diffs::nothing(&changes));
            return false;
        }
        self.screen = Screen::Diff(RefCell::new(changes), RefCell::default());
        true
    }

    fn agents_key(&mut self, k: KeyEvent) {
        let names: Vec<(String, bool)> = self.shared.lock().agents.iter().map(|a| (a.name.clone(), a.doing.ended())).collect();
        let Screen::Agents(p) = &mut self.screen else { return };
        let last = names.len().saturating_sub(1);
        p.sel = p.sel.min(last);
        if k.code == KeyCode::Char('d') && k.modifiers.contains(KeyModifiers::CONTROL) {
            let chosen = match &p.open {
                Some(name) => names.iter().find(|n| n.0 == *name),
                None => names.get(p.sel),
            };
            self.flash = match chosen {
                Some((name, true)) => yellow(format!("{name} isn’t at work")),
                Some((name, false)) => match self.cube.stop_agent(name) {
                    Ok(()) => green(format!("Stopping {name}. Cube can let it go on later.")),
                    Err(e) => red(format!("Couldn’t stop it: {e}")),
                },
                None => None,
            };
            return;
        }
        if p.open.is_some() {
            let log = p.log.get_mut();
            match k.code {
                KeyCode::Esc => (p.open, *log) = (None, Pane::default()),
                code => _ = log.key(code),
            }
            return;
        }
        match k.code {
            KeyCode::Esc => self.screen = Screen::Home,
            KeyCode::Enter => p.open = names.get(p.sel).map(|n| n.0.clone()),
            _ => p.sel = list_key(k, p.sel, names.len(), None),
        }
    }

    fn open_sessions(&mut self) {
        self.screen = Screen::Sessions(SessionPicker::new(&self.cube));
    }

    /// Open the help, from this setting or (None) from the main screen.
    fn open_help(&mut self, from: Option<usize>) {
        self.help.take();
        self.help_back = from;
        self.screen = Screen::Help;
    }

    fn home_key(&mut self, k: KeyEvent) {
        if self.slash_key(k.code) {
            return;
        }
        match k.code {
            // The message suggested there, to change or send.
            KeyCode::Right if self.input.text.is_empty() => {
                let text = self.suggested(&self.shared.lock()).map(str::to_string);
                if let Some(text) = text {
                    self.input.set(&text);
                }
            }
            // The switch itself, not a message: it takes effect while the
            // engine is busy, and the header shows it at once.
            KeyCode::Esc => _ = self.shared.lock().pause.toggle("Esc in Cube"),
            KeyCode::Enter => self.submit(false),
            KeyCode::Up | KeyCode::Down => self.expand_next(k.code == KeyCode::Up),
            KeyCode::PageUp | KeyCode::PageDown => {
                let by = scroll_step(k.code, self.log_view.get().rows).unwrap_or(0);
                self.scroll_log(by);
            }
            KeyCode::Tab => {
                self.perms = Perms::check(&self.cfg);
                self.setup.take();
                self.screen = Screen::Settings { sel: 0 };
            }
            // Do it now: no answer here first; Cube goes back to your app.
            KeyCode::Char('r') if k.modifiers.contains(KeyModifiers::CONTROL) => self.submit(true),
            KeyCode::Char('o') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                let s = self.shared.lock();
                let open = match self.expanded {
                    Some(LIVE) => s.thinking.entry(),
                    id => id.and_then(|id| id.checked_sub(s.log_dropped())).and_then(|i| s.log().get(i as usize)),
                };
                match open {
                    Some(e) => self.copy = Some(e.diff.as_ref().map(|d| diffs::text(d)).or(e.more.clone()).iter().fold(e.text.clone(), |text, more| text + "\n" + more)),
                    None => self.flash = yellow("No activity entry is selected. Press ↑ to select one, then Ctrl+O to copy it."),
                }
            }
            KeyCode::Char('l') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                if self.loses_session() { self.ask(Doubt::NewSession { typed: false }) } else { self.new_session() }
            }
            KeyCode::Char('s') if k.modifiers.contains(KeyModifiers::CONTROL) => self.open_sessions(),
            _ => {
                self.input.key(k);
                if Editor::undoes(&k) {
                    secrets::take_back(&self.input.value(), &self.hidden);
                }
            }
        }
    }

    fn sessions_key(&mut self, k: KeyEvent) {
        let Screen::Sessions(p) = &mut self.screen else { return };
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let chosen = p.selected();
        match (&mut p.rename, k.code) {
            (Some(ed), KeyCode::Enter) => {
                let title = ed.value();
                p.rename = None;
                if let Some(s) = chosen {
                    self.flash = self.cube.rename_session(&s.id, &title).err().map(|e| (format!("Couldn’t rename it: {e}"), Color::LightRed));
                    p.load(&self.cube);
                }
            }
            (Some(_), KeyCode::Esc) => p.rename = None,
            (Some(ed), _) => ed.key(k),
            (None, KeyCode::Esc) => self.screen = Screen::Home,
            (None, KeyCode::Enter) => {
                if let Some(session) = chosen {
                    let other = session.id != self.cube.session().0;
                    let (runs, loses) = (self.cube.runs_elsewhere(&session.id), other && self.loses_session());
                    if runs.is_some() || loses { self.ask(Doubt::OpenSession { session, runs, loses }) } else { self.open_session(&session) }
                }
            }
            (None, KeyCode::Char('r')) if ctrl => p.rename = chosen.map(|s| Editor::new(&s.title)),
            (None, KeyCode::Delete) => {
                if let Some(s) = chosen {
                    self.ask(Doubt::DeleteSession(s));
                }
            }
            (None, _) => {
                let all = p.matches().map_or(0, |m| m.len());
                p.sel = list_key(k, p.sel, all, Some(&mut p.filter));
            }
        }
    }

    fn open_session(&mut self, s: &sessions::Listed) {
        let moves = s.held && s.id != self.cube.session().0;
        self.flash = match self.cube.open_session(&s.id) {
            Err(e) => red(format!("Couldn’t open it: {e}")),
            Ok(()) if moves => green("Moving it here. The other Cube saves it and lets it go."),
            Ok(()) => None,
        };
        self.log_view.get_mut().hold = None;
        self.screen = Screen::Home;
    }

    /// `keep`: its scratch files are moved, not deleted.
    fn delete_session(&mut self, s: &sessions::Listed, keep: bool) {
        let title = title_shown(&s.title);
        let done = self.cube.delete_session(&s.id, keep);
        // The one open goes once the engine is free: it leaves the list now.
        if done.is_ok()
            && let Screen::Sessions(p) = &self.screen
            && let Some(all) = p.list.lock().unwrap().as_mut()
        {
            all.retain(|o| o.id != s.id);
        }
        self.flash = match done {
            Ok(Some(_)) => green(format!("Deleted “{title}” and kept its scratch files")),
            Ok(None) => green(format!("Deleted “{title}”")),
            Err(e) => red(format!("Couldn’t delete it: {e}")),
        };
    }

    fn settings_key(&mut self, k: KeyEvent) {
        let Screen::Settings { sel } = &mut self.screen else { return };
        let (at, field) = (*sel, FIELDS[*sel].0);
        let dir = match (settings_move(k.code, sel, FIELDS.len()), field) {
            (KeyCode::Esc, _) => return self.screen = Screen::Home,
            (KeyCode::Tab, _) => return self.open_help(Some(at)),
            (KeyCode::Char('r'), _) => return self.perms = Perms::check(&self.cfg),
            (KeyCode::Enter, Field::Model(role)) => return self.panel = Some(Panel::new(PanelOf::Model(role))),
            (KeyCode::Enter, Field::Tools) => return self.panel = Some(Panel::new(PanelOf::Tools)),
            (KeyCode::Enter, Field::Security) => return self.panel = Some(Panel::new(PanelOf::Security)),
            (KeyCode::Enter, Field::Access) => return self.panel = Some(Panel::new(PanelOf::Access)),
            (KeyCode::Delete, Field::Model(Role::Agents)) => {
                let mut cfg = self.cfg.clone();
                cfg.follow_cube();
                return self.commit(cfg);
            }
            (KeyCode::Enter, _) => 0,
            (KeyCode::Left, _) => -1,
            (KeyCode::Right, _) => 1,
            _ => return,
        };
        let mut cfg = self.cfg.clone();
        field.adjust(&mut cfg, dir);
        self.commit(cfg);
    }

    /// Delete `role`'s endpoint if it's one you added; providers stay.
    fn delete_endpoint(&mut self, role: Role) {
        match self.cfg.clone().delete_endpoint(role) {
            Err(why) => self.flash = yellow(why),
            Ok(()) => self.ask(Doubt::DeleteEndpoint(role)),
        }
    }

    /// Something to answer came up, or went: stop selecting, and show it.
    /// True when the screen has to be drawn again.
    fn tend_select(&mut self) -> bool {
        self.select.take_if(|sel| sel.at.elapsed() > SELECT_IDLE || sel.asks != asks(&self.shared.lock())).is_some()
    }

    /// The reasoning that was open while it came is in the log now: it stays
    /// open there. True when the screen has to be drawn again.
    fn tend_thought(&mut self) -> bool {
        let v = self.log_view.get_mut();
        let held = v.hold.is_some_and(|h| h.0 == LIVE);
        if self.expanded != Some(LIVE) && !held {
            return false;
        }
        let s = self.shared.lock();
        if s.thinking.entry().is_some() {
            return false;
        }
        let logged = activity_entries(&s).into_iter().rev().find(|(_, e)| e.kind == Kind::Thought).map(|(id, _)| id);
        if self.expanded == Some(LIVE) {
            self.expanded = logged;
        }
        if held {
            v.hold = v.hold.and_then(|(_, row)| Some((logged?, row)));
        }
        true
    }

    /// False means quit.
    fn mouse(&mut self, m: MouseEvent) -> bool {
        self.tend_select();
        let at = Position::new(m.column, m.row);
        let pending = self.shared.lock().pending.clone();
        if let Some(mut sel) = self.select.take() {
            sel.dragged |= at != sel.from;
            (sel.to, sel.at) = (at, Instant::now());
            match m.kind {
                MouseEventKind::Drag(MouseButton::Left) => {
                    self.select = Some(sel);
                    return true;
                }
                MouseEventKind::Up(MouseButton::Left) if sel.dragged => {
                    self.copy = Some(sel.text.text(sel.from, sel.to)).filter(|t| !t.is_empty());
                    return true;
                }
                MouseEventKind::Up(MouseButton::Left) => {
                    return sel.hit.is_none_or(|hit| self.click(hit, pending));
                }
                // Anything else: the button was let go outside the window.
                _ => {}
            }
        }
        match m.kind {
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => self.wheel(at, m.kind == MouseEventKind::ScrollDown),
            MouseEventKind::Down(MouseButton::Left) => {
                let hit = self.hits.borrow().iter().find(|(r, _)| r.contains(at)).map(|&(_, h)| h);
                let text = self.texts.borrow().iter().find(|t| t.area.contains(at)).cloned();
                if let Some(text) = text {
                    self.select = Some(Select { text, from: at, to: at, dragged: false, hit, screen: self.last.borrow().clone(), asks: self.last_asks.borrow().clone(), at: Instant::now() });
                    // Something came up since that was drawn.
                    self.tend_select();
                } else if let Some(hit) = hit {
                    return self.click(hit, pending);
                }
            }
            _ => {}
        }
        true
    }

    /// The wheel scrolls what it is over. In a list that doesn't fit it moves
    /// the selection, so what the keys change is always on screen.
    fn wheel(&mut self, at: Position, down: bool) {
        let (key, by) = if down { (KeyEvent::from(KeyCode::Down), 1) } else { (KeyEvent::from(KeyCode::Up), -1) };
        let modal = asking(&self.shared.lock());
        if self.confirming() {
            if let Some(c) = &self.confirm {
                let mut pane = if matches!(c.what, Doubt::Update) { self.update_view.borrow_mut() } else { c.pane.borrow_mut() };
                pane.scroll(by);
            }
            return;
        }
        let presses = match &self.screen {
            _ if modal => true,
            Screen::Home => {
                let now = self.now_view.get_mut();
                return if now.max() > 0 && now.area.contains(at) { _ = now.scroll(by) } else { self.scroll_log(by) };
            }
            Screen::Help => self.help.get_mut().max() > 0,
            Screen::Sessions(p) => p.rename.is_none(),
            Screen::Rewind(_) | Screen::Agents(_) | Screen::Diff(..) => true,
            Screen::Update => {
                self.update_view.get_mut().scroll(by);
                return;
            }
            Screen::Settings { .. } if self.picker.is_some() => true,
            Screen::Settings { sel, .. } => {
                if let Some(pane) = [self.about.get_mut(), self.setup.get_mut()].into_iter().find(|p| p.area.contains(at)) {
                    pane.scroll(by);
                    return;
                }
                let (sel, all, list) = match &self.panel {
                    Some(p) => (p.sel, p.rows(&self.cfg), self.opt_list.get_mut()),
                    None => (*sel, FIELDS.len(), self.list.get_mut()),
                };
                // It stops at the ends, where the keys go around.
                list.max() > 0 && if down { sel + 1 < all } else { sel > 0 }
            }
        };
        if presses {
            self.key(key);
        }
    }

    /// Whether this approval has been on screen long enough to be answered.
    fn settled(&self, q: &Approval) -> bool {
        self.approval.borrow().as_ref().is_some_and(|v| v.q == *q && v.at.elapsed() >= CLICK_GUARD)
    }

    /// Do what a click there does. False means quit.
    fn click(&mut self, hit: Hit, pending: Option<Approval>) -> bool {
        let confirming = self.confirming();
        match hit {
            Hit::Key(code, mods) => return self.key(KeyEvent::new(code, mods)),
            Hit::Confirm(key) => {
                if confirming && self.confirm.as_ref().is_some_and(Confirm::settled) {
                    return self.key(KeyEvent::from(KeyCode::Char(key)));
                }
            }
            // It covers the rest of the screen, the approval too.
            _ if confirming => {}
            Hit::Answer(c) => {
                if pending.is_some_and(|q| self.settled(&q)) {
                    self.key(KeyEvent::from(KeyCode::Char(c)));
                }
            }
            // An approval that appeared since the last frame takes precedence.
            _ if pending.is_some() => {}
            Hit::Entry(id, row) => {
                self.flash = None;
                self.expanded = if self.expanded == Some(id) { None } else { Some(id) };
                // At the end it stays there, if the opened entry fits.
                let v = self.log_view.get_mut();
                (v.hold, v.reveal) = (v.hold.map(|_| (id, row.max(0))), true);
            }
            Hit::Told => {
                self.flash = None;
                let newest = newest_told(&self.shared.lock()).cloned();
                self.told_open = if self.told_open == newest { None } else { newest };
            }
            Hit::Model(i) => {
                if let Some(p) = &mut self.picker {
                    p.sel = Some(i);
                    self.picker_key(KeyEvent::from(KeyCode::Enter));
                }
            }
            Hit::Slash(i) => {
                self.flash = None;
                self.fill_in(i);
            }
            // What it warned of stays until a key is pressed.
            Hit::Row(i) if let Some(p @ Panel { of: PanelOf::Tools, .. }) = &mut self.panel => {
                if std::mem::replace(&mut p.sel, i) == i {
                    self.panel_key(KeyEvent::from(KeyCode::Enter));
                }
            }
            // A click selects a row. Another on the same row activates it.
            row => {
                let (sel, i, editing) = match (row, &mut self.screen) {
                    (Hit::Session(i), Screen::Sessions(p)) if p.rename.is_none() => (&mut p.sel, i, false),
                    (Hit::Point(i), Screen::Rewind(p)) => (&mut p.sel, i, false),
                    (Hit::Agent(i), Screen::Agents(p)) if p.open.is_none() => (&mut p.sel, i, false),
                    (Hit::Field(i, _), Screen::Settings { sel }) => (sel, i, false),
                    (Hit::Row(_), _) if let Some(Panel { of: PanelOf::Security, edit: Some(_), .. }) = self.panel => return true,
                    (Hit::Row(i), _) if let Some(p) = &mut self.panel => (&mut p.sel, i, p.edit.take().is_some()),
                    _ => return true,
                };
                if !editing && *sel == i {
                    let code = match row {
                        Hit::Field(_, -1) => KeyCode::Left,
                        Hit::Field(_, 1) => KeyCode::Right,
                        _ => KeyCode::Enter,
                    };
                    self.key(KeyEvent::from(code));
                } else {
                    *sel = i;
                    if !matches!(row, Hit::Session(_)) {
                        self.flash = None;
                    }
                }
            }
        }
        true
    }

    fn hit(&self, r: Rect, hit: Hit) {
        if !r.is_empty() {
            self.hits.borrow_mut().push((r, hit));
        }
    }

    /// Draw rows of text that can be selected.
    fn text(&self, f: &mut Frame, area: Rect, rows: Vec<Row>) {
        if !area.is_empty() && !rows.is_empty() {
            self.texts.borrow_mut().push(TextArea::new(area, &rows));
        }
        f.render_widget(Paragraph::new(rows.into_iter().map(|r| r.line).collect::<Vec<_>>()), area);
    }

    /// The same in a box.
    fn boxed(&self, f: &mut Frame, area: Rect, title: &str, rows: Vec<Row>) {
        let block = panel(title);
        let inner = block.inner(area);
        f.render_widget(block, area);
        self.text(f, inner, rows);
    }

    /// Wrapped text in a box, with `facts` after its title. What doesn't fit
    /// scrolls: the title then says which lines show, and `keys`.
    #[allow(clippy::too_many_arguments)]
    fn text_box(&self, f: &mut Frame, area: Rect, title: &str, facts: &[String], keys: &str, rows: Vec<Row>, pane: &mut Pane) {
        self.rows_box(f, area, title, facts, keys, rows.len(), rows.iter(), pane);
    }

    /// The same, for rows that are kept: only those that show are copied.
    #[allow(clippy::too_many_arguments)]
    fn rows_box<'a>(&self, f: &mut Frame, area: Rect, title: &str, facts: &[String], keys: &str, all: usize, rows: impl Iterator<Item = &'a Row>, pane: &mut Pane) {
        pane.fit(area, area.height.saturating_sub(2) as usize, all);
        let scrolls = if pane.max() > 0 { vec![pane.range(), keys.to_string()] } else { vec![] };
        let title = with_facts(title, facts.iter().cloned().chain(scrolls));
        self.boxed(f, area, &title, rows.skip(pane.top).take(pane.rows).cloned().collect());
    }

    /// Move the expanded entry to the next older (or newer) entry that
    /// opens. Past the newest, everything but replies is one line again.
    fn expand_next(&mut self, older: bool) {
        let s = self.shared.lock();
        let log = activity_entries(&s);
        let at = self.expanded.and_then(|id| log.iter().position(|e| e.0 == id));
        let v = self.log_view.get_mut();
        let width = v.width;
        let hit = |&i: &usize| expands(log[i].1, width);
        // Scrolled up, the first to open is the newest on screen.
        let end = if v.hold.is_some() { log.partition_point(|e| e.0 <= v.last) } else { log.len() };
        let next = match (at, older) {
            (None, true) => (0..end).rev().find(hit),
            (None, false) => None,
            (Some(i), true) => (0..i).rev().find(hit).or(Some(i)),
            (Some(i), false) => (i + 1..log.len()).find(hit),
        };
        self.expanded = next.map(|i| log[i].0);
        v.reveal = true;
        if self.expanded.is_none() {
            v.hold = None;
        }
    }

    /// Keys for this screen's footer: what Enter does, ↑↓, the others, Esc,
    /// then Ctrl+C. A click on one presses it, except
    /// where a click has no single meaning (↑↓) or would be costly (quit).
    fn footer_keys(&self, s: &Shared) -> Vec<FootKey> {
        const NONE: KeyModifiers = KeyModifiers::NONE;
        const CHOOSE: FootKey = ("↑↓", "choose", None);
        const SEARCH: FootKey = ("type", "search", None);
        const QUIT: FootKey = ("Ctrl+C", "quit", None);
        const CHANGE: FootKey = ("←→ Enter", "change", None);
        const STEP: FootKey = ("←→", "change", None);
        const RECHECK: FootKey = ("r", "recheck setup", Some((KeyCode::Char('r'), NONE)));
        let enter = |what| ("Enter", what, Some((KeyCode::Enter, NONE)));
        let del = |what| ("Del", what, Some((KeyCode::Delete, NONE)));
        let tab = |what| ("Tab", what, Some((KeyCode::Tab, NONE)));
        let esc = |what| ("Esc", what, Some((KeyCode::Esc, NONE)));
        let ctrl = |key, c, what| (key, what, Some((KeyCode::Char(c), KeyModifiers::CONTROL)));
        let keys: &[FootKey] = match &self.screen {
            // The letters are on its buttons.
            _ if let Some(c) = self.on_top(s) => match c.what {
                Doubt::Update => &[esc("not now"), QUIT],
                Doubt::Quit(_) => &[esc(if self.restart.is_some() { "not now" } else { "cancel" }), ("Ctrl+C", "stop them and quit", None)],
                _ => &[esc("cancel"), QUIT],
            },
            _ if matches!(s.state, State::Question(_)) => &[("Enter", "reply", None), ("Ctrl+T", "talk", None), ("Esc or empty answer", "cancel", None)],
            _ if s.pending.is_some() => &[esc("decline"), QUIT],
            Screen::Home if let (found, sel) = self.slash_list(s) && !found.is_empty() => {
                let (go, fill) = match &found[sel] {
                    Choice::File(f) if self.typed_whole(f) => ("send", "fill in"),
                    Choice::File(f) if mentions::typing(&self.input.text, self.input.at).is_some_and(|(_, typed)| mentions::is_folder(f) && typed != *f) => ("look inside", "look inside"),
                    Choice::File(_) => ("fill in", "fill in"),
                    Choice::Folder(_) => ("work there", "look inside"),
                    Choice::Command(_) if matches!(commands::parse(&self.input.value()), Parsed::Command(..)) => ("run", "fill in"),
                    Choice::Command(_) => ("fill in", "fill in"),
                };
                &[enter(go), CHOOSE, tab(fill), esc("close"), QUIT]
            }
            Screen::Home => &[
                if self.suggested(s).is_some() { ("→", "use suggestion", Some((KeyCode::Right, NONE))) } else { enter("send") },
                ctrl("Ctrl+T", 't', if s.hearing == Hearing::Listening { "done talking" } else { "talk" }),
                tab("settings"),
                ctrl("Ctrl+L", 'l', "new"),
                ctrl("Ctrl+S", 's', "sessions"),
                (cube_core::os::PAUSE_KEYS, "pause", Some((KeyCode::Esc, NONE))),
                QUIT,
            ],
            Screen::Rewind(_) => &[enter("go back to before it"), CHOOSE, esc("back")],
            Screen::Agents(p) if p.open.is_some() => &[("↑↓ PgUp PgDn", "scroll", None), ctrl("Ctrl+D", 'd', "stop it"), esc("back")],
            Screen::Diff(..) => &[("↑↓ PgUp PgDn", "scroll", None), esc("back")],
            Screen::Agents(_) => &[enter("open its log"), CHOOSE, ctrl("Ctrl+D", 'd', "stop it"), esc("back")],
            Screen::Sessions(p) if p.rename.is_some() => &[enter("save"), esc("cancel")],
            Screen::Sessions(_) => &[enter("open"), CHOOSE, SEARCH, ctrl("Ctrl+R", 'r', "rename"), del("delete"), esc("back")],
            Screen::Settings { .. } if self.picker.is_some() => &[enter("use it"), CHOOSE, SEARCH, esc("cancel")],
            Screen::Settings { .. } if let Some(p) = &self.panel => match p.of {
                PanelOf::Model(_) if p.edit.is_some() && matches!(Part::all()[p.sel], Part::Opt(_)) => &[enter("save"), ("Blank", "use default", None), esc("cancel")],
                PanelOf::Security if p.edit.is_some() && p.field != RuleField::Until => &[enter("next"), esc("cancel")],
                _ if p.edit.is_some() => &[enter("save"), esc("cancel")],
                PanelOf::Model(_) => match Part::all()[p.sel] {
                    Part::Endpoint => &[enter("type a URL"), CHOOSE, STEP, del("delete"), esc("back")],
                    Part::ApiKey => &[enter("edit"), CHOOSE, esc("back")],
                    Part::Model => &[enter("list models"), CHOOSE, del("reset"), esc("back")],
                    Part::Opt(o) => &[if o.steps() { CHANGE } else { enter("edit") }, CHOOSE, del("reset"), esc("back")],
                },
                PanelOf::Tools => &[CHANGE, CHOOSE, esc("back")],
                PanelOf::Access => match access_rows()[p.sel] {
                    AccessRow::Level(p) if access::limited(p).is_err() => &[CHOOSE, esc("back")],
                    AccessRow::List(_) => &[enter("edit"), CHOOSE, del("reset"), esc("back")],
                    _ => &[CHANGE, CHOOSE, del("reset"), esc("back")],
                },
                PanelOf::Security if p.sel < BUILTIN.len() => &[CHANGE, CHOOSE, del("reset"), esc("back")],
                PanelOf::Security if p.sel + 1 == p.rows(&self.cfg) => &[enter("add"), CHOOSE, esc("back")],
                PanelOf::Security => &[enter("edit"), CHOOSE, STEP, del("delete"), esc("back")],
            },
            Screen::Settings { sel } => match FIELDS[*sel].0 {
                Field::Model(Role::Agents) => &[enter("open"), CHOOSE, del("use Cube’s"), RECHECK, tab("help"), esc("back")],
                field => &[if field.steps() { CHANGE } else { enter("open") }, CHOOSE, RECHECK, tab("help"), esc("back")],
            },
            Screen::Help if self.help.borrow().max() > 0 => &[("↑↓", "scroll", None), ("any other key", "back", Some((KeyCode::Esc, NONE)))],
            Screen::Update if self.offer.is_some() => &[QUIT],
            Screen::Help | Screen::Update => &[("any key", "back", Some((KeyCode::Esc, NONE)))],
        };
        keys.to_vec()
    }

    /// The message, in the bottom border of the lowest box in `body`, as the
    /// titles are in the top ones.
    fn draw_flash(&self, f: &mut Frame, body: Rect) {
        let Some((m, color)) = &self.flash else { return };
        let corner = |y: &u16| f.buffer_mut().cell((body.x, *y)).is_some_and(|c| c.symbol() == "╰");
        let Some(y) = (body.y..body.bottom()).rev().find(corner) else { return };
        let m = ellipsize(&one_line(m), body.width.saturating_sub(2 * INSET) as usize);
        let at = Rect { x: body.x + INSET, y, width: m.width() as u16, height: 1 }.intersection(body);
        // A space on each side, inside the corners.
        let around = Rect { x: at.x - 1, width: at.width + 2, ..at }.intersection(body);
        f.render_widget(Clear, around);
        self.text(f, at, vec![Line::styled(m, Style::new().fg(*color)).into()]);
    }

    fn draw_footer(&self, f: &mut Frame, foot: Rect, keys: &[FootKey], gap: u16, rows: &[Vec<(u16, usize)>]) {
        // More rows than were laid out (the keys changed while drawing) are cut.
        for (i, row) in rows.iter().enumerate().take(foot.height as usize) {
            let y = foot.y + i as u16;
            let mut spans: Vec<Span> = vec![Span::raw(" ".repeat(INSET as usize))];
            for &(x, n) in row {
                let (k, what, key) = keys[n];
                if let Some((code, mods)) = key {
                    let w = (k.width() + 1 + what.width()) as u16;
                    self.hit(Rect { x: foot.x + x, y, width: w, height: 1 }.intersection(foot), Hit::Key(code, mods));
                }
                spans.push(Span::styled(k, Style::new().bold()));
                spans.push(Span::styled(format!(" {what}{}", " ".repeat(gap as usize)), DIM));
            }
            f.render_widget(Line::from(spans), Rect { y, height: 1, ..foot });
        }
    }

    fn draw(&self, f: &mut Frame) {
        if let Some(sel) = self.select.as_ref().filter(|sel| sel.screen.area == f.area()) {
            f.buffer_mut().clone_from(&sel.screen);
            if sel.dragged {
                sel.text.highlight(sel.from, sel.to, f.buffer_mut());
            }
            return;
        }
        self.draw_screen(f);
        self.last.borrow_mut().clone_from(f.buffer_mut());
    }

    fn draw_screen(&self, f: &mut Frame) {
        // Before `Shared` is locked: an agent locks it while it holds its own log.
        if let Screen::Agents(AgentList { open: Some(name), rows, .. }) = &self.screen {
            let (mut rows, width) = (rows.borrow_mut(), text_width(f.area()));
            let log = self.cube.agent_log(name, rows.had(width));
            rows.update(log, width);
        }
        let s = self.shared.lock();
        *self.last_asks.borrow_mut() = asks(&s);
        self.hits.borrow_mut().clear();
        self.texts.borrow_mut().clear();
        let area = f.area();
        // The footer's keys wrap onto more rows in a narrow window (a phone),
        // so every one of them can still be read and tapped.
        let keys = self.footer_keys(&s);
        let (_, rows) = pack_keys(&keys, area.width);
        let [head, body, foot] = Layout::vertical([Constraint::Length(1), Constraint::Min(5), Constraint::Length(rows.len() as u16)]).areas(area);

        // Header: name, state badge, model and spend.
        let (badge, color, _) = state_shown(&s.shown_state());
        let model = s.model.rsplit('/').next().unwrap_or(&s.model).to_string();
        let budget = if self.cfg.budget_per_hour > 0.0 { format!(" / ${:.2}", self.cfg.budget_per_hour) } else { String::new() };
        let right = if s.cost_unknown { format!("{model}  spend unknown ") } else { format!("{model}  ${:.3}{budget} past hour ", s.spent_hour) };
        let state = |text, color| Span::styled(format!(" {text} "), Style::new().fg(Color::Black).bg(color).bold());
        let mut spans = vec![
            Span::styled(" Cube ", Style::new().bold()),
            state(badge, color),
        ];
        let voice = match s.hearing {
            Hearing::Off if s.speaking => Some(("SPEAKING", Color::Cyan)),
            Hearing::Off => None,
            Hearing::Preparing => Some(("GETTING READY TO LISTEN", Color::Blue)),
            Hearing::Listening => Some(("LISTENING", Color::LightRed)),
            Hearing::Transcribing => Some(("TRANSCRIBING", Color::Magenta)),
        };
        if let Some((what, color)) = voice {
            spans.extend([Span::raw(" "), state(what, color)]);
        }
        let used: usize = spans.iter().map(|x| x.width()).sum::<usize>() + right.chars().count();
        spans.push(Span::raw(" ".repeat((head.width as usize).saturating_sub(used))));
        spans.push(Span::styled(right, DIM));
        f.render_widget(Line::from(spans), head);

        match &self.screen {
            _ if let State::Question(q) = &s.state => {
                let (height, lines_shown, reply) = input_box(&self.reply, body.width, (body.height / 2).saturating_sub(2));
                let [question, answer] = Layout::vertical([Constraint::Min(2), Constraint::Length(height)]).areas(body);
                let mut asked = self.asked.borrow_mut();
                asked.show(q);
                self.text_box(f, question, "Cube asks", &[], "↑↓", markdown::rows(q, text_width(question)), &mut asked);
                self.boxed(f, answer, &with_facts("Your answer", lines_shown), reply);
            }
            Screen::Home => self.draw_home(f, body, &s),
            Screen::Settings { sel } => self.draw_settings(f, body, *sel),
            Screen::Sessions(p) => self.draw_sessions(f, body, p, &s),
            Screen::Rewind(p) => self.draw_rewind(f, body, p, &s),
            Screen::Agents(p) => self.draw_agents(f, body, p, &s),
            Screen::Diff(changes, pane) => {
                let mut changes = changes.borrow_mut();
                changes.update(&s);
                let facts = changes.facts();
                let rows = changes.rows(text_width(body));
                let nothing = Row::from(Line::styled("What changed was put back.", DIM));
                let none = rows.is_empty().then_some(&nothing);
                self.rows_box(f, body, "Changes in this session", &facts, "", rows.len().max(1), rows.iter().chain(none), &mut pane.borrow_mut());
            }
            Screen::Help => self.draw_help(f, body),
            Screen::Update => self.draw_update(f, body),
        }

        // Asked again: drawing the body can change them (help learns whether it scrolls).
        let keys = self.footer_keys(&s);
        let (gap, rows) = pack_keys(&keys, area.width);
        self.draw_flash(f, body);
        self.draw_footer(f, foot, &keys, gap, &rows);
        // What came up last is on top.
        self.draw_confirm(f, body, foot, &s);
        if let Some(q) = &s.pending
            && !matches!(s.state, State::Question(_))
            && self.on_top(&s).is_none()
        {
            self.draw_approval(f, body, q);
        }
    }

    fn draw_approval(&self, f: &mut Frame, body: Rect, q: &Approval) {
        let lines = diffs::approval_rows(&q.question, modal_width(body));
        let mut drawn = self.approval.borrow_mut();
        let pane = match &mut *drawn {
            Some(v) if v.q == *q => &mut v.pane,
            slot => &mut slot.insert(Shown { q: q.clone(), at: Instant::now(), pane: Pane::default() }).pane,
        };
        let note = format!("Request expires after {} min", ambient::APPROVAL_TIMEOUT.as_secs() / 60);
        // The approval is modal: nothing under it takes clicks.
        self.draw_modal(f, body, "Approval required", lines, q.scope.choices(), Some(note), pane, Hit::Answer);
    }

    /// The confirmation, unless something newer waits for your answer.
    fn draw_confirm(&self, f: &mut Frame, body: Rect, foot: Rect, s: &Shared) {
        let Some(c) = &self.confirm else { return };
        if self.on_top(s).is_none() {
            // It comes out from under that: a key may be meant for that then.
            c.waits.set(true);
            return c.since.set(None);
        }
        if c.since.get().is_none() {
            c.since.set(Some(Instant::now()));
        }
        // Only its buttons and the footer take clicks.
        self.hits.borrow_mut().retain(|(h, _)| h.y >= foot.y);
        let Asking { title, lines, buttons } = self.asking(&c.what);
        // A box of its own on the update screen, over the release notes.
        let at = if matches!(c.what, Doubt::Update) { self.update_areas(body)[0] } else { body };
        let lines = confirm_rows(&lines, modal_width(at));
        self.draw_modal(f, at, title, lines, &buttons, None, &mut c.pane.borrow_mut(), Hit::Confirm);
    }

    /// A box in the middle of `body` that asks for a decision: its text, which
    /// scrolls where it doesn't fit, a row of buttons, which always show, and
    /// a note under them.
    #[allow(clippy::too_many_arguments)]
    fn draw_modal(&self, f: &mut Frame, body: Rect, title: &str, lines: Vec<Row>, buttons: &[(char, &str)], note: Option<String>, pane: &mut Pane, hit: fn(char) -> Hit) {
        let width = modal_width(body);
        let (buttons, spots) = button_rows(buttons, width);
        // In a short window the note goes first, then the row in between.
        let most = (body.height as usize).saturating_sub(2 + buttons.len());
        let note = note.filter(|_| most >= 3);
        let gap = usize::from(most >= 2);
        let rows = lines.len().min(most.saturating_sub(gap + usize::from(note.is_some())));
        let h = (rows + gap + buttons.len() + usize::from(note.is_some()) + 2) as u16;
        let w = (width as u16 + 4).min(body.width);
        let r = Rect { x: body.x + (body.width - w) / 2, y: body.y + body.height.saturating_sub(h) / 2, width: w, height: h.min(body.height) };
        f.render_widget(Clear, r);
        pane.fit(r, rows, lines.len());
        let shown: Vec<Row> = lines.into_iter().skip(pane.top).take(rows).collect();
        let mut t = Text::from(shown.iter().map(|r| r.line.clone()).collect::<Vec<_>>());
        self.hits.borrow_mut().retain(|(h, _)| !h.intersects(r));
        let inner = Rect { x: r.x + 2, y: r.y + 1, width: r.width.saturating_sub(4), height: r.height.saturating_sub(2) };
        // Nor can what it covers be selected.
        let mut texts = self.texts.borrow_mut();
        texts.clear();
        if !shown.is_empty() {
            texts.push(TextArea::new(Rect { height: shown.len() as u16, ..inner }.intersection(inner), &shown));
        }
        if gap > 0 {
            let scrolls = if pane.max() > 0 { format!("↑↓ scroll ({})", pane.range()) } else { String::new() };
            t.push_line(Line::styled(scrolls, Style::new().light_yellow()));
        }
        let first = inner.y + t.lines.len() as u16;
        for (n, x, w, key) in spots {
            let at = Rect { x: inner.x + x as u16, y: first + n as u16, width: w as u16, height: 1 };
            self.hit(at.intersection(inner), hit(key));
        }
        t.lines.extend(buttons);
        t.lines.extend(note.map(|n| Line::styled(n, DIM)));
        let block = Block::bordered().border_type(BorderType::Double).border_style(Style::new().light_yellow()).padding(Padding::horizontal(1)).title(format!(" {title} "));
        f.render_widget(Paragraph::new(t).block(block), r);
    }

    fn draw_home(&self, f: &mut Frame, area: Rect, s: &Shared) {
        let width = text_width(area);
        let room = width.saturating_sub(NOW_LABEL);
        let mut items = self.now(s, false, room);
        // The rest at its smallest: a message, the log and where you type.
        if items.len() + 2 + 3 + 5 + 3 > area.height as usize {
            items = self.now(s, true, room);
        }
        // In a short window your messages give up rows before the rest does.
        let most = (area.height as usize).saturating_sub(items.len() + 2 + 2 + 3 + 3).clamp(1, TOLD_ROWS);
        let mut told = told(s, width, most);
        // Long values wrap while that leaves the log three rows; else each
        // is cut to one, so none pushes another out.
        let spare = area.height.saturating_sub(told.rows.len() as u16 + 2 + 3 + 5 + 2) as usize;
        let mut values: Vec<Vec<(Join, String)>> = items.iter().map(|(_, v, _)| wrap_facts(v, room)).collect();
        if values.iter().map(Vec::len).sum::<usize>() > spare {
            values = items.iter().map(|(_, v, _)| vec![(Join::Break, ellipsize(v.join("  ").trim_end(), room))]).collect();
        }
        let lines: Vec<Row> = items
            .iter()
            .zip(values)
            .flat_map(|(&(label, _, style), rows)| {
                let labels = std::iter::once(label).chain(std::iter::repeat(""));
                labels.zip(rows).map(move |(l, v)| Row::from(v).style(style).after(Span::styled(format!("{l:<NOW_LABEL$}"), DIM)))
            })
            .collect();
        let now = lines.len() as u16 + 2;
        // Ctrl+R and where it goes, beside where you type: the footer is full.
        // With `computer` off it would go nowhere.
        let (run, key) = if !self.cfg.tool_on("computer") {
            ("Enter to send".to_string(), Hit::Key(KeyCode::Enter, KeyModifiers::NONE))
        } else {
            let to = if s.target.is_empty() { String::new() } else { format!(" in {}", s.target) };
            (format!("Ctrl+R to execute immediately{to}"), Hit::Key(KeyCode::Char('r'), KeyModifiers::CONTROL))
        };
        // What you type grows into the activity log, never into the rest. An
        // opened message then takes what the log can still give.
        let suggested = self.suggested(s).map(|text| Editor { at: 0, ..Editor::new(text) });
        let (height, lines_shown, mut message) = input_box(suggested.as_ref().unwrap_or(&self.input), area.width, area.height.saturating_sub(now + told.rows.len() as u16 + 2 + 3 + 2));
        if suggested.is_some() {
            message = message.into_iter().map(|r| r.style(DIM)).collect();
        }
        // Where shell commands start, in what the rest of the title leaves:
        // two corners, two spaces and the parentheses around that.
        let rest = with_facts(&run, lines_shown.clone());
        let room = (area.width as usize).saturating_sub(4 + rest.width() + 3);
        let folder = s.folder.as_deref().map(|folder| ellipsize_start(&cube_core::files::shown(folder), room)).filter(|f| f != "…");
        // And where Ctrl+R starts in it.
        let (title, before) = match folder {
            Some(folder) => (with_facts(&folder, std::iter::once(run.clone()).chain(lines_shown)), folder.width() + 2),
            None => (rest, 0),
        };
        if told.opens && self.told_open.as_ref() == newest_told(s) {
            told = self::told(s, width, most.max(area.height.saturating_sub(now + 2 + 3 + height) as usize));
        }
        let told_height = told.rows.len() as u16 + 2;
        let [now, told_area, activity, input] =
            Layout::vertical([Constraint::Length(now), Constraint::Length(told_height), Constraint::Min(3), Constraint::Length(height)]).areas(area);

        self.text_box(f, now, "Now", &[], "", lines, &mut self.now_view.borrow_mut());
        if told.opens {
            self.hit(panel("").inner(told_area), Hit::Told);
        }
        self.boxed(f, told_area, &told.title, told.rows);

        let (log_title, lines, hits) = self.activity(s, activity.height.saturating_sub(2) as usize, text_width(activity));
        let inner = panel("").inner(activity);
        for (hit, row) in hits.into_iter().zip(inner.rows()) {
            hit.into_iter().for_each(|hit| self.hit(row, hit));
        }
        if let Some((before, _)) = log_title.split_once(COPY_TIP) {
            let tip = Rect { x: activity.x + 2 + before.width() as u16, width: COPY_TIP.width() as u16, height: 1, ..activity };
            self.hit(tip.intersection(activity), Hit::Key(KeyCode::Char('o'), KeyModifiers::CONTROL));
        }
        // The commands cover the end of the log, so nothing moves.
        let (found, sel) = self.slash_list(s);
        let height = if found.is_empty() { 0 } else { (found.len() as u16 + 2).min(activity.height) };
        let list = Rect { y: activity.bottom() - height, height, ..activity };
        f.render_widget(panel(&log_title), activity);
        // Only what shows can be selected.
        let shown = Rect { height: inner.height.min(list.y.saturating_sub(inner.y)), ..inner };
        self.text(f, shown, lines.into_iter().take(shown.height as usize).collect());
        if height > 0 {
            self.draw_slash(f, list, &found, sel);
        }

        self.boxed(f, input, &title, message);
        // The title starts after the corner and a space.
        let tip = Rect { x: input.x + 2 + before as u16, width: run.width() as u16, height: 1, ..input };
        self.hit(tip.intersection(input), key);
    }

    /// One hit per visible item, scrolling just enough to show the selection.
    fn list_lines<T>(&self, area: Rect, items: &[T], sel: usize, hit: fn(usize) -> Hit, text: impl Fn(&T, usize) -> String) -> Vec<Line<'static>> {
        let inner = panel("").inner(area);
        let top = (sel + 1).saturating_sub(inner.height as usize);
        let mut lines = vec![];
        for ((i, item), row) in items.iter().enumerate().skip(top).zip(inner.rows()) {
            self.hit(row, hit(i));
            let style = if i == sel { Style::new().cyan().add_modifier(Modifier::REVERSED) } else { Style::new() };
            lines.push(Line::from(Span::styled(text(item, inner.width as usize), style)));
        }
        lines
    }

    /// The list of commands, folders or files. In a short window, those around the selected one.
    fn draw_slash(&self, f: &mut Frame, area: Rect, found: &[Choice], sel: usize) {
        f.render_widget(Clear, area);
        // Nothing under it takes clicks.
        self.hits.borrow_mut().retain(|(h, _)| !h.intersects(area));
        let usage = COMMANDS.iter().map(|c| c.usage().width()).max().unwrap_or(0);
        let lines = self.list_lines(area, found, sel, Hit::Slash, |c, width| {
            match c {
                Choice::Command(c) => ellipsize(&format!("{:<usage$}  {}", c.usage(), c.about), width),
                Choice::Folder(f) => {
                    let why = match f.why {
                        Why::Recent => "  recent",
                        Why::Project => "  project",
                        Why::Typed | Why::Other => "",
                    };
                    ellipsize(&(ellipsize_start(&files::shown(&f.path), width.saturating_sub(why.width())) + why), width)
                }
                Choice::File(f) => ellipsize_start(f, width),
            }
        });
        let title = match found.first() {
            Some(Choice::Folder(_)) => "Folders (type part of a name)",
            Some(Choice::File(_)) => "Files (type part of a name, or a path)",
            _ => "Commands",
        };
        self.boxed(f, area, title, lines.into_iter().map(Row::from).collect());
    }

    /// What the Now panel says: label, value and its style. A value of several
    /// facts has them side by side, in `room` columns. In a `short` window the
    /// background agents share a row.
    fn now(&self, s: &Shared, short: bool, room: usize) -> Vec<(&'static str, Vec<String>, Style)> {
        let (_, color, state) = state_shown(&s.shown_state());
        let mut items = vec![("State", vec![one_line(&state)], Style::new().fg(color))];
        if let Some(cmd) = &s.background {
            items.push(("Shell", vec![format!("Still running: {}", command_line(cmd))], Style::new()));
        }
        let working: Vec<_> = s.agents.iter().filter(|a| !a.doing.ended()).collect();
        if short && !working.is_empty() {
            let all: Vec<String> = working.iter().map(|a| format!("{} ({})", a.name, a.doing.label())).collect();
            items.push(("Agents", vec![all.join(", ")], Style::new()));
        } else {
            let widest = |text: &dyn Fn(&cube_core::subagent::Shown) -> String| working.iter().map(|a| text(a).width()).max().unwrap_or(0);
            let (names, states) = (widest(&|a| a.name.clone()), widest(&|a| a.doing.label()));
            for (i, a) in working.iter().enumerate() {
                let label = if i == 0 { "Agents" } else { "" };
                let mut facts = vec![format!("{:<names$}", a.name), format!("{:<states$}", a.doing.label()), format!("since {}", clock::time(a.since)), format!("${:.3}", a.cost)];
                // A row each, with as much of the task as it leaves (/agents has all of it).
                let left = room.saturating_sub(facts.iter().map(|f| f.width() + 2).sum());
                facts.push(if left < 12 { one_line(&a.task) } else { ellipsize(&one_line(&a.task), left) });
                items.push((label, facts, Style::new()));
            }
        }
        if let Some(c) = &s.computer {
            let waiting = (!c.waiting.is_empty()).then(|| format!("waiting: {}", c.waiting.join(", ")));
            let who = c.agent.clone().or_else(|| (!c.since.is_empty()).then(|| "Cube".into()));
            let has = [who, Some(c.why.clone()).filter(|w| !w.is_empty())].into_iter().flatten().collect::<Vec<_>>().join(": ");
            let value = if has.is_empty() { waiting.unwrap_or_default() } else { with_facts(&has, waiting) };
            items.push(("Computer", vec![one_line(&value)], Style::new()));
        }
        if let Some((at, check)) = &s.wake {
            items.push(("Wakes", vec![with_facts(at, Some(one_line(check)))], Style::new()));
        }
        let context = s.context.map_or("0".into(), context_shown);
        let session = vec![format!("Looks {}", s.looks), format!("Commands {}", s.commands), format!("Times acted {}", s.action_batches), format!("Context {context}")];
        items.push(("Session", session, Style::new()));
        if let Some(o) = &self.offer {
            items.push(("Update", vec![format!("Type /update to install {} or see what’s new", o.release.tag)], Style::new()));
        }
        items
    }

    /// The log's rows on screen (see `LogView`): an entry is one line, except
    /// replies and the open one, wrapped in full, and what the model thinks now. The title says what is below.
    /// Each line comes with what a click on it does, if anything.
    fn activity(&self, s: &Shared, rows: usize, width: usize) -> (String, Vec<Row>, Vec<Option<Hit>>) {
        let log = activity_entries(s);
        let n = log.len();
        let open = self.expanded.and_then(|id| log.iter().position(|e| e.0 == id));
        // The last entry's rows, if it is still coming in and isn't open.
        let live = log.last().filter(|e| e.0 == LIVE && open != Some(n - 1)).map(|e| live_rows(e.1, LIVE_ROWS.min(rows / 2).max(1), width));
        let mut replies = self.reply_rows.borrow_mut();
        replies.keep(width, s.log_dropped());
        // Laid out once: a diff can have hundreds of rows.
        let opened = open.map(|o| entry_lines(log[o].1, true, width));
        // Where each entry starts, counting lines from the oldest, and the end.
        let mut starts = vec![0];
        for (i, &(id, e)) in log.iter().enumerate() {
            let tall = match &live {
                Some(rows) if i + 1 == n => rows.len(),
                _ if e.kind == Kind::Tell => replies.of(id, e),
                _ if open == Some(i) => opened.as_ref().map_or(1, Vec::len),
                _ => 1,
            };
            starts.push(starts[i] + tall);
        }
        let line = |i: usize| starts[i];
        let max = line(n).saturating_sub(rows);
        let reveal = |top: usize| open.map_or(top, |o| top.max(line(o + 1).saturating_sub(rows)).min(line(o)));
        let mut v = self.log_view.get();
        let top = v.hold.map_or(max, |(id, row)| {
            let i = log.partition_point(|e| e.0 < id);
            (line(i) as isize - row).clamp(0, max as isize) as usize
        });
        let top = if v.reveal { reveal(top) } else { top };
        let end = top + rows;
        let (mut lines, mut hits) = (vec![], vec![]);
        for i in (0..n).filter(|&i| line(i + 1) > top && line(i) < end) {
            let (id, row) = (log[i].0, line(i) as isize - top as isize);
            if lines.is_empty() {
                v.first = (id, row);
            }
            v.last = id;
            // An open one closes, even if the window grew until it fits.
            let hit = (open == Some(i) || expands(log[i].1, width)).then_some(Hit::Entry(id, row));
            let entry = match &live {
                Some(rows) if i + 1 == n => rows.clone(),
                _ if open == Some(i) => opened.clone().unwrap_or_default(),
                _ => entry_lines(log[i].1, false, width),
            };
            lines.extend(entry.into_iter().zip(line(i)..).filter(|(_, at)| (top..end).contains(at)).map(|(l, _)| l));
            hits.resize(lines.len(), hit);
        }
        // The end isn't held: new entries move it along.
        v.hold = (top != max).then_some(v.first);
        (v.reveal, v.rows, v.width) = (false, rows, width);
        self.log_view.set(v);
        let newer = (0..n).filter(|&i| line(i) >= end).count();
        let below = if (0..n).any(|i| line(i) < end && line(i + 1) > end) {
            "PgDn for the rest".into()
        } else if newer > 0 {
            format!("{newer} newer below")
        } else {
            String::new()
        };
        let copy = open.is_some_and(|o| line(o) < end && line(o + 1) > top).then(|| COPY_TIP.to_string());
        (with_facts("Activity", std::iter::once(below).chain(copy)), lines, hits)
    }

    fn draw_settings(&self, f: &mut Frame, area: Rect, sel: usize) {
        let width = text_width(area);
        let full = FIELDS.len() as u16 + 2;
        // Side by side where they fit, or else one list, which scrolls.
        let wide = COLUMN_ROWS + 2;
        let columns = width as u16 >= LEFT + RIGHT;
        let mut about = self.about.borrow_mut();
        let opts = self.panel.as_ref().filter(|_| self.picker.is_none()).map(|p| match p.of {
            PanelOf::Model(role) => {
                about.show(Part::all()[p.sel].help(&self.cfg, role));
                (self.model_text(p, role, width), role.label())
            }
            PanelOf::Tools => {
                about.show(tool_help(TOOLS[p.sel].0));
                (self.tools_text(p.sel, width), "Tools")
            }
            PanelOf::Access => {
                about.show(&access_help(&self.cfg, access_rows()[p.sel]));
                (self.access_text(p, width), "Shell access")
            }
            PanelOf::Security => (self.security_text(p, width, &mut about), "Security rules"),
        });
        // A short window takes rows from the list first, then from the texts.
        let setup = self.setup_text(width);
        let ([list, help, perms], columns) = match &opts {
            Some((t, _)) => {
                let columns = columns && area.height >= wide + t.height();
                let full = if columns { wide } else { full };
                let [list, panel] = share(area.height, &[(0, 3), (1, t.height()), (0, full), (1, u16::MAX)]);
                ([list, panel, 0], columns)
            }
            None => {
                let about = tallest(Field::helps(), width) as u16 + 2;
                let setup = setup.len() as u16 + 2;
                let columns = columns && area.height >= wide + 6;
                let heights = if columns {
                    share(area.height, &[(0, wide), (1, 3), (2, 3), (1, about), (2, setup)])
                } else {
                    share(area.height, &[(0, 3), (1, 3), (2, 3), (0, 7), (1, 5), (2, setup.min(6)), (0, full), (1, about), (2, setup)])
                };
                (heights, columns)
            }
        };
        let [list, help, perms] = Layout::vertical([list, help, perms].map(Constraint::Length)).areas(area);
        let inner = panel("Settings").inner(list);
        let mut pane = self.list.borrow_mut();
        let before = pane.top;
        pane.fit(list, if columns { FIELDS.len() } else { inner.height as usize }, FIELDS.len());
        pane.follow(sel..sel + 1);
        // One setting in its row, its label padded to `pad`.
        let line = |i: usize, row: Rect, pad: usize| {
            let (fl, label, _) = FIELDS[i];
            let on = i == sel;
            let label = Span::raw(row_label(on, label, pad));
            let room = (row.width as usize).saturating_sub(label.width());
            let steps = on && fl.steps();
            let value = fl.value(&self.cfg);
            let shown = ellipsize(&value, room.saturating_sub(if steps { 4 } else { 0 }));
            if self.picker.is_none() && opts.is_none() {
                if steps {
                    // The ‹ › arrows around the value step it down and up.
                    let x = row.x + label.width() as u16;
                    let v = shown.width() as u16;
                    self.hit(Rect { x, width: 2, ..row }.intersection(row), Hit::Field(i, -1));
                    self.hit(Rect { x: x + 2 + v, width: 2, ..row }.intersection(row), Hit::Field(i, 1));
                }
                self.hit(row, Hit::Field(i, 0));
            }
            let value = match &self.picker {
                Some(p) if on => p.filter.scrolled(room),
                _ => Line::from(arrows(steps, shown)),
            };
            let mut spans = vec![label];
            spans.extend(cyan(value));
            Line::from(spans)
        };
        let title = with_facts("Settings", (pane.max() > 0).then(|| pane.range()));
        f.render_widget(panel(&title), list);
        if columns {
            let mut next = 0;
            let sides = Layout::horizontal([Constraint::Min(0), Constraint::Length(RIGHT)]).areas::<2>(inner);
            for (side, groups) in sides.into_iter().zip(COLUMNS) {
                let first = next;
                let last = first + groups.iter().map(|g| g.1).sum::<usize>();
                let pad = FIELDS[first..last].iter().map(|f| f.1.width()).max().unwrap_or(0) + 3;
                let mut rows = side.rows();
                for (n, (heading, count)) in groups.into_iter().enumerate() {
                    let above = if n > 0 { 1 + COLUMNS[0][0].1.max(COLUMNS[1][0].1) - groups[0].1 } else { 0 };
                    if let Some(row) = rows.nth(above) {
                        f.render_widget(Line::styled(heading, DIM.bold()), row);
                    }
                    for (i, row) in (next..next + count).zip(rows.by_ref()) {
                        f.render_widget(line(i, row, pad), row);
                    }
                    next += count;
                }
            }
        } else {
            for (i, row) in (pane.top..FIELDS.len()).zip(inner.rows()) {
                f.render_widget(line(i, row, 37), row);
            }
        }
        if let Some(p) = &self.picker {
            self.draw_models(f, Rect { height: area.bottom().saturating_sub(help.y), ..help }, p);
            return;
        }
        if let Some((t, title)) = opts {
            // The list gave up rows for this: it comes back as it was.
            pane.top = before;
            self.setup.take();
            self.draw_opts(f, help, t, &mut about, title);
            return;
        }
        let help_text = FIELDS[sel].0.help(&self.cfg);
        about.show(help_text);
        self.text_box(f, help, "About this setting", &[], PAGE_KEYS, dim_rows(help_text, width), &mut about);
        self.text_box(f, perms, "Setup", &[], PAGE_KEYS, setup, &mut self.setup.borrow_mut());
    }

    /// What Cube can reach, with how to fix it, wrapped. One line says so
    /// when there is nothing to fix.
    fn setup_text(&self, width: usize) -> Vec<Row> {
        let mark = |ok: bool| {
            let (mark, style) = if ok { (cube_core::os::YES, Style::new().green()) } else { (cube_core::os::NO, Style::new().light_red()) };
            Span::styled(format!("{mark} "), style.bold())
        };
        let p = &self.perms;
        let checks = if p.ready() {
            vec![(true, "Ready".to_string())]
        } else {
            vec![
                (p.ax, cube_core::os::PERM_AX.into()),
                (p.screen, cube_core::os::PERM_SCREEN.into()),
                (p.input, cube_core::os::PERM_INPUT.into()),
                (p.key != KeySource::Missing, p.key.describe()),
            ]
        };
        let mut lines: Vec<Line> = checks.into_iter().map(|(ok, text)| Line::from(vec![mark(ok), Span::raw(text)])).collect();
        if let Some(cmd) = &p.capture_fix {
            lines.insert(2, Line::from(vec![mark(false), Span::raw("Enable direct window capture with this command, then press r: "), Span::styled(cmd.clone(), Style::new().yellow())]));
        }
        // Once ready, it is about apps no check can see.
        if !p.ready() || cfg!(windows) {
            lines.push(Line::styled(cube_core::os::PERM_NOTE, DIM));
        }
        lines.push(Line::styled(format!("Log: {}", self.log_path), DIM));
        lines.iter().flat_map(|l| wrap_line(l, width)).collect()
    }

    /// A model's endpoint, key, ID and options, wrapped to `width` columns.
    fn model_text(&self, p: &Panel, role: Role, width: usize) -> OptsText {
        const LABEL: usize = 23;
        let (c, parts) = (&self.cfg, Part::all());
        let room = width.saturating_sub(LABEL).max(1);
        let mut rows = vec![];
        let mut at = 0..0;
        for (i, part) in parts.iter().enumerate() {
            let on = i == p.sel;
            let first = rows.len();
            let value: Vec<Line> = match &p.edit {
                Some(ed) if on => {
                    let (lines, cursor) = if *part == Part::ApiKey { ed.masked().wrapped(room) } else { ed.wrapped(room) };
                    at = first + cursor..first + cursor + 1;
                    lines
                }
                _ => {
                    let mut value = part.value(c, role);
                    if *part == Part::ApiKey
                        && let Some(e) = self.key_trouble(role)
                    {
                        value += &format!(". Couldn’t list models: {e}");
                    }
                    let value = wrap(&arrows(on && part.steps(), value), room);
                    if on {
                        at = first..first + value.len();
                    }
                    value.into_iter().map(Line::from).collect()
                }
            };
            for (n, value) in value.into_iter().enumerate() {
                let label = if n == 0 { row_label(on, part.label(), LABEL - 3) } else { " ".repeat(LABEL) };
                let mut spans = vec![Span::raw(label)];
                spans.extend(cyan(value));
                rows.push((i, Line::from(spans)));
            }
        }
        let sends = wrap_line(&self.sends(role), width);
        let most = tallest(Part::helps(role), width) + 1 + sends.len();
        let mut about = dim_rows(parts[p.sel].help(c, role), width);
        about.push(Line::default().into());
        about.extend(sends);
        OptsText { rows, at, about, most }
    }

    /// What `role`'s requests send besides the conversation.
    fn sends(&self, role: Role) -> Line<'static> {
        let (endpoint, o) = (self.cfg.endpoint_of(role), self.cfg.options_of(role));
        let route = cube_llm::route::deterministic(&endpoint);
        let mut sends = o.fields(route.protocol, cube_llm::route::Dialect::of(&endpoint), true);
        if route.protocol == Protocol::Anthropic && o.max_tokens.is_none() && !o.extra.contains_key("max_tokens") {
            sends["max_tokens"] = "the model’s maximum".into();
        }
        let shape = match route.protocol {
            Protocol::OpenAi => "chat/completions",
            Protocol::Anthropic => "Messages",
        };
        Line::from(vec![Span::styled(format!("Sends ({shape}): "), DIM), Span::raw(serde_json::Value::Object(sends).to_string())])
    }

    /// The tools, on or off, wrapped to `width` columns.
    fn tools_text(&self, sel: usize, width: usize) -> OptsText {
        let rows = TOOLS.iter().enumerate().map(|(i, &(name, _))| {
            let value = if self.cfg.tool_on(name) { "On" } else { "Off" };
            Line::from(vec![Span::raw(row_label(i == sel, name, 11)), Span::styled(arrows(i == sel, value.into()), CYAN)])
        });
        OptsText::one_line_each(rows.collect(), sel, dim_rows(tool_help(TOOLS[sel].0), width), tallest(TOOLS.iter().map(|t| tool_help(t.0)), width))
    }

    /// What commands may do: a level for each privilege, then what is open besides.
    fn access_text(&self, p: &Panel, width: usize) -> OptsText {
        let all = access_rows();
        let label = |row: AccessRow| match row {
            AccessRow::Each => "Run commands",
            AccessRow::Level(p) => access::label(p),
            AccessRow::List(i) => ALSO[i].1,
        };
        let pad = all.iter().map(|r| label(*r).len()).max().unwrap_or(0) + 2;
        let mut also = self.cfg.shell_also.clone();
        let mut rows = vec![];
        for (i, &row) in all.iter().enumerate() {
            let on = i == p.sel;
            let label = row_label(on, label(row), pad);
            let room = width.saturating_sub(label.width());
            let (value, style) = match (row, level_of(&self.cfg, row)) {
                (AccessRow::List(i), _) => {
                    let list = ALSO[i].3(&mut also).join(", ");
                    (if list.is_empty() { "None".into() } else { ellipsize(&list, room) }, CYAN)
                }
                (_, None) => (ellipsize(NOT_LIMITED, room), DIM),
                (_, Some(level)) => {
                    let undoes = matches!(row, AccessRow::Level(p) if self.cfg.shell_access.undoes(p).is_some());
                    let (mark, style) = if undoes { ("  !", Style::new().yellow()) } else { ("", CYAN) };
                    (arrows(on, level.label().into()) + mark, style)
                }
            };
            let mut spans = vec![Span::raw(label)];
            match &p.edit {
                Some(ed) if on => spans.extend(cyan(ed.scrolled(room))),
                _ => spans.push(Span::styled(value, style)),
            }
            rows.push(Line::from(spans));
        }
        // The longest there can be: a warning on top of the help.
        let mut open = self.cfg.clone();
        Privilege::ALL.into_iter().skip(1).for_each(|p| open.shell_access.set(p, Level::Allow));
        let most = all.iter().map(|r| wrap(&access_help(&open, *r), width).len()).max().unwrap_or(0) + 1;
        OptsText::one_line_each(rows, p.sel, dim_rows(&access_help(&self.cfg, all[p.sel]), width), most)
    }

    /// Cube's rules, yours, then the row for adding one.
    fn security_text(&self, p: &Panel, width: usize, pane: &mut Pane) -> OptsText {
        const PATTERNS: &str = "Use a Rust regular expression. Add (?i) to ignore case. Cube also checks each line without spaces.";
        const UNTIL: &str = "The rule extends through the Until match or to the bottom of the screen.";
        let rules = self.cfg.rules();
        // Leave room for the selection mark, the gap and “‹ Redact ›”.
        let names = rules.iter().map(|r| r.name.width()).max().unwrap_or(0).min(width.saturating_sub(15));
        let mut rows = vec![];
        for i in 0..=rules.len() {
            let on = i == p.sel;
            let mut spans = vec![Span::raw(row_label(on, "", 0))];
            if on && let Some(ed) = &p.edit {
                let label = match p.field {
                    RuleField::Name => "Name  ",
                    RuleField::Pattern => "Pattern  ",
                    RuleField::Until => "Until (optional)  ",
                };
                spans.push(Span::raw(label));
                spans.extend(cyan(ed.scrolled(width.saturating_sub(3 + label.width()))));
            } else if let Some(rule) = rules.get(i) {
                let name = ellipsize(&rule.name, names);
                let gap = " ".repeat(names.saturating_sub(name.width()) + 2);
                spans.push(Span::raw(name + &gap));
                spans.push(Span::styled(arrows(on, rule.action.label().into()), CYAN));
            } else {
                spans.push(Span::raw("+ Add a rule"));
            }
            rows.push(Line::from(spans));
        }
        let mut lines = vec![];
        let note = match p.edit.as_ref().map(|_| p.field) {
            Some(RuleField::Name) => "Leave blank to use the pattern as the name.",
            Some(RuleField::Until) => {
                lines.extend(wrap_rows("Leave empty to cover only the match.", width));
                UNTIL
            }
            None if let Some(r) = rules.get(p.sel) => {
                // Spaces in a regular expression are significant.
                lines.extend(wrap_hard(&format!("Pattern: {}", r.pattern), width));
                if !r.until.is_empty() {
                    lines.extend(wrap_hard(&format!("Until: {}", r.until), width));
                    lines.extend(wrap_rows(UNTIL, width));
                }
                r.action.describe()
            }
            _ => PATTERNS,
        };
        lines.extend(wrap_rows(note, width));
        pane.show(&lines.iter().map(|(_, l)| l.as_str()).collect::<Vec<_>>().join("\n"));
        let about = lines.into_iter().map(|l| Row::from(l).style(DIM)).collect();
        let most = 2 + wrap(UNTIL, width).len() + tallest(Action::ALL.iter().map(|a| a.describe()), width);
        OptsText::one_line_each(rows, p.sel, about, most)
    }

    /// A settings panel, with what the selected row does.
    fn draw_opts(&self, f: &mut Frame, area: Rect, t: OptsText, about: &mut Pane, title: &str) {
        let inner = panel("").inner(area);
        // Too short for both, the options and the text about them each get
        // what the other leaves, and at least half.
        let room = inner.height.saturating_sub(1) as usize;
        let below = t.most.min((room / 2).max(room.saturating_sub(t.rows.len())));
        let rows = (room - below).min(t.rows.len()) as u16;
        let [list, between, text] = Layout::vertical([Constraint::Length(rows), Constraint::Length(1), Constraint::Min(0)]).areas(inner);
        let mut pane = self.opt_list.borrow_mut();
        pane.fit(list, list.height as usize, t.rows.len());
        pane.follow(t.at);
        for ((i, line), row) in t.rows.into_iter().skip(pane.top).zip(list.rows()) {
            // The arrows around the selected value step it, as in the settings.
            if line.spans.get(1).is_some_and(|s| s.content.starts_with("‹ ")) {
                self.hit(Rect { x: row.x + line.spans[0].width() as u16, width: 2, ..row }.intersection(row), Hit::Key(KeyCode::Left, KeyModifiers::NONE));
            }
            if line.spans.last().is_some_and(|s| s.content.ends_with(" ›")) {
                self.hit(Rect { x: row.x + line.width().saturating_sub(2) as u16, width: 2, ..row }.intersection(row), Hit::Key(KeyCode::Right, KeyModifiers::NONE));
            }
            self.hit(row, Hit::Row(i));
            f.render_widget(line, row);
        }
        about.fit(text, text.height as usize, t.about.len());
        if about.max() > 0 {
            f.render_widget(Line::styled(format!("{PAGE_KEYS} scroll ({})", about.range()), Style::new().light_yellow()), between);
        }
        let shown = t.about.into_iter().skip(about.top).take(about.rows).collect();
        f.render_widget(panel(&with_facts(title, (pane.max() > 0).then(|| pane.range()))), area);
        self.text(f, text, shown);
    }

    /// The endpoint's models under the settings, filtered by what you type.
    fn draw_models(&self, f: &mut Frame, area: Rect, p: &Picker) {
        let current = self.cfg.model_of(p.role);
        let (title, lines) = match self.models(p.role) {
            Models::Loading => ("Models (loading)".into(), vec![Line::from(Span::styled("Press Enter to use what you type.", DIM))]),
            Models::Failed(e) => {
                let lines = [Line::from(e), Line::from(""), Line::styled("Type a model ID and press Enter.", DIM)];
                let rows = lines.iter().flat_map(|l| wrap_line(l, text_width(area))).collect();
                return self.boxed(f, area, "Models (couldn’t list them)", rows);
            }
            Models::Ready(all) => {
                let matches = p.matches(&all);
                let at = p.selected(&matches, &current);
                let mut lines = self.list_lines(area, &matches, at, Hit::Model, |m, _| {
                    let mark = if **m == current { cube_core::os::YES } else { " " };
                    format!("{mark} {m}")
                });
                if matches.is_empty() {
                    lines.push(Line::from(Span::styled(format!("No match. Press Enter to use “{}” as the model ID.", p.filter.value().trim()), DIM)));
                }
                (match_count("Models", matches.len(), all.len()), lines)
            }
        };
        f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }).block(panel(&title)), area);
    }

    fn draw_sessions(&self, f: &mut Frame, area: Rect, p: &SessionPicker, s: &Shared) {
        let (title, ed) = match &p.rename {
            Some(ed) => ("New title", ed),
            _ => ("Search", &p.filter),
        };
        let (height, lines_shown, typed) = input_box(ed, area.width, 1);
        let title = with_facts(title, lines_shown);
        let [list, input] = Layout::vertical([Constraint::Min(3), Constraint::Length(height)]).areas(area);
        let all = p.list.lock().unwrap().as_ref().map(Vec::len);
        let found = p.matches().unwrap_or_default();
        let open = s.session().0;
        let at = p.sel.min(found.len().saturating_sub(1));
        let lines = self.list_lines(list, &found, at, Hit::Session, |s, width| {
            let mark = if s.id == open { cube_core::os::YES } else { " " };
            let facts = format!("{mark} {}  {:>7}  ", clock::stamp(s.used), sessions::size(s.bytes));
            let facts = if s.held && s.id != open { facts + "In another Cube  " } else { facts };
            let room = width.saturating_sub(2 + facts.width());
            facts + &ellipsize(title_shown(&s.title), room)
        });
        let say = match all {
            None => Some("Reading the sessions…"),
            Some(0) if !self.cfg.save_sessions => Some("No saved sessions. Save sessions is off in Settings."),
            Some(0) => Some("No saved sessions yet. One starts with your first message."),
            Some(_) if found.is_empty() => Some("No title matches."),
            _ => None,
        };
        let rows = lines.into_iter().chain(say.map(|s| Line::styled(s, DIM))).map(Row::from).collect();
        let count = all.map_or("Sessions".into(), |all| match_count("Sessions", found.len(), all));
        self.boxed(f, list, &count, rows);
        self.boxed(f, input, &title, typed);
    }

    /// Your messages, and under them the selected one in full with what going
    /// back does and doesn't do.
    fn draw_rewind(&self, f: &mut Frame, area: Rect, p: &RewindPicker, s: &Shared) {
        let width = text_width(area);
        let mut says = vec!["Only the conversation goes back. Files, windows and anything sent stay as they are."];
        says.push(if self.cfg.save_sessions { "It goes on in a new session. This one stays as it is, under Ctrl+S." } else { "It goes on in a new session. This one isn’t saved and will be lost." });
        if s.background.is_some() || matches!(s.state, State::Running(_)) {
            says.push("The shell command still running will be stopped.");
        }
        let says = says.into_iter().flat_map(|t| dim_rows(t, width)).collect();
        let text = p.selected().map(|p| p.texts.join("\n")).unwrap_or_default();
        let (list, about, rows) = preview(area, &text, says);
        let lines = self.list_lines(list, &p.points, p.sel, Hit::Point, |point, width| {
            ellipsize(&format!("{}  {}", point.clock, one_line(&point.texts.join(" · "))), width)
        });
        self.boxed(f, list, "Go back to before (newest first)", lines.into_iter().map(Row::from).collect());
        self.boxed(f, about, "This message", rows);
    }

    /// The background agents, and under them what the selected one is for and
    /// does; or the `log` of the open one.
    fn draw_agents(&self, f: &mut Frame, area: Rect, p: &AgentList, s: &Shared) {
        let width = text_width(area);
        if let Some(name) = &p.open {
            let facts = s.agents.iter().find(|a| a.name == *name).into_iter().flat_map(|a| {
                let context = a.context.map(|c| format!("context {}", context_shown(c)));
                std::iter::once(a.doing.label()).chain(context)
            });
            let facts: Vec<String> = facts.collect();
            let rows = p.rows.borrow();
            let nothing = Row::from(Line::styled("Nothing yet.", DIM));
            let none = (rows.len() == 0).then_some(&nothing);
            let mut pane = p.log.borrow_mut();
            // At the end it stays there as more comes.
            let end = pane.top >= pane.max();
            pane.show(name);
            if end {
                pane.top = usize::MAX;
            }
            return self.rows_box(f, area, name, &facts, "", rows.len().max(1), rows.iter().chain(none), &mut pane);
        }
        let at = p.sel.min(s.agents.len().saturating_sub(1));
        let Some(chosen) = s.agents.get(at) else {
            return self.boxed(f, area, "Agents", vec![Line::styled("No background agents in this session.", DIM).into()]);
        };
        let doing = match &chosen.doing {
            Working::Running(cmd) => format!("Running: {}", command_line(cmd)),
            Working::Held(why, then) => format!("On hold: {why}. {then}"),
            Working::Ended(_) => "Not at work. Cube can send it a message to let it go on where it left off.".into(),
            other => format!("{}.", capitalized(&other.label())),
        };
        let (list, about, rows) = preview(area, &chosen.task, dim_rows(&doing, width));
        let inner = panel("").inner(list);
        // The headings go first in a short window.
        let headed = inner.height > 1;
        let room = inner.height as usize - headed as usize;
        let top = (at + 1).saturating_sub(room);
        let names = s.agents.iter().map(|a| a.name.width()).max().unwrap_or(0).max("Agent".len());
        // After its name and state, the most useful first.
        let columns: [(&str, Vec<String>); 4] = [
            ("Context", s.agents.iter().map(|a| a.context.map_or("–".into(), context_shown)).collect()),
            ("Turns", s.agents.iter().map(|a| a.turns.to_string()).collect()),
            ("Cost", s.agents.iter().map(|a| format!("${:.3}", a.cost)).collect()),
            ("Since", s.agents.iter().map(|a| clock::time(a.since)).collect()),
        ];
        let widths = columns.each_ref().map(|(h, cells)| cells.iter().map(|c| c.width()).max().unwrap_or(0).max(h.len()));
        // The state gets what they leave. In a narrow window the last ones go.
        let states = s.agents.iter().map(|a| a.doing.label().width()).max().unwrap_or(0).max("State".len());
        let left = |n: usize| (inner.width as usize).saturating_sub(2 + names + 2 + widths[..n].iter().map(|w| w + 2).sum::<usize>());
        let shown = (0..=columns.len()).rev().find(|&n| left(n) >= states.min(16)).unwrap_or(0);
        let state = states.min(left(shown));
        let cells = |cell: &dyn Fn(usize) -> String| (0..shown).map(|n| format!("  {:>w$}", cell(n), w = widths[n])).collect::<String>();
        let mut lines = vec![];
        if headed {
            lines.push(Line::styled(format!("  {:<names$}  {:<state$}{}", "Agent", "State", cells(&|n| columns[n].0.into())), DIM).into());
        }
        for ((i, a), row) in s.agents.iter().enumerate().skip(top).zip(inner.rows().skip(lines.len())) {
            self.hit(row, Hit::Agent(i));
            let (mark, style) = if i == at { ("▸", Style::new().cyan().bold()) } else { (" ", Style::new()) };
            let label = ellipsize(&a.doing.label(), state);
            let gap = " ".repeat(state.saturating_sub(label.width()));
            let line = vec![
                Span::styled(format!("{mark} {:<names$}  ", a.name), style),
                Span::styled(label, agent_style(&a.doing)),
                Span::styled(gap + &cells(&|n| columns[n].1[i].clone()), DIM),
            ];
            lines.push(Line::from(line).into());
        }
        let total: f64 = s.agents.iter().map(|a| a.cost).sum();
        self.boxed(f, list, &format!("Agents ({} at work, ${total:.3})", s.agents.iter().filter(|a| !a.doing.ended()).count()), lines);
        self.boxed(f, about, &chosen.name, rows);
    }

    fn draw_help(&self, f: &mut Frame, area: Rect) {
        // “# ” before a heading.
        let pause = format!("Press Esc on the main screen or {}.", cube_core::os::PAUSE_LONG);
        let commands: Vec<String> = COMMANDS.iter().map(|c| format!("{}: {}", c.usage(), c.about)).collect();
        let before = [
            "# Getting started",
            "Choose an endpoint and model in Settings. Add a key if your provider requires one. Cube waits for your first message before looking at your screen.",
            "# Messages",
            "Enter sends a message. While Cube is in front, it can reply without a screenshot, run shell commands if they’re on, or switch back to your app to act.",
            "Ctrl+R switches to the app above the message box and acts right away. Leave the box empty to use your last instruction. With the computer tool off, it only sends your message.",
            "After a reply, the empty message box can suggest your next message. → puts it in the box, to change or send. Turn Suggest messages off in Settings to stop that.",
            "Ctrl+V pastes an image from the clipboard into your message, or Alt+V if your terminal keeps Ctrl+V for itself. You can also drop an image file on the terminal, or paste its path.",
            "@ and part of a file’s name lists the files in the folder Cube works in. Enter puts one in your message, and Cube gets what is in it when it reads that. For a file elsewhere type its path, as in @~/notes.txt, @../plan.md or @/etc/hosts. A folder brings the names in it, an image is attached as one.",
            "Cube starts in a new session, saved once you send a message. Ctrl+S opens, renames or deletes older ones, and Ctrl+L starts another new one.",
            "Cube works in the folder you start it in: shell commands run there, and it follows the AGENTS.md there. Before your first message, /cd chooses another: the list begins with the last five you worked in, then what is in the folder you are in. Type part of a folder’s name to find it, there or in your home folder, Tab to look inside, Enter to work there.",
            "You can run several Cubes at once, also over SSH. Each has its own session. Open one that is in another Cube to move it here: that Cube stops what it is doing in it, saves it and goes on in a new session. If a shell command is running there, Cube asks first.",
            "Sessions are saved on this computer with your messages, replies, window titles, command output and images you paste, but no screenshots of Cube’s. Turn Save sessions off to keep them in memory only.",
            "# Commands",
        ];
        let after = [
            "Type / in the message box to choose one. A message that starts with a command’s name needs a space before it.",
            "# What the model sees",
            "Cube sees the screen only while a request needs it, and not the other windows you go to (except with Displays). With Active window, it also looks once at the first window you go to after each message, so you can write “sort these files” and switch to them. Each look sends the model a screenshot, screen text, available controls and recent context.",
            "# Desktop actions",
            "Cube waits until you’re idle. Switching targets or changing the screen significantly cancels the plan.",
            cube_core::os::INPUT_STOPS_ACTIONS,
            "Cube doesn’t ask before it clicks or types. Shell requests can be approved one at a time or for the session.",
            "# Background agents",
            "With the agents tool on, Cube can hand tasks to agents that work on their own while it goes on with you. They run shell commands, and take turns on the computer if Capture scope isn’t Active window. Nobody acts while you do, and what Cube itself does on screen goes first.",
            "They only talk to Cube, which tells you what comes of it. /agents shows what each did, and stops one. Quitting or opening another session stops them all.",
            "# Pause and resume",
            &pause,
            "Pausing cancels the current look, closes open requests and stops actions before the next step.",
            cube_core::os::ESC_PAUSES,
            "# Shortcuts",
            "Ctrl+W, Ctrl+U and Ctrl+K cut text. Ctrl+Y restores it. Ctrl+Z undoes an edit.",
            "PgUp and PgDn scroll the activity log or settings help. Click a message or a cut line to expand it.",
            "Drag over text to copy it. ↑ or a click selects an activity entry, Ctrl+O copies it.",
            "An edits entry opens to the lines added and removed. /diff shows all changes in this session.",
            cube_core::os::SELECT_TEXT,
        ];
        let mut t = vec![];
        for text in before.into_iter().chain(commands.iter().map(String::as_str)).chain(after) {
            match text.strip_prefix("# ") {
                Some(heading) => t.extend([Line::default(), Line::from(Span::styled(heading, Style::new().bold()))]),
                None => t.push(Line::from(text)),
            }
        }
        self.hit(area, Hit::Key(KeyCode::Esc, KeyModifiers::NONE));
        let lines = t.iter().skip(1).flat_map(|l| wrap_line(l, text_width(area))).collect();
        self.text_box(f, area, "Using Cube", &[], "", lines, &mut self.help.borrow_mut());
    }

    /// The update screen's boxes: its question, or how the install goes, over
    /// the release notes or why it failed. The second is empty without room.
    fn update_areas(&self, area: Rect) -> [Rect; 2] {
        let Some(o) = &self.offer else { return [area, Rect::default()] };
        let height = if matches!(o.state, Install::Running(_)) {
            3
        } else {
            let Asking { lines, buttons, .. } = self.asking(&Doubt::Update);
            let width = modal_width(area);
            (confirm_rows(&lines, width).len() + 1 + button_rows(&buttons, width).0.len() + 2) as u16
        };
        let height = if area.height < height + 3 { area.height } else { height };
        Layout::vertical([Constraint::Length(height), Constraint::Min(0)]).areas(area)
    }

    /// How an install goes, or the box its question goes in (`draw_confirm`),
    /// over the release notes, or over why the update failed.
    fn draw_update(&self, f: &mut Frame, area: Rect) {
        let Some(o) = &self.offer else { return };
        let r = &o.release;
        let [question, under] = self.update_areas(area);
        if matches!(o.state, Install::Running(_)) {
            let says = format!("Updating Cube to {}. It will restart when that’s done.", r.tag);
            self.boxed(f, question, "Update", wrap_rows(&says, text_width(question)).into_iter().map(Row::from).collect());
        }
        // Each step of an install starts at the top of its text.
        let (step, title, text) = match &o.state {
            Install::Failed(e) => ("failed", "What went wrong", e.trim()),
            Install::Asked => ("asked", "What’s new", r.notes.trim()),
            Install::Running(_) => ("running", "What’s new", r.notes.trim()),
        };
        let width = text_width(area);
        let mut pane = self.update_view.borrow_mut();
        pane.show(step);
        let lines = match &o.state {
            Install::Failed(_) => text.lines().flat_map(|l| wrap_rows(l, width)).map(Row::from).collect(),
            _ => markdown::rows(text, width),
        };
        if under.height > 0 && !text.is_empty() {
            self.text_box(f, under, title, &[], PAGE_KEYS, lines, &mut pane);
        }
    }
}

/// A list above the selected message or task. The preview gives up rows
/// first so the notes explaining it stay visible.
fn preview(area: Rect, text: &str, notes: Vec<Row>) -> (Rect, Rect, Vec<Row>) {
    let width = text_width(area);
    let most = (area.height as usize).saturating_sub(3 + 2 + notes.len()).min(INPUT_ROWS as usize);
    let mut rows: Vec<Row> = text.lines().flat_map(|l| wrap_rows(l, width)).map(Row::from).collect();
    if rows.len() > most {
        rows.truncate(most);
        if let Some(last) = rows.last_mut() {
            let cut = format!("{} …", last.line);
            *last = Line::from(ellipsize(&cut, width)).into();
        }
    }
    rows.extend(notes);
    let [list, about] = Layout::vertical([Constraint::Min(3), Constraint::Length(rows.len() as u16 + 2)]).areas(area);
    (list, about, rows)
}

/// Columns for the text of a box that asks for a decision.
fn modal_width(body: Rect) -> usize {
    let around = if body.width < 60 { 0 } else { 8 };
    body.width.saturating_sub(around).min(90).saturating_sub(4) as usize
}

/// What a confirmation says, wrapped. The commands left running, set in by two
/// columns, take a row each.
fn confirm_rows(lines: &[String], width: usize) -> Vec<Row> {
    let rows = |l: &String| match l.strip_prefix("  ") {
        Some(command) => vec![Row::from(Line::from(format!("  {}", ellipsize(command, width.saturating_sub(2)))))],
        None => wrap_rows(l, width).into_iter().map(Row::from).collect(),
    };
    lines.iter().flat_map(rows).collect()
}

/// Where a button sits: its row, column, width and key.
type Spot = (usize, usize, usize, char);

/// The buttons of a box that asks for a decision, on as many rows as they
/// need. A label longer than a row goes on under itself.
fn button_rows(buttons: &[(char, &str)], width: usize) -> (Vec<Line<'static>>, Vec<Spot>) {
    let (mut rows, mut row, mut spots) = (vec![], Line::default(), vec![]);
    for &(key, label) in buttons {
        let color = match key {
            'y' => Color::Green,
            'n' => Color::Red,
            _ => Color::Cyan,
        };
        if row.width() > 0 && row.width() + 3 + 1 + label.width() > width {
            rows.push(std::mem::take(&mut row));
        }
        for (i, part) in wrap(label, width.saturating_sub(4)).into_iter().enumerate() {
            if i > 0 {
                rows.push(std::mem::take(&mut row));
            }
            spots.push((rows.len(), row.width(), 4 + part.width(), key));
            row.spans.push(if i == 0 { Span::styled(format!(" {key} "), Style::new().black().bg(color).bold()) } else { Span::raw("   ") });
            row.spans.push(Span::raw(format!(" {part}   ")));
        }
    }
    rows.push(row);
    (rows, spots)
}

/// In the title of the activity log while an entry is open.
const COPY_TIP: &str = "Ctrl+O to copy";

/// The width of the labels in the Now panel.
const NOW_LABEL: usize = 14;

/// The label of a setting, with a mark on the selected one.
fn row_label(on: bool, label: &str, pad: usize) -> String {
    format!(" {} {label:<pad$}", if on { "▸" } else { " " })
}

/// A value that ←→ step through, if they do.
fn arrows(steps: bool, value: String) -> String {
    if steps { format!("‹ {value} ›") } else { value }
}

/// The spans of a value, in its color.
fn cyan(value: Line<'static>) -> impl Iterator<Item = Span<'static>> {
    value.spans.into_iter().map(|span| span.patch_style(CYAN))
}

/// The request options as drawn.
struct OptsText {
    /// Each row with the option it belongs to.
    rows: Vec<(usize, Line<'static>)>,
    /// The rows to keep on screen: the selected option's, or the one with
    /// the cursor.
    at: Range<usize>,
    /// What the selected option does, and the fields sent.
    about: Vec<Row>,
    /// The rows `about` takes for the option with the longest text, so the
    /// boxes stay put from one to the next.
    most: usize,
}

impl OptsText {
    fn one_line_each(rows: Vec<Line<'static>>, sel: usize, about: Vec<Row>, most: usize) -> Self {
        Self { rows: rows.into_iter().enumerate().collect(), at: sel..sel + 1, most: most.max(about.len()), about }
    }
    /// The box that shows it all.
    fn height(&self) -> u16 {
        (self.rows.len() + 1 + self.most + 2) as u16
    }
}

/// "Your messages" as drawn.
struct Told {
    title: String,
    rows: Vec<Row>,
    /// The newest message is longer than its usual rows: a click opens it.
    opens: bool,
}

/// The current conversation context in up to `TOLD_ROWS` rows, or `most` if
/// that is less. The newest message can take up to `most`, and ends in "…"
/// if it is longer still.
fn told(s: &Shared, width: usize, most: usize) -> Told {
    let usual = most.min(TOLD_ROWS);
    let said: Vec<_> = s.said.iter().chain(&s.sent).collect();
    if said.is_empty() {
        let start = "Send an instruction or a question about what’s on screen.";
        return Told { title: "Your messages".into(), rows: vec![Line::styled(start, DIM).into()], opens: false };
    }
    // Newest first, whole messages, until the rows run out.
    let read = said.len().saturating_sub(s.unread + s.sent.len());
    let room = width.saturating_sub(9);
    let mut rows: Vec<Row> = vec![];
    let mut shown = 0;
    let mut opens = false;
    for (i, (at, text)) in said.iter().enumerate().rev() {
        let waits = if matches!(s.state, State::Unavailable(_)) { " (waits until Cube is ready)" } else { " (queued for the next look)" };
        let queued = if i + 1 == said.len() && i >= read { waits } else { "" };
        let style = if i >= read { Style::new().green() } else { Style::new() };
        let mut wrapped = wrap_rows(&format!("{text}{queued}"), room);
        if shown > 0 && rows.len() + wrapped.len() > usual {
            break;
        }
        opens |= wrapped.len() > usual;
        if wrapped.len() > most {
            wrapped = wrap_rows(text, room);
            // Without `queued` there may be fewer rows.
            let rest = wrapped.split_off((most - 1).min(wrapped.len()));
            let join = rest.first().map_or(Join::Space, |r| r.0);
            let rest = rest.into_iter().map(|(_, l)| l).collect::<Vec<_>>().join(" ");
            wrapped.push((join, ellipsize(&rest, room.saturating_sub(queued.width())) + queued));
        }
        // From another day it has a date, which the column has no room for.
        let clocks = std::iter::once(at.rsplit(' ').next().unwrap_or(at)).chain(std::iter::repeat(""));
        rows.splice(0..0, clocks.zip(wrapped).map(|(c, l)| Row::from(l).style(style).after(Span::styled(format!("{c:<9}"), DIM))));
        shown += 1;
    }
    let earlier = said.len() - shown;
    let title = if earlier > 0 { format!("Your messages ({earlier} earlier)") } else { "Your messages".into() };
    Told { title, rows, opens }
}

/// One activity entry: a line, or when `open` or a reply, its full text
/// wrapped under the tag, which stands out when `open`. A collapsed line that doesn't fit ends in "…".
fn entry_lines(e: &ambient::Entry, open: bool, width: usize) -> Vec<Row> {
    let tag = if open { kind_style(e.kind).add_modifier(Modifier::REVERSED) } else { kind_style(e.kind) };
    entry_rows(e, open || e.kind == Kind::Tell, tag, width)
}

/// Files listed under an entry in an agent's log. Of more, only the line that
/// counts them shows: a build touches thousands.
const FILES_SHOWN: usize = 20;

/// An entry in the log of a background agent, where all are in full but long
/// lists of files: no tag stands out as the open one, and its model calls and
/// reasoning stay in the background.
fn agent_entry(e: ambient::Entry, width: usize) -> Vec<Row> {
    let long = e.kind == Kind::Files && e.more.as_ref().is_some_and(|m| m.lines().nth(FILES_SHOWN).is_some());
    let more = if long { None } else { e.more };
    let diff = e.diff.as_ref().map(|d| diffs::log_rows(d, entry_room(width)));
    // Its name is in the title.
    let e = ambient::Entry { agent: None, more, diff: None, ..e };
    if let Some(diff) = diff {
        let line = wrap_rows(&e.text, entry_room(width)).into_iter().map(Row::from);
        return tagged(&e, line.chain(diff).collect(), kind_style(e.kind));
    }
    match e.kind {
        Kind::Look | Kind::Thought => entry_rows(&e, true, DIM, width).into_iter().map(|r| r.style(DIM)).collect(),
        kind => entry_rows(&e, true, kind_style(kind), width),
    }
}

fn entry_rows(e: &ambient::Entry, open: bool, tag_style: Style, width: usize) -> Vec<Row> {
    let room = entry_room(width);
    // Only the model writes Markdown: the rest shows as it is.
    let prose = matches!(e.kind, Kind::Tell | Kind::End | Kind::Thought);
    let body: Vec<Row> = match (open, prose) {
        (true, true) => markdown::rows(&e.text, room),
        (true, false) if let Some(d) = &e.diff => {
            let line = entry_text(e).lines().flat_map(|l| wrap_rows(l, room)).map(Row::from).collect::<Vec<_>>();
            line.into_iter().chain(diffs::entry_rows(d, room)).collect()
        }
        (true, false) => entry_text(e).lines().chain(e.more.iter().flat_map(|m| m.lines())).flat_map(|l| wrap_rows(l, room)).map(Row::from).collect(),
        (false, _) => {
            let text = if prose { one_line(&markdown::plain(&e.text)) } else { one_line(&entry_text(e)) };
            vec![(Join::Break, ellipsize(&text, room)).into()]
        }
    };
    tagged(e, body, tag_style)
}

/// What the model thinks now: the last rows of it, at most `most`.
fn live_rows(e: &ambient::Entry, most: usize, width: usize) -> Vec<Row> {
    let mut body: Vec<Row> = vec![];
    for l in e.text.lines().rev().filter(|l| !l.trim().is_empty()) {
        body.splice(0..0, wrap_rows(l, entry_room(width)).into_iter().map(Row::from));
        if body.len() >= most {
            break;
        }
    }
    body.drain(..body.len().saturating_sub(most));
    tagged(e, body, kind_style(e.kind))
}

/// `body` with the entry's clock and tag before its first row.
fn tagged(e: &ambient::Entry, body: Vec<Row>, tag_style: Style) -> Vec<Row> {
    let step = format!("  {}", cube_core::os::STEP);
    let tag = match e.kind {
        Kind::Step | Kind::Files => &step,
        _ => e.kind.label(),
    };
    let text_style = match e.kind {
        Kind::Idle | Kind::Info | Kind::Files | Kind::Thought => DIM,
        Kind::User => Style::new().green(),
        _ => Style::new(),
    };
    let head = [Span::styled(format!("{} ", e.clock), DIM), Span::styled(format!("{tag:<7}"), tag_style), Span::raw(" ")];
    body.into_iter()
        .enumerate()
        .map(|(n, row)| {
            let row = row.style(text_style);
            if n > 0 {
                return row.after(Span::raw(" ".repeat(ENTRY_INDENT)));
            }
            head.iter().rev().fold(row, |row, span| Row { indent: 0, ..row.after(span.clone()) })
        })
        .collect()
}

/// Tokens a conversation takes, and how many it may.
fn context_shown((used, most): (u64, u64)) -> String {
    let k = |n: u64| format!("{}k", (n + 500) / 1000);
    format!("{} / {}", k(used), k(most))
}

fn agent_style(doing: &Working) -> Style {
    match doing {
        Working::Thinking => Style::new().magenta(),
        Working::Running(_) | Working::Acting | Working::Ended(Status::Failed) => Style::new().light_red(),
        Working::Waiting(_) | Working::Held(..) => Style::new().blue(),
        Working::Approval => Style::new().light_yellow(),
        Working::Paused => Style::new().yellow(),
        Working::Ended(Status::Finished) => Style::new().green(),
        Working::Ended(_) => DIM,
    }
}

fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

/// Cut `text` to `width` columns, marking the cut with "…".
fn ellipsize(text: &str, width: usize) -> String {
    if text.width() <= width {
        return text.to_string();
    }
    text.chars().take(room_for(text.chars(), width)).chain(['…']).collect()
}

/// The same, but cut at the start: a path's end says the most.
fn ellipsize_start(text: &str, width: usize) -> String {
    if text.width() <= width {
        return text.to_string();
    }
    let cut = text.chars().count() - room_for(text.chars().rev(), width);
    std::iter::once('…').chain(text.chars().skip(cut)).collect()
}

/// How many of `chars` fit in `width` columns beside a "…".
fn room_for(chars: impl Iterator<Item = char>, width: usize) -> usize {
    let mut used = 0;
    chars.take_while(|c| { used += c.width().unwrap_or(0); used < width }).count()
}

/// Text in gray, wrapped.
fn dim_rows(text: &str, width: usize) -> Vec<Row> {
    wrap_rows(text, width).into_iter().map(|l| Row::from(l).style(DIM)).collect()
}

/// Word-wrap to `width` columns. A word longer than a line is split.
fn wrap(text: &str, width: usize) -> Vec<String> {
    wrap_rows(text, width).into_iter().map(|(_, row)| row).collect()
}

/// The same, with how each row goes on from the one before.
fn wrap_rows(text: &str, width: usize) -> Vec<(Join, String)> {
    let width = width.max(1);
    let mut out = vec![];
    // The row being filled, and its columns: measuring it again for each
    // word or character takes most of the time in a long log.
    let (mut join, mut line, mut len) = (Join::Break, String::new(), 0);
    for word in text.split_whitespace() {
        let wide = word.width();
        if len > 0 && len + 1 + wide <= width {
            line.push(' ');
            line.push_str(word);
            len += 1 + wide;
            continue;
        }
        if len > 0 {
            out.push((std::mem::replace(&mut join, Join::Space), std::mem::take(&mut line)));
            len = 0;
        }
        if len + wide <= width {
            line.push_str(word);
            len += wide;
            continue;
        }
        // Too long for a row: it fills them a character at a time.
        for g in word.graphemes(true) {
            let wide = g.width();
            if len + wide > width && !line.is_empty() {
                out.push((std::mem::replace(&mut join, Join::Split), std::mem::take(&mut line)));
                len = 0;
            }
            line.push_str(g);
            len += wide;
        }
    }
    out.push((join, line));
    out
}

/// Facts side by side, two spaces apart, on as many rows as they need: one
/// goes on the next row whole, and is only wrapped if it is longer than that.
fn wrap_facts(facts: &[String], width: usize) -> Vec<(Join, String)> {
    let mut out: Vec<(Join, String)> = vec![];
    for fact in facts {
        match out.last_mut() {
            Some((_, row)) if row.width() + 2 + fact.trim_end().width() <= width => {
                row.push_str("  ");
                row.push_str(fact);
            }
            _ if fact.width() <= width => out.push((if out.is_empty() { Join::Break } else { Join::Space }, fact.clone())),
            _ => {
                let first = out.is_empty();
                let rows = wrap_rows(fact, width).into_iter().enumerate();
                out.extend(rows.map(|(i, (join, row))| (if i == 0 && !first { Join::Space } else { join }, row)));
            }
        }
    }
    out.iter_mut().for_each(|(_, row)| row.truncate(row.trim_end().len()));
    out
}

/// `wrap` for a line with styles: each character keeps its own.
pub fn wrap_line(line: &Line, width: usize) -> Vec<Row> {
    let mut styles = line.spans.iter().flat_map(|s| s.content.chars().filter(|c| !c.is_whitespace()).map(move |_| s.style));
    let mut style = Style::new();
    let mut styled = |row: String| {
        let mut spans: Vec<Span> = vec![];
        for c in row.chars() {
            if !c.is_whitespace() {
                style = styles.next().unwrap_or_default();
            }
            match spans.last_mut() {
                Some(s) if s.style == style => s.content.to_mut().push(c),
                _ => spans.push(Span::styled(c.to_string(), style)),
            }
        }
        Line::from(spans)
    };
    wrap_rows(&line.to_string(), width).into_iter().map(|(join, row)| Row { join, ..styled(row).into() }).collect()
}

/// The rows the longest of `texts` takes in `width` columns.
fn tallest<'a>(texts: impl Iterator<Item = &'a str>, width: usize) -> usize {
    texts.map(|t| wrap(t, width).len()).max().unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    #[test]
    fn state_says_only_what_is_so_now() {
        let text = |st: State| state_shown(&st).2;
        assert_eq!(text(State::Ended("Reported the thread.".into())), "Waiting for your next message.");
        assert!(text(State::Paused("Esc in Cube".into())).starts_with("Paused. Resume with "));
        assert!(text(State::Paused(format!("{}: Card", ambient::SECURITY_PAUSE))).starts_with("Paused by a security rule: Card. "));
        assert_eq!(text(State::HeldUntil { why: "Too much".into(), until: "Waiting for less.".into() }), "Waiting for less.");
        let key = format!("No API key. Set one in Settings.{}https://example.com/keys.", cube_core::config::KEYS_PAGE);
        assert_eq!(text(State::Unavailable(key)), "No API key. Set one in Settings.");
        assert_eq!(text(State::Switching("Notes".into())), "Switching to Notes.");
        assert!(text(State::Running("cd /tmp\n\n  ls -l".into())).contains("cd /tmp · ls -l"), "two commands, not one");
    }

    /// The console keeps the second half of a double-width character that is
    /// overwritten by its first cell only: both have to be drawn again.
    #[test]
    fn both_halves_of_a_gone_wide_character_are_redrawn() {
        let area = Rect::new(0, 0, 6, 1);
        let frame = |text: &str, wide: &mut Vec<Position>| {
            let mut b = Buffer::empty(area);
            b.set_string(0, 0, text, Style::default());
            redraw_tails(&mut b, wide);
            b
        };
        let drawn = |a: &Buffer, b: &Buffer| a.diff(b).iter().map(|(x, ..)| *x).collect::<Vec<_>>();
        let mut wide = vec![];
        let before = frame("a日b", &mut wide);
        assert_eq!(wide, [Position::new(1, 0)]);
        let same = frame("a日b", &mut wide);
        assert!(drawn(&before, &same).is_empty(), "a character that stays isn't drawn again");
        let gone = frame("a", &mut wide);
        assert_eq!(drawn(&same, &gone), [1, 2, 3]);
        assert!(wide.is_empty());
        // Moved one cell left: its old second half is now past its end.
        let mut wide = vec![];
        let before = frame("a日", &mut wide);
        assert_eq!(drawn(&before, &frame("日", &mut wide)), [0, 2]);
    }

    /// An endpoint that is sent no fields but those you set.
    const OPENROUTER: &str = "https://openrouter.ai/api/v1";

    fn app(screen: Screen) -> App {
        app_with(screen).0
    }

    /// A TUI that panics ends the engine with it. A panic on any other thread
    /// but the main one leaves the terminal to the TUI.
    #[test]
    fn a_crashed_tui_ends_the_engine() {
        let (cube, rx) = ambient::channel();
        let ui = std::thread::Builder::new().name(TUI.into()).spawn(move || {
            assert!(ends_the_screen(&std::thread::current()));
            let _ends = Ends(cube.clone());
            // As while drawing: what it shows is locked.
            let _shown = cube.shared.lock();
            std::panic::resume_unwind(Box::new("on purpose"));
        });
        assert!(ui.unwrap().join().is_err());
        assert!(matches!(rx.try_recv(), Ok(Cmd::Quit)));
        let worker = std::thread::Builder::new().name("agent price-check".into()).spawn(|| ends_the_screen(&std::thread::current()));
        assert!(!worker.unwrap().join().unwrap());
        assert!(!std::thread::spawn(|| ends_the_screen(&std::thread::current())).join().unwrap());
        assert_eq!(crashed("a1", true, "cube.log"), "Cube crashed. Your session is saved. To continue it: cube --resume a1\nWhat happened is at the end of cube.log");
        assert_eq!(crashed("a1", false, "cube.log"), "Cube crashed.\nWhat happened is at the end of cube.log");
    }

    /// Quitting asks about what commands left running, over anything else
    /// that waits for you, and Esc goes back to it.
    #[test]
    fn quitting_asks_about_what_is_left_running() {
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert!(!app(Screen::Home).key(ctrl_c), "nothing left: it quits at once");
        let quitting = || {
            let mut a = app(Screen::Home);
            a.shared.lock().state = State::Question("Which one?".into());
            a.ask(Doubt::Quit((0..60).map(|i| format!("python3 -m http.server {}", 8000 + i)).collect()));
            a
        };
        let mut a = quitting();
        shows(&sized(&a, 100, 20), &["Quit Cube?", "http.server 8000", "↑↓ scroll (lines 1–", "y  Stop them and quit", "l  Leave them running and quit", "n  Cancel"], &[]);
        assert!(a.key(KeyEvent::from(KeyCode::Char('x'))) && a.confirm.is_some(), "any other key does nothing");
        press_keys(&mut a, [KeyCode::PageDown; 10]);
        assert!(sized(&a, 100, 20).contains("http.server 8059"), "every one can be seen");
        assert!(a.key(KeyEvent::from(KeyCode::Esc)) && a.confirm.is_none());
        assert!(sized(&a, 100, 20).contains("Which one?"));
        for key in [KeyEvent::from(KeyCode::Char('y')), KeyEvent::from(KeyCode::Char('l')), ctrl_c] {
            assert!(!quitting().key(key), "{key:?} quits");
        }
    }

    /// An app, and what it sends Cube.
    fn app_with(screen: Screen) -> (App, mpsc::Receiver<Cmd>) {
        let (cube, rx) = ambient::channel();
        let shared = cube.shared.clone();
        {
            let mut s = shared.lock();
            s.state = State::Yielding(IfBusy::Waits);
            s.model = "anthropic/claude-haiku-5.5".into();
            s.front = "Google Chrome (Dialogue test)".into();
            s.note = "A dialogue with three replies is open.".into();
            s.context = Some((12_400, 32_000));
            s.looks = 7;
            s.action_batches = 1;
            s.spent_hour = 0.0041;
            s.spent_total = 0.0041;
            for (kind, text) in [
                (Kind::Pause, "Resumed via Esc in Cube"),
                (Kind::Info, "Target: Google Chrome (Dialogue test)"),
                (Kind::Idle, "The game map is showing; no dialogue.  (1840 ms)"),
                (Kind::Look, "A dialogue with three replies is open.  (2210 ms)"),
                (Kind::Act, "click t5"),
                (Kind::Step, "click t5 \"I'd be glad to help.\" (412,530) → accessibility press · screen changed near the point"),
                (Kind::Yield, "Stopped desktop actions: Mouse click detected"),
                (Kind::Hold, "Cube’s terminal has focus"),
                (Kind::User, "next time pick the funniest reply instead"),
                (Kind::Tell, "The guard accepted your offer."),
            ] {
                s.push_log(ambient::Entry::new("14:02:11", kind, text));
            }
        }
        shared.lock().said = vec![("14:01:50".into(), "In my game, when a dialogue choice appears, pick the kindest option.".into())];
        let voice = Voice::idle(cube.clone());
        let mut cfg = Config::default();
        cfg.set_model(Role::Cube, "anthropic/claude-haiku-5.5");
        let mut a = App { screen, ..App::new(cube, voice, cfg, String::new()) };
        // The same setup list whatever this machine allows.
        a.perms.ax = false;
        (a, rx)
    }

    fn settings(field: Field) -> Screen {
        Screen::Settings { sel: FIELDS.iter().position(|f| f.0 == field).unwrap() }
    }

    /// The panel of `role`'s model, at `part`.
    fn open_part(a: &mut App, role: Role, part: Part) {
        a.screen = settings(Field::Model(role));
        a.panel = Some(Panel { sel: Part::all().iter().position(|p| *p == part).unwrap(), ..Panel::new(PanelOf::Model(role)) });
    }

    fn at_part(role: Role, part: Part) -> App {
        let mut a = app(Screen::Home);
        open_part(&mut a, role, part);
        a
    }

    /// `role`'s model list, as if fetched.
    fn list(a: &App, role: Role, models: &[&str]) {
        *a.models.lock().unwrap() = ModelList { from: a.list_of(role), state: Models::Ready(models.iter().map(|m| m.to_string()).collect()) };
    }

    fn typing(a: &App) -> bool {
        a.panel.as_ref().is_some_and(|p| p.edit.is_some())
    }

    fn press_keys(a: &mut App, codes: impl IntoIterator<Item = KeyCode>) {
        codes.into_iter().for_each(|c| press(a, c));
    }

    fn render(a: &App) -> String {
        sized(a, 110, 30)
    }

    /// All of `parts` are drawn, and none of `not`.
    #[track_caller]
    fn shows(out: &str, parts: &[&str], not: &[&str]) {
        parts.iter().for_each(|p| assert!(out.contains(p), "no {p:?} in\n{out}"));
        not.iter().for_each(|p| assert!(!out.contains(p), "{p:?} in\n{out}"));
    }

    #[test]
    fn now_panel_shows_a_pending_wake() {
        let a = app(Screen::Home);
        assert!(!render(&a).contains("Wakes"));
        a.shared.lock().wake = Some(("00:11:30".into(), "pick the next short sleep track".into()));
        let out = render(&a);
        assert!(out.contains("Wakes         00:11:30 (pick the next short sleep track)"), "{out}");
        assert!(out.contains("Session"), "the Now panel grows by a row rather than losing one");
    }

    /// A command that goes on while Cube answers you isn't lost from sight.
    #[test]
    fn now_panel_shows_a_background_command() {
        let a = app(Screen::Home);
        a.shared.lock().state = State::Thinking;
        a.shared.lock().background = Some("cargo test --workspace".into());
        shows(&render(&a), &["THINKING", "cargo test --workspace"], &[]);
        a.shared.lock().background = None;
        assert!(!render(&a).contains("cargo test"));
    }

    #[test]
    fn the_message_box_says_where_shell_commands_start() {
        let (mut a, rx) = app_with(Screen::Home);
        a.shared.lock().target = "Firefox".into();
        assert!(render(&a).contains("╭ Ctrl+R"), "the shell is off");
        a.shared.lock().folder = Some("/srv/some/long/way/down/to/Cube".into());
        assert!(render(&a).contains("╭ /srv/some/long/way/down/to/Cube (Ctrl+R to execute immediately in Firefox) ─"));
        // The path gives way, start first; then all of it.
        shows(&sized(&a, 65, 30), &["╭ …/way/down/to/Cube (Ctrl+R to execute immediately in Firefox)"], &[]);
        assert!(sized(&a, 47, 30).contains("╭ Ctrl+R to execute immediately in Firefox"));
        // The shortcut is still where it's clicked.
        type_text(&mut a, "go");
        tap(&mut a, "Ctrl+R to execute immediately");
        assert!(matches!(rx.try_recv(), Ok(Cmd::Run(Some(t), ..)) if t == "go"));
    }

    /// It is only shown until you take it, and typing takes its place.
    #[test]
    fn a_suggested_message_is_yours_to_take() {
        let (mut a, rx) = app_with(Screen::Home);
        a.shared.lock().suggestion = Some("Any gaps left?".into());
        shows(&render(&a), &["Any gaps left?", "→ use suggestion"], &[]);
        press(&mut a, KeyCode::Enter);
        assert!(rx.try_recv().is_err(), "nothing is sent that you didn't take");
        type_text(&mut a, "no");
        assert!(!render(&a).contains("Any gaps left?"));
        press_keys(&mut a, [KeyCode::Right, KeyCode::Backspace, KeyCode::Backspace]);
        assert!(render(&a).contains("Any gaps left?") && a.input.value().is_empty());
        press(&mut a, KeyCode::Right);
        assert_eq!(a.input.value(), "Any gaps left?");
        assert!(!render(&a).contains("use suggestion"));
        press(&mut a, KeyCode::Enter);
        assert!(matches!(rx.try_recv(), Ok(Cmd::Say(t, ..)) if t == "Any gaps left?"));
        assert!(a.shared.lock().suggestion.is_none(), "it was for before you wrote");
        a.shared.lock().suggestion = Some("Run it again".into());
        tap(&mut a, "use suggestion");
        assert_eq!(a.input.value(), "Run it again");
    }

    #[test]
    fn ctrl_r_only_sends_with_computer_off() {
        let (mut a, rx) = app_with(Screen::Home);
        a.cfg.set_tool("computer", false);
        a.shared.lock().target = "Firefox".into();
        a.shared.lock().state = State::Ready("Cube’s terminal has focus".into());
        shows(&render(&a), &["READY", "╭ Enter to send ─"], &["ON HOLD", "Ctrl+R"]);
        let ctrl_r = KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL);
        a.key(ctrl_r);
        assert!(rx.try_recv().is_err() && a.flash.is_some(), "nothing to send");
        type_text(&mut a, "go");
        a.key(ctrl_r);
        assert!(matches!(rx.try_recv(), Ok(Cmd::Say(t, ..)) if t == "go"));
        type_text(&mut a, "on");
        tap(&mut a, "Enter to send");
        assert!(matches!(rx.try_recv(), Ok(Cmd::Say(t, ..)) if t == "on"));
    }

    #[test]
    fn idle_ui_only_redraws_for_changes() {
        let a = app(Screen::Home);
        assert!(a.needs_draw());
        assert!(!a.needs_draw());
        // Any change to what Cube shows draws once.
        a.shared.lock().looks += 1;
        assert!(a.needs_draw());
        assert!(!a.needs_draw());
        a.shared.touch();
        assert!(a.needs_draw());
        // A countdown draws when its number changes, not before.
        let left = |a: &App, ms| a.shared.lock().state = State::Yielding(IfBusy::ChecksAt(Instant::now() + Duration::from_millis(ms)));
        left(&a, 60_900);
        assert!(a.needs_draw() && !a.needs_draw());
        assert!(render(&a).contains("in 61 s"));
        left(&a, 2_050);
        assert!(a.needs_draw());
        std::thread::sleep(Duration::from_millis(100));
        assert!(a.needs_draw() && render(&a).contains("in 2 s"));
    }

    /// The interval shown is the one that counts, and no step is without effect.
    #[test]
    fn the_busy_interval_is_never_below_the_minimum() {
        let mut c = Config { min_look_secs: 15.0, busy_look_secs: 10.0, ..Config::default() };
        assert_eq!(Field::BusyLook.value(&c), "15 s");
        let steps = |c: &mut Config, dir, n| (0..n).map(|_| { Field::BusyLook.adjust(c, dir); Field::BusyLook.value(c) }).collect::<Vec<_>>();
        assert_eq!(steps(&mut c, 1, 2), ["20 s", "30 s"]);
        assert_eq!(steps(&mut c, -1, 4), ["20 s", "15 s", "When you pause", "When you pause"]);
        assert_eq!(steps(&mut c, 1, 2), ["15 s", "20 s"]);
        c.min_look_secs = 3.0;
        assert_eq!(steps(&mut c, -1, 2), ["10 s", "When you pause"]);
        assert_eq!(steps(&mut c, 1, 1), ["10 s"]);
        c.busy_look_secs = 300.0;
        assert_eq!(steps(&mut c, 1, 1), ["300 s"]);
        // Only a settings file can ask for this.
        c.min_look_secs = 600.0;
        assert_eq!(steps(&mut c, 1, 1), ["600 s"]);
        assert_eq!(steps(&mut c, -1, 1), ["When you pause"]);
        let mut a = app(settings(Field::BusyLook));
        a.cfg.busy_look_secs = 0.0;
        assert!(sized(&a, 120, 50).contains("‹ When you pause ›"));
    }

    #[test]
    fn capture_scope_describes_only_the_chosen_one() {
        let mut a = app(settings(Field::Screen));
        for _ in Scope::ALL {
            let shown = sized(&a, 240, 50);
            for s in Scope::ALL {
                assert_eq!(shown.contains(s.describe()), s == a.cfg.scope, "{shown}");
            }
            Field::Screen.adjust(&mut a.cfg, 1);
        }
    }

    #[test]
    fn screens_render() {
        shows(&render(&app(Screen::Home)), &["WAITING FOR IDLE", "kindest option", "Stopped desktop actions"], &[]);
        let (mut a, rx) = app_with(settings(Field::Quiet));
        let quiet = render(&a);
        assert!(quiet.contains("‹ 1.5 s ›"));
        // A message has its own row: the keys stay, nothing else moves.
        a.flash = Some(("Settings saved".into(), Color::Green));
        let saved = render(&a);
        assert!(saved.contains("Settings saved") && saved.contains("recheck setup"), "{saved}");
        let differ: Vec<_> = quiet.lines().zip(saved.lines()).filter(|(x, y)| x != y).collect();
        assert_eq!(differ.len(), 1, "{differ:?}");
        a.flash = None;
        a.screen = Screen::Help;
        assert!(render(&a).contains("Getting started"));
        a.screen = Screen::Home;
        ask(&a, 7, "Run this shell command?\nls");
        shows(&render(&a), &["Approval required", "Allow once"], &[]);
        settle(&a);
        press(&mut a, KeyCode::Char('x'));
        assert!(rx.try_recv().is_err());
        ctrl(&mut a, 'y');
        assert!(rx.try_recv().is_err(), "Ctrl+Y isn't a yes");
        press(&mut a, KeyCode::Char('y'));
        assert!(matches!(rx.try_recv(), Ok(Cmd::Answer(7, 'y'))));
        // A command longer than the screen scrolls; the answer keys stay.
        let long: String = (1..=80).map(|i| format!("echo line {i}\n")).collect();
        ask(&a, 7, &format!("Run this shell command?\n{long}"));
        shows(&render(&a), &["lines 1–", "this session"], &["line 80"]);
        press_keys(&mut a, [KeyCode::PageDown; 21]);
        shows(&render(&a), &["echo line 80", "of 81", "this session"], &[]);
        shows(&sized(&a, 60, 24), &["Allow all this session", "Decline"], &[]);
        settle(&a);
        press(&mut a, KeyCode::Char('s'));
        assert!(matches!(rx.try_recv(), Ok(Cmd::Answer(7, 's'))));
        let row = |join, text: &str| (join, text.to_string());
        assert_eq!(wrap_hard("abcdef\n\nxy", 4), [row(Join::Break, "abcd"), row(Join::Split, "ef"), row(Join::Break, ""), row(Join::Break, "xy")]);
        assert_eq!(wrap_hard("日  本語", 4), [row(Join::Break, "日  "), row(Join::Split, "本語")]);
        {
            let mut s = a.shared.lock();
            s.pending = None;
            s.said.push(("14:02:30".into(), "skip the tutorial".into()));
            s.unread = 1;
        }
        a.input = Editor::new("pick the second one");
        shows(&render(&a), &["Ctrl+R to execute immediately", "pick the second one", "skip the tutorial (queued for the next look)"], &[]);
        let empty = app(Screen::Home);
        empty.shared.lock().said.clear();
        shows(&render(&empty), &["Your messages", "Send an instruction or a question"], &[]);
    }

    /// The Windows console draws a box for what its font lacks. These are all
    /// in Consolas (its default), Lucida Console and Courier New, or were seen
    /// to draw in the default; check a new one before adding it.
    #[cfg(windows)]
    #[test]
    fn screens_use_characters_the_console_has() {
        const KNOWN: &str = "─│╭╮╰╯═║╔╗╚╝ ●▸♦√×└ ←→↑↓ ‹›“”’·•…–—−";
        let with = |screen: Screen, change: &dyn Fn(&mut App)| {
            let mut a = app(screen);
            change(&mut a);
            a
        };
        let mut screens = vec![
            app(Screen::Home),
            app(Screen::Help),
            at_part(Role::Cube, Part::Endpoint),
            at_part(Role::Agents, Part::Endpoint),
            with(Screen::Settings { sel: 0 }, &|a| (a.perms.ax, a.perms.screen, a.perms.input) = (true, false, false)),
            with(Screen::Settings { sel: 0 }, &|a| {
                list(a, Role::Cube, &[&a.cfg.model()]);
                a.picker = Some(Picker { filter: Editor::default(), sel: None, role: Role::Cube });
            }),
            with(Screen::Home, &|a| ask(a, 7, &"ls\n".repeat(60))),
            with(Screen::Home, &|a| {
                log(a, Kind::Tell, REPORT);
                press(a, KeyCode::Up);
            }),
            with(Screen::Home, &|a| a.input = Editor::new("/")),
            with(Screen::Home, &|a| {
                with_points(a);
                a.open_rewind();
            }),
        ];
        screens.extend((0..FIELDS.len()).map(|sel| app(Screen::Settings { sel })));
        for a in &screens {
            let mut t = Terminal::new(TestBackend::new(110, 60)).unwrap();
            t.draw(|f| a.draw(f)).unwrap();
            for cell in t.backend().buffer().content() {
                assert!(cell.symbol().chars().all(|c| c.is_ascii() || KNOWN.contains(c)), "{:?} in\n{}", cell.symbol(), t.backend());
            }
        }
    }

    #[test]
    fn question_takes_free_text_on_any_screen() {
        let (mut a, rx) = app_with(Screen::Help);
        a.shared.lock().state = State::Question("Which file?".into());
        assert!(render(&a).contains("Which file?"));
        enter(&mut a, "Notes 2");
        assert!(matches!(rx.try_recv(), Ok(Cmd::Reply(t, _)) if t == "Notes 2"));
        for key in [KeyCode::Esc, KeyCode::Enter] {
            assert!(a.key(KeyEvent::from(key)));
            assert!(matches!(rx.try_recv(), Ok(Cmd::Reply(t, _)) if t.is_empty()));
        }
        assert!(!a.key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)));
    }

    /// On the way to another session no answer is taken: it goes in the message box.
    #[test]
    fn an_answer_too_late_is_kept_in_the_message_box() {
        let (mut a, rx) = app_with(Screen::Home);
        a.input.set("Hi.");
        a.shared.lock().state = State::Question("Which file?".into());
        type_text(&mut a, "Notes");
        a.cube.new_session().unwrap();
        assert!(matches!(rx.try_recv(), Ok(Cmd::New(_))));
        press_keys(&mut a, [KeyCode::Enter]);
        assert!(rx.try_recv().is_err() && a.input.value() == "Hi. Notes");
    }

    /// A draft typed for a question answered elsewhere isn't sent to the next one.
    #[test]
    fn a_draft_answer_goes_with_its_question() {
        let (mut a, rx) = app_with(Screen::Home);
        a.shared.lock().state = State::Question("Which file?".into());
        type_text(&mut a, "Not");
        // Answered by an app; then Cube asks something else.
        a.shared.lock().state = State::Watching;
        a.forget_stale_reply();
        a.shared.lock().state = State::Question("Which app?".into());
        press_keys(&mut a, [KeyCode::Char('M'), KeyCode::Enter]);
        assert!(matches!(rx.try_recv(), Ok(Cmd::Reply(t, _)) if t == "M"));
    }

    #[test]
    fn typing_goes_to_cube_and_a_new_session_needs_one_press() {
        let (mut a, rx) = app_with(Screen::Home);
        for c in "q s".chars() {
            assert!(a.key(KeyEvent::from(KeyCode::Char(c))), "letters are typed, not commands");
        }
        press(&mut a, KeyCode::Enter);
        assert!(matches!(rx.try_recv(), Ok(Cmd::Say(t, ..)) if t == "q s"));
        // In the log at once, before the engine reads it.
        let last = a.shared.lock().log().back().cloned().unwrap();
        assert!(last.kind == Kind::User && last.text == "q s", "{last:?}");
        assert!(render(&a).contains("q s (queued for the next look)"), "and in your messages");
        assert_eq!(a.input.value(), "");
        a.shared.lock().target = "Safari".into();
        assert!(render(&a).contains("╭ Ctrl+R to execute immediately in Safari ─"), "the box says where a run goes");
        type_text(&mut a, "go");
        ctrl(&mut a, 'r');
        assert!(matches!(rx.try_recv(), Ok(Cmd::Run(Some(t), ..)) if t == "go"));
        assert_eq!(a.input.value(), "", "sent, as with Enter");
        press(&mut a, KeyCode::Esc);
        assert!(a.shared.lock().pause.is_on() && rx.try_recv().is_err(), "Esc flips the switch, no message");
        type_text(&mut a, "x");
        ctrl(&mut a, 'l');
        assert!(matches!(rx.try_recv(), Ok(Cmd::New(_))));
        press_keys(&mut a, [KeyCode::Tab; 2]);
        assert!(matches!(a.screen, Screen::Help));
        press(&mut a, KeyCode::Tab);
        assert!(matches!(a.screen, Screen::Settings { .. }), "help goes back to the settings");
        press(&mut a, KeyCode::Esc);
        assert!(matches!(a.screen, Screen::Home) && a.input.value() == "x");
    }

    /// Replies are in full from the start; ↑ selects them and opens the rest.
    #[test]
    fn replies_show_in_full_and_looks_expand() {
        let mut a = app(Screen::Home);
        let reply = "Here's what's been going on in the GATEWAY group while you were away:\n1. Someone shared a build link.\n2. The release moved to Friday, after the demo.";
        log(&a, Kind::Tell, reply);
        log(&a, Kind::Hold, "Cube’s terminal has focus");
        // Older entries fell off: numbers, not positions, pick the entry.
        a.shared.lock().drop_oldest();
        let closed = render(&a);
        let whole = ["1. Someone shared a build link.", "after the demo.", "Cube’s terminal has focus"];
        shows(&closed, &whole, &["Ctrl+O to copy"]);
        press(&mut a, KeyCode::Up);
        shows(&render(&a), &whole, &[]);
        shows(&render(&a), &["Ctrl+O to copy"], &[]);
        // Up again: the entry before it that opens, skipping short lines
        // of the other kinds.
        for (id, why) in [(8, "a short line is skipped"), (7, "your message opens too"), (4, "the step's line is cut"), (2, "a look"), (1, "the oldest"), (1, "stays on the oldest")] {
            press(&mut a, KeyCode::Up);
            assert_eq!(a.expanded, Some(1 + id), "{why}");
        }
        // A short panel keeps the open entry in view and counts what's below.
        shows(&sized(&a, 110, 22), &["A dialogue with three replies", "newer below"], &[]);
        press_keys(&mut a, [KeyCode::Down; 6]);
        assert_eq!(a.expanded, None);
        assert_eq!(render(&a), closed);
    }

    const REPORT: &str = "## Builds\n\nTwo **failed** overnight:\n\n| Branch | Result | Why |\n|---|:-:|---|\n| `main` | ok | |\n| `beta` | failed | the disk filled up while it was linking, twice, and nobody noticed until the morning |\n\n- Free some space\n  - `target` is the biggest\n- Run it again\n\n> Ask first.";

    /// Replies and questions show their Markdown; what you wrote stays as it is.
    #[test]
    fn replies_and_questions_show_markdown() {
        let mut a = app(Screen::Home);
        log(&a, Kind::Tell, REPORT);
        let open = sized(&a, 110, 45);
        let rows = ["reply   Builds ", "  Two failed overnight:", "  Branch  Result  Why ", "  main      ok ", "  beta    failed  the disk", "  • Free some space", "    • target is the biggest", "  │ Ask first."];
        assert!(rows.iter().all(|r| open.contains(r)) && !open.contains("**"), "{open}");
        press(&mut a, KeyCode::Up);
        ctrl(&mut a, 'o');
        assert_eq!(a.copy.take().as_deref(), Some(REPORT), "copied as written");
        log(&a, Kind::User, "keep **this**");
        assert!(sized(&a, 110, 45).contains("keep **this**"));
        a.shared.lock().state = State::Question("Which?\n- **this**\n- that".into());
        shows(&render(&a), &["│ • this ", "│ • that "], &[]);
    }

    /// A long message of yours shows where it is cut, and opens in full;
    /// a tag never runs into its text.
    #[test]
    fn your_long_message_opens() {
        let mut a = app(Screen::Home);
        let said = "open SN360-4458 and rewrite its description: set up an Ubuntu 24 machine with every NGFW component, upgrade it to 26 LTS, rebuild openssl and squid, then run the regression suite";
        log(&a, Kind::User, said);
        shows(&render(&a), &["you     open SN360-4458", "…", "actions click t5"], &["regression suite"]);
        press(&mut a, KeyCode::Up);
        shows(&render(&a), &["then run the regression suite"], &[]);
    }

    /// A line of any kind opens where it is cut, by click or ↑, and not
    /// where it fits.
    #[test]
    fn any_cut_line_opens() {
        let mut a = app(Screen::Home);
        let first = a.shared.lock().log().len() as u64;
        let text = format!("click t5 {}last step", "then click t6 ".repeat(10));
        let kinds = [Kind::Info, Kind::Act, Kind::Step, Kind::Yield, Kind::Hold, Kind::Pause, Kind::Error];
        for (i, kind) in kinds.into_iter().enumerate() {
            let clock = format!("15:00:0{i}");
            a.shared.lock().push_log(ambient::Entry::new(clock.clone(), kind, text.clone()));
            assert!(!render(&a).contains("last step"));
            tap(&mut a, &clock);
            assert_eq!(a.expanded, Some(first + i as u64));
            assert!(render(&a).contains("last step"));
            // Wide enough for one line, it still closes.
            let at = spot_in(&a, &clock, (240, 30));
            click(&mut a, at);
            assert_eq!(a.expanded, None);
            let at = spot_in(&a, &clock, (240, 30));
            click(&mut a, at);
            assert_eq!(a.expanded, None, "nothing is cut");
        }
        render(&a);
        press_keys(&mut a, [KeyCode::Up, KeyCode::Up]);
        assert_eq!(a.expanded, Some(first + 5));
    }

    /// Draw at 110×30 and return where `text` starts.
    fn spot(a: &App, text: &str) -> (u16, u16) {
        spot_in(a, text, (110, 30))
    }

    /// Draw at this size and return where `text` starts.
    fn spot_in(a: &App, text: &str, (width, height): (u16, u16)) -> (u16, u16) {
        let mut t = Terminal::new(TestBackend::new(width, height)).unwrap();
        t.draw(|f| a.draw(f)).unwrap();
        let buf = t.backend().buffer();
        for y in 0..buf.area.height {
            let row: Vec<&str> = (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect();
            if let Some(at) = row.concat().find(text) {
                // The cell that starts there: a character can be several bytes.
                let x = row.iter().scan(0, |end, s| { let start = *end; *end += s.len(); Some(start) }).position(|start| start == at);
                return (x.expect("text starts at a cell") as u16, y);
            }
        }
        panic!("{text:?} not on screen:\n{}", t.backend());
    }

    fn click(a: &mut App, (column, row): (u16, u16)) {
        drag(a, (column, row), (column, row));
    }

    /// Press at one place and let go at the other.
    fn drag(a: &mut App, from: (u16, u16), to: (u16, u16)) {
        point(a, MouseEventKind::Down(MouseButton::Left), from);
        if to != from {
            point(a, MouseEventKind::Drag(MouseButton::Left), to);
        }
        point(a, MouseEventKind::Up(MouseButton::Left), to);
    }

    fn point(a: &mut App, kind: MouseEventKind, (column, row): (u16, u16)) {
        a.mouse(MouseEvent { kind, column, row, modifiers: KeyModifiers::NONE });
    }

    /// Dragging over an open reply copies it with its lines whole, and
    /// neither closes it nor lets the log move meanwhile.
    #[test]
    fn dragging_copies_text() {
        let mut a = app(Screen::Home);
        let said = format!("First {}line.\nSecond line.", "quite long ".repeat(12));
        a.shared.lock().push_log(ambient::Entry::new("15:00:00", Kind::Tell, said.clone()));
        press(&mut a, KeyCode::Up);
        let open = a.expanded;
        let (from, end) = (spot(&a, "First quite"), spot(&a, "Second line."));
        let to = (end.0 + 11, end.1);
        point(&mut a, MouseEventKind::Down(MouseButton::Left), from);
        log(&a, Kind::Info, "newer");
        assert!(!render(&a).contains("newer"), "the screen stays");
        point(&mut a, MouseEventKind::Drag(MouseButton::Left), to);
        let mut t = Terminal::new(TestBackend::new(110, 30)).unwrap();
        t.draw(|f| a.draw(f)).unwrap();
        assert_eq!((t.backend().buffer()[from].bg, t.backend().buffer()[to].bg), (Color::Blue, Color::Blue));
        point(&mut a, MouseEventKind::Up(MouseButton::Left), to);
        assert_eq!(a.copy.take(), Some(said.clone()));
        assert_eq!(a.expanded, open);
        assert!(render(&a).contains("newer"));
        // The whole entry, by key or its tip.
        ctrl(&mut a, 'o');
        assert_eq!(a.copy.take(), Some(said.clone()));
        tap(&mut a, "Ctrl+O to copy");
        assert_eq!(a.copy.take(), Some(said));
        // A click still closes it, and copies nothing.
        tap(&mut a, "First quite");
        assert_eq!((a.expanded, a.copy.take()), (None, None));
        ctrl(&mut a, 'o');
        assert!(a.copy.is_none() && a.flash.is_some());
    }

    /// What you type can be copied, spaces at a wrap included.
    #[test]
    fn dragging_copies_what_you_type() {
        let mut a = app(Screen::Home);
        let text = "one  two three ".repeat(12);
        a.paste(&text);
        let from = spot(&a, "one  two");
        drag(&mut a, from, (109, 29));
        assert_eq!(a.copy.take().as_deref(), Some(text.trim_end()));
    }

    /// A queued message in a window too narrow for its note.
    #[test]
    fn a_queued_message_fits_any_width() {
        let a = app(Screen::Home);
        let mut s = a.shared.lock();
        s.said = vec![("14:01:50".into(), "hi".into())];
        s.unread = 1;
        for (width, most) in (1..60).flat_map(|w| (1..=TOLD_ROWS).map(move |m| (w, m))) {
            told(&s, width, most);
        }
    }

    /// A request that comes up while the button is down shows at once, and
    /// letting go neither copies nor answers. Its own text can be copied.
    #[test]
    fn a_request_ends_the_selection() {
        let (mut a, _rx) = app_with(Screen::Home);
        let from = spot(&a, "The guard");
        point(&mut a, MouseEventKind::Down(MouseButton::Left), from);
        let command = format!("Run: {}\nthen\tstop", "abcdefghij".repeat(12));
        ask(&a, 7, &command);
        a.tend_select();
        assert!(render(&a).contains("Approval required"));
        point(&mut a, MouseEventKind::Up(MouseButton::Left), (from.0 + 5, from.1));
        assert!(a.copy.is_none() && a.shared.lock().pending.is_some());
        // One that came up since the last frame, before the button went down.
        a.shared.lock().pending = None;
        render(&a);
        ask(&a, 8, &command);
        point(&mut a, MouseEventKind::Down(MouseButton::Left), from);
        assert!(render(&a).contains("Approval required"));
        point(&mut a, MouseEventKind::Up(MouseButton::Left), from);
        let from = spot(&a, "Run: abc");
        drag(&mut a, from, (109, 29));
        assert_eq!(a.copy.take(), Some(command));
    }

    fn ctrl(a: &mut App, c: char) {
        a.key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL));
    }

    /// Both ways to send go through the parser: a command never reaches the
    /// model, and an error keeps what you wrote.
    #[test]
    fn commands_are_told_from_messages() {
        for now in [false, true] {
            let sent = |text: &str| {
                let (mut a, rx) = app_with(Screen::Home);
                a.input = Editor::new(text);
                if now { ctrl(&mut a, 'r') } else { press(&mut a, KeyCode::Enter) }
                (a, rx.try_iter().collect::<Vec<_>>())
            };
            for text in ["/clear", "/clear  "] {
                let (a, cmds) = sent(text);
                assert!(matches!(cmds[..], [Cmd::New(_)]) && a.input.value().is_empty(), "{text:?}");
            }
            for text in ["/claer", "/clear the table"] {
                let (a, cmds) = sent(text);
                assert!(cmds.is_empty() && a.input.value() == text, "{text:?}");
                assert!(render(&a).contains("Start with a space"));
            }
            for text in ["/home/z/notes.txt summarize this", "/etc is full", " /clear"] {
                let (a, cmds) = sent(text);
                let [Cmd::Say(got, ..) | Cmd::Run(Some(got), ..)] = &cmds[..] else { panic!("{text:?}") };
                assert!(got == text.trim() && a.input.value().is_empty());
            }
        }
    }

    /// It needs a model call, which pausing rules out: what you wrote stays
    /// for after you resume.
    #[test]
    fn compacting_waits_for_you_to_resume() {
        let (mut a, rx) = app_with(Screen::Home);
        a.input = Editor::new("/compact keep the file names");
        a.shared.lock().pause.set(true, "test");
        press(&mut a, KeyCode::Enter);
        assert!(rx.try_recv().is_err() && a.input.value() == "/compact keep the file names");
        assert!(render(&a).contains("Resume Cube first"));
        a.shared.lock().pause.set(false, "test");
        press(&mut a, KeyCode::Enter);
        assert!(matches!(rx.try_recv(), Ok(Cmd::Compact(Some(t))) if t == "keep the file names"));
        // Chosen in the list, it is ready for its text, and runs without.
        enter(&mut a, "/com");
        assert_eq!(a.input.value(), "/compact ");
        press(&mut a, KeyCode::Enter);
        assert!(matches!(rx.try_recv(), Ok(Cmd::Compact(None))) && a.input.value().is_empty());
    }

    /// As Ctrl+C does, and the command isn't kept as a draft.
    #[test]
    fn exit_quits() {
        for typed in ["/exit", "/ex"] {
            let (mut a, _rx) = app_with(Screen::Home);
            type_text(&mut a, typed);
            // Chosen in the list, it is filled in first.
            if typed != "/exit" {
                assert!(a.key(KeyEvent::from(KeyCode::Enter)) && a.input.value() == "/exit");
            }
            assert!(!a.key(KeyEvent::from(KeyCode::Enter)) && a.input.value().is_empty());
        }
        let (mut a, _rx) = app_with(Screen::Home);
        type_text(&mut a, "/exit now");
        assert!(a.key(KeyEvent::from(KeyCode::Enter)) && a.input.value() == "/exit now");
    }

    #[test]
    fn a_command_forgets_the_images_of_its_text() {
        let (mut a, _rx) = app_with(Screen::Home);
        a.pasted = vec![(1, Arc::from([1]))];
        run(&mut a, "/help");
        assert!(a.pasted.is_empty());
    }

    #[test]
    fn the_command_list_takes_its_keys_only_while_open() {
        let (mut a, rx) = app_with(Screen::Home);
        a.shared.lock().said.clear();
        let paused = |a: &App| a.shared.lock().pause.is_on();
        let before = render(&a);
        type_text(&mut a, "/");
        let out = render(&a);
        assert!(COMMANDS.iter().all(|c| out.contains(&c.usage())), "{out}");
        // Only the end of the log is covered, and the box you type in changes.
        let rows = |s: &str| s.lines().take(12).map(String::from).collect::<Vec<_>>();
        assert_eq!(rows(&before), rows(&out));
        press_keys(&mut a, [KeyCode::Down, KeyCode::Up, KeyCode::Up, KeyCode::Down]);
        assert_eq!((a.slash_list(&a.shared.lock()).1, a.expanded), (1, None), "it stops at the top, and no entry opens");
        press(&mut a, KeyCode::Tab);
        assert!(matches!(a.screen, Screen::Home) && a.input.value() == COMMANDS[1].filled());
        ctrl(&mut a, 'z');
        assert_eq!(a.input.value(), "/", "undone");
        // Esc closes it; the next one pauses.
        press(&mut a, KeyCode::Esc);
        assert!(!paused(&a) && !render(&a).contains("fill in"));
        press(&mut a, KeyCode::Esc);
        assert!(paused(&a));
        press(&mut a, KeyCode::Up);
        assert!(a.expanded.is_some(), "closed, the arrows open entries");
        // Another text opens it again, also the same one typed again.
        press_keys(&mut a, [KeyCode::Char('h'), KeyCode::Backspace]);
        assert!(render(&a).contains("fill in"));
        // Enter fills in what is partly typed, and then runs it.
        press_keys(&mut a, [KeyCode::Char('h'), KeyCode::Enter]);
        assert!(matches!(a.screen, Screen::Home) && a.input.value() == "/help");
        assert!(render(&a).contains("Enter run"));
        press(&mut a, KeyCode::Enter);
        assert!(matches!(a.screen, Screen::Help) && a.input.value().is_empty());
        press(&mut a, KeyCode::Esc);
        type_text(&mut a, "/nothing");
        press(&mut a, KeyCode::Tab);
        assert!(matches!(a.screen, Screen::Settings { .. }), "nothing matches: Tab opens the settings");
        assert!(rx.try_recv().is_err());
    }

    /// Cube works where this test does: in the crate's folder.
    #[test]
    fn a_folder_is_chosen_from_a_list() {
        let (mut a, rx) = app_with(Screen::Home);
        a.shared.lock().said.clear();
        let here = cube_core::tools::launched().unwrap();
        let src = folders::resolve("src", &here).unwrap();
        // Chosen among the commands, it lists folders.
        enter(&mut a, "/cd");
        assert_eq!(a.input.value(), "/cd ");
        shows(&render(&a), &["╭ Folders", "Enter work there"], &[]);
        type_text(&mut a, "sr");
        assert_eq!(a.slash_list(&a.shared.lock()).0.len(), 1);
        press(&mut a, KeyCode::Tab);
        assert_eq!(a.input.value(), format!("/cd {}{}", files::shown(&src), std::path::MAIN_SEPARATOR));
        assert!(rx.try_recv().is_err(), "filled in, not gone to");
        press(&mut a, KeyCode::Enter);
        assert!(matches!(rx.try_recv(), Ok(Cmd::WorkIn(f)) if f == src) && a.input.value().is_empty());
        assert!(render(&a).contains("Working in"));
        // Nothing found: what you typed stays, with why.
        run(&mut a, "/cd no such folder");
        assert!(rx.try_recv().is_err() && a.input.value() == "/cd no such folder");
        assert!(render(&a).contains("There is no folder"));
    }

    /// As above, in the crate's folder.
    #[test]
    fn a_file_is_chosen_from_a_list() {
        let (mut a, rx) = app_with(Screen::Home);
        let scanned = |a: &App| while a.file_finder.version() == 0 { std::thread::sleep(Duration::from_millis(5)) };
        type_text(&mut a, "explain @");
        shows(&render(&a), &["╭ Files", "src/", "Enter look inside"], &[]);
        scanned(&a);
        // Found by part of its name, then ready for more text.
        type_text(&mut a, "diffs");
        shows(&render(&a), &["src/diffs.rs", "Enter fill in"], &[]);
        press(&mut a, KeyCode::Enter);
        assert_eq!(a.input.value(), "explain @src/diffs.rs ");
        assert!(!render(&a).contains("╭ Files") && rx.try_recv().is_err());
        // A folder is looked into, and taken as it is when chosen again.
        type_text(&mut a, "and @sr");
        press(&mut a, KeyCode::Tab);
        assert!(a.input.value().ends_with(" and @src/") && render(&a).contains("src/tui.rs"));
        press(&mut a, KeyCode::Enter);
        assert!(a.input.value().ends_with(" and @src/ ") && rx.try_recv().is_err());
        // Typed in full, Enter sends. Anywhere on the disk will do.
        type_text(&mut a, "@../cube-cli/Cargo.toml");
        shows(&render(&a), &["../cube-cli/Cargo.toml", "Enter send"], &[]);
        press(&mut a, KeyCode::Enter);
        assert!(matches!(rx.try_recv(), Ok(Cmd::Say(t, ..)) if t == "explain @src/diffs.rs and @src/ @../cube-cli/Cargo.toml"));
        // In the middle of a message, only the name is replaced.
        a.input = Editor::new("see @diffs now");
        a.input.at = 8;
        press(&mut a, KeyCode::Tab);
        assert_eq!((a.input.value().as_str(), a.input.at), ("see @src/diffs.rs now", 18));
        ctrl(&mut a, 'z');
        assert_eq!(a.input.value(), "see @diffs now", "undone");
        // Nothing there, no list; Esc closes one before it pauses.
        for text in ["mail me@src", "ask @nobody-here", "/compact @src"] {
            a.input = Editor::new(text);
            assert!(!render(&a).contains("╭ Files"), "{text}");
        }
        a.input = Editor::new("@src");
        press(&mut a, KeyCode::Esc);
        assert!(!render(&a).contains("╭ Files") && !a.shared.lock().pause.is_on());
    }

    #[test]
    fn the_folder_stays_once_you_wrote() {
        let (mut a, rx) = app_with(Screen::Home);
        type_text(&mut a, "/");
        assert!(!render(&a).contains("/cd"), "not offered");
        a.input = Editor::new("/cd src");
        assert!(!render(&a).contains("╭ Folders"));
        press(&mut a, KeyCode::Enter);
        assert!(rx.try_recv().is_err() && a.input.value() == "/cd src");
        assert!(render(&a).contains("only change in a new session"));
    }

    #[test]
    fn a_click_in_the_command_list_stays_there() {
        let (mut a, rx) = app_with(Screen::Home);
        a.shared.lock().said.clear();
        // Enough that the log goes on under the list.
        for n in 0..20 {
            a.shared.lock().push_log(ambient::Entry::new("14:03:00", Kind::Tell, format!("line {n}")));
        }
        assert!(render(&a).contains("line 19"));
        type_text(&mut a, "/");
        tap(&mut a, "/help");
        assert_eq!((a.input.value().as_str(), a.expanded), ("/help", None));
        assert!(rx.try_recv().is_err(), "filled in, not run");
        a.input = Editor::new("/");
        let (x, y) = spot(&a, "/help");
        let last = spot(&a, "╭ Commands").1 + COMMANDS.len() as u16 + 1;
        // Its border and what is under it: neither opens an entry, and no
        // hidden text is copied.
        for at in [(x - 2, y), (x, last)] {
            click(&mut a, at);
            assert!(a.expanded.is_none() && a.input.value() == "/", "{at:?}");
        }
        assert!(a.texts.borrow().iter().filter(|t| t.area.contains(Position::new(x, y))).count() == 1);
        let log = spot(&a, "Activity").1 + 1;
        drag(&mut a, (x, log), (x + 100, y));
        let copied = a.copy.take().unwrap();
        assert!(copied.contains("line 5") && !copied.contains("line 19"), "it is under the list: {copied}");
    }

    /// Two messages to go back to, the newer look with two texts.
    fn with_points(a: &mut App) {
        let point = |look, clock: &str, texts: &[&str]| RewindPoint { look, clock: clock.into(), texts: texts.iter().map(|t| t.to_string()).collect() };
        a.shared.lock().rewind_points = vec![point(1, "14:01:50", &["/clear"]), point(2, "14:02:30", &["tidy [Image 3] up", "and hurry"])];
    }

    #[test]
    fn rewinding_shows_what_it_does_and_hands_back_the_message() {
        let (mut a, rx) = app_with(Screen::Home);
        a.shared.lock().said.clear();
        run(&mut a, "/rewind");
        assert!(matches!(a.screen, Screen::Home) && render(&a).contains("hasn’t read a message yet"));
        with_points(&mut a);
        run(&mut a, "/rewind");
        shows(&render(&a), &["14:02:30  tidy [Image 3] up · and hurry", "Files, windows and anything sent stay as they are.", "under Ctrl+S"], &["shell command still running"]);
        a.shared.lock().background = Some("make".into());
        assert!(render(&a).contains("shell command still running will be stopped"));
        press(&mut a, KeyCode::Esc);
        assert!(matches!(a.screen, Screen::Home) && a.input.value().is_empty() && rx.try_recv().is_err());
        run(&mut a, "/rewind");
        press(&mut a, KeyCode::Enter);
        assert!(matches!(rx.try_recv(), Ok(Cmd::Rewind { look: 2, .. })));
        assert!(matches!(a.screen, Screen::Home) && a.input.value() == "tidy [Image 3] up and hurry");
        // The older one, by mouse: a click chooses it, the next goes. Its
        // text was a message then, and still is.
        run(&mut a, "/rewind");
        tap(&mut a, "14:01:50");
        assert!(rx.try_recv().is_err());
        tap(&mut a, "14:01:50");
        assert!(matches!(rx.try_recv(), Ok(Cmd::Rewind { look: 1, .. })) && a.input.value() == " /clear");
        // Summarized while you chose.
        run(&mut a, "/rewind");
        press(&mut a, KeyCode::Down);
        a.shared.lock().rewind_points.remove(0);
        press(&mut a, KeyCode::Enter);
        assert!(rx.try_recv().is_err() && render(&a).contains("summarized just now"));
        assert!(matches!(&a.screen, Screen::Rewind(p) if p.points.len() == 1));
    }

    fn with_agents(a: &mut App) {
        use cube_core::subagent::{Computer, Shown};
        let shown = |name: &str, task: &str, doing| Shown { name: name.into(), task: task.into(), doing, since: 0, turns: 3, cost: 0.0125, context: Some((12_400, 128_000)) };
        let mut s = a.shared.lock();
        s.agents = vec![
            shown("mail-search", "Find the invoices\nand list them", Working::Acting),
            shown("price-check", "Compare three prices", Working::Waiting("the computer".into())),
            shown("log-reader", "Read the log", Working::Ended(Status::Finished)),
        ];
        s.computer = Some(Computer { agent: Some("mail-search".into()), why: "reading the invoice list".into(), since: "14:05:01".into(), waiting: vec!["price-check".into()] });
    }

    /// A row for each agent at work and one for who has the computer; in a
    /// short window the agents share theirs.
    #[test]
    fn now_panel_shows_agents_and_who_has_the_computer() {
        let (mut a, _rx) = app_with(Screen::Home);
        assert!(!render(&a).contains("Computer"));
        with_agents(&mut a);
        shows(&render(&a), &["Agents        mail-search  using the computer        since ", "  $0.013  Find the invoices and list t…", "price-check  waiting for the computer  since ", "Computer      mail-search: reading the invoice list (waiting: price-check)", "Session"], &["log-reader"]);
        shows(&sized(&a, 110, 18), &["Agents        mail-search (using the computer), price-check (waiting for the computer)", "Session"], &[]);
        // Cube has it, and why it says nothing of the screen meanwhile.
        a.shared.lock().computer.as_mut().unwrap().agent = None;
        assert!(render(&a).contains("Computer      Cube: reading the invoice list (waiting: price-check)"));
        a.shared.lock().agents[0].doing = Working::Thinking;
        a.shared.lock().state = State::Ready("Agent mail-search is using the computer: reading the invoice list".into());
        assert!(render(&a).contains("Ready for your message. Agent mail-search is using the computer: reading the invoice list."));
    }

    #[test]
    fn the_agent_list_opens_logs_and_stops_agents() {
        let (mut a, _rx) = app_with(Screen::Home);
        run(&mut a, "/agents");
        assert!(matches!(a.screen, Screen::Home) && render(&a).contains("Turn agents on in Settings › Tools"), "{}", render(&a));
        with_agents(&mut a);
        run(&mut a, "/agents");
        shows(&render(&a), &["Agents (2 at work, $0.0", "▸ mail-search  using the computer", "  log-reader   finished ", "12k / 128k", "and list them"], &[]);
        press_keys(&mut a, [KeyCode::Down, KeyCode::Down, KeyCode::Down]);
        assert!(render(&a).contains("let it go on where it left off"));
        ctrl(&mut a, 'd');
        assert!(render(&a).contains("log-reader isn’t at work"));
        // By mouse: a click chooses it, the next opens its log.
        tap(&mut a, "price-check");
        assert!(render(&a).contains("Compare three prices"));
        tap(&mut a, "price-check");
        shows(&render(&a), &["price-check (waiting for the computer, context 12k / 128k)", "Nothing yet."], &[]);
        // The core has none by that name here: it says so.
        ctrl(&mut a, 'd');
        assert!(render(&a).contains("no agent \"price-check\" is running"), "{}", render(&a));
        press(&mut a, KeyCode::Esc);
        assert!(matches!(&a.screen, Screen::Agents(p) if p.open.is_none() && p.sel == 1));
        press(&mut a, KeyCode::Esc);
        assert!(matches!(a.screen, Screen::Home));
    }

    /// What agents do on screen and in the shell has their name in the log.
    #[test]
    fn log_entries_say_which_agent_they_are_of() {
        let e = |kind| ambient::Entry { agent: Some("mail".into()), ..ambient::Entry::new("14:00:00", kind, "mail has the computer") };
        let line = |kind| entry_lines(&e(kind), false, 100)[0].line.to_string();
        assert!(line(Kind::Act).ends_with(" mail: mail has the computer"), "{}", line(Kind::Act));
        assert!(!line(Kind::Agent).contains("mail: "), "{}", line(Kind::Agent));
    }

    /// What an agent does along the way is in its own log, not in the main
    /// one, and opening entries passes over it.
    #[test]
    fn activity_leaves_out_what_agents_do() {
        let mut a = app(Screen::Home);
        let first = a.shared.lock().log_end();
        for (agent, kind, text) in [(None, Kind::Tell, "I handed it off"), (Some("mail"), Kind::Agent, "mail started"), (Some("mail"), Kind::Shell, "rg invoice"), (Some("mail"), Kind::Info, "has the computer"), (Some("mail"), Kind::Error, "disk full")] {
            a.shared.lock().push_log(ambient::Entry { agent: agent.map(str::to_string), more: Some("more".into()), ..ambient::Entry::new("15:00:00", kind, text) });
        }
        shows(&render(&a), &["I handed it off", "mail started", "mail: disk full"], &["rg invoice", "has the computer"]);
        for id in [4, 1, 0] {
            press(&mut a, KeyCode::Up);
            assert_eq!(a.expanded, Some(first + id));
            assert!(!render(&a).contains("rg invoice"));
        }
        press(&mut a, KeyCode::Down);
        assert_eq!(a.expanded, Some(first + 1));
    }

    /// Every entry of an agent's log is in full, so no tag is marked as open.
    #[test]
    fn an_agents_log_marks_no_tag() {
        for kind in [Kind::Look, Kind::Thought, Kind::Shell, Kind::Agent] {
            let rows = agent_entry(ambient::Entry { agent: Some("mail".into()), ..ambient::Entry::new("14:00:00", kind, "ls") }, 80);
            let marked = |s: &Span| s.style.add_modifier.contains(Modifier::REVERSED);
            assert!(!rows[0].line.spans.iter().any(marked) && !rows[0].line.to_string().contains("mail"));
        }
    }

    /// Of what a command touched, a long list is only counted there.
    #[test]
    fn an_agents_log_lists_few_files() {
        let rows = |kind, n: usize| {
            let list = (0..n).map(|i| format!("created target/{i}.o")).collect::<Vec<_>>().join("\n");
            agent_entry(ambient::Entry { more: Some(list), ..ambient::Entry::new("14:00:00", kind, format!("created {n} in target/")) }, 80).len()
        };
        assert_eq!((rows(Kind::Files, FILES_SHOWN), rows(Kind::Files, FILES_SHOWN + 1)), (FILES_SHOWN + 1, 1));
        assert_eq!(rows(Kind::Edit, 50), 51, "what it changed in the project always is");
    }

    /// The rows kept between frames are those of the log as it is now.
    #[test]
    fn an_agents_log_keeps_its_rows() {
        let entry = |n: u64| ambient::Entry::new("14:00:00", Kind::Shell, format!("echo {n} and some more words"));
        let log = |of, start, new: Range<u64>| AgentLog { of, start, new: new.map(entry).collect(), thinking: None };
        let shown = |r: &LogRows| r.iter().map(|r| r.line.to_string()).collect::<Vec<_>>();
        let whole = |of, entries: Range<u64>, width| {
            let mut r = LogRows::default();
            r.update(log(of, entries.start, entries), width);
            assert_eq!(r.len(), shown(&r).len());
            shown(&r)
        };
        let mut r = LogRows::default();
        assert_eq!(r.had(80), (0, 0));
        r.update(log(7, 0, 0..3), 80);
        assert_eq!((r.had(80), r.had(30)), ((7, 3), (0, 0)), "another width wraps it all again");
        r.update(AgentLog { thinking: Some(ambient::Entry::new("14:00:01", Kind::Thought, "Hmm")), ..log(7, 0, 3..3) }, 80);
        assert_eq!((r.len(), r.had(80)), (4, (7, 3)), "what it thinks now has no number yet");
        // Two came, and two fell off the front.
        r.update(log(7, 2, 3..5), 80);
        assert_eq!((shown(&r), r.had(80)), (whole(7, 2..5, 80), (7, 5)));
        // More fell off than were here.
        r.update(log(7, 9, 9..11), 80);
        assert_eq!((shown(&r), r.had(80)), (whole(7, 9..11, 80), (7, 11)));
        r.update(log(7, 9, 9..11), 30);
        assert_eq!(shown(&r), whole(7, 9..11, 30));
        r.update(log(8, 0, 0..1), 30);
        assert_eq!((shown(&r), r.had(30)), (whole(8, 0..1, 30), (8, 1)), "another agent");
    }

    /// The turns of the wheel that wait are one frame's, and a click after
    /// them comes after that frame.
    #[test]
    fn a_fast_wheel_draws_once() {
        let mouse = |kind| MouseEvent { kind, column: 5, row: 5, modifiers: KeyModifiers::NONE };
        let (up, down, moved) = (mouse(MouseEventKind::ScrollUp), mouse(MouseEventKind::ScrollDown), mouse(MouseEventKind::Moved));
        let click = Event::Mouse(mouse(MouseEventKind::Down(MouseButton::Left)));
        let read = |events: Vec<Event>| {
            let mut events = events.into_iter();
            wheel_turns(down, move || Ok(events.next()))
        };
        assert_eq!(read(vec![]), (vec![down], None));
        assert_eq!(read(vec![Event::Mouse(down), Event::Mouse(moved), Event::Mouse(up), click.clone(), Event::Mouse(down)]), (vec![down, down, up], Some(click)));
        assert_eq!(wheel_turns(up, || Err(std::io::Error::other("gone"))), (vec![up], None));
    }

    /// Requests of several agents follow each other: a key meant for the one
    /// before doesn't answer the next.
    #[test]
    fn a_key_that_comes_too_early_answers_nothing() {
        let (mut a, rx) = app_with(Screen::Home);
        ask(&a, 1, "Agent mail wants to run ls.");
        press(&mut a, KeyCode::Char('y'));
        assert!(rx.try_recv().is_err(), "not even drawn yet");
        assert!(render(&a).contains("Agent mail wants to run ls."));
        settle(&a);
        press(&mut a, KeyCode::Char('y'));
        assert!(matches!(rx.try_recv(), Ok(Cmd::Answer(1, 'y'))));
        ask(&a, 2, "Agent price wants to run ls.");
        render(&a);
        press_keys(&mut a, [KeyCode::Char('y'), KeyCode::Esc]);
        assert!(rx.try_recv().is_err());
        settle(&a);
        press(&mut a, KeyCode::Esc);
        assert!(matches!(rx.try_recv(), Ok(Cmd::Answer(2, 'n'))));
    }

    /// Their model is Cube's until you give them another, on any endpoint.
    #[test]
    fn background_agents_have_a_model_of_their_own() {
        let mut a = app(settings(Field::Model(Role::Agents)));
        a.cfg.set_key(Role::Cube, "k");
        let line = |a: &App| render(a).lines().find(|l| l.contains("Subagent model")).unwrap().to_string();
        assert!(line(&a).contains("▸ Subagent model") && line(&a).contains("Same as Cube’s"), "{}", render(&a));
        press(&mut a, KeyCode::Enter);
        shows(&sized(&a, 110, 44), &["‹ Same as Cube’s (llama.cpp) ›", "Same as Cube’s (anthropic/claude", "Temperature"], &[]);
        // Looking at the URL doesn't pin it.
        press_keys(&mut a, [KeyCode::Enter, KeyCode::Enter]);
        assert!(!typing(&a) && a.cfg.agents_follow());
        // A model of their own at Cube's endpoint.
        press_keys(&mut a, [KeyCode::Down, KeyCode::Down, KeyCode::Enter]);
        assert!(a.picker.as_ref().is_some_and(|p| p.role == Role::Agents));
        a.models.lock().unwrap().state = Models::Failed("no list here".into());
        enter(&mut a, "small-model");
        assert_eq!((a.cfg.model_of(Role::Agents).as_str(), a.cfg.model() == "small-model"), ("small-model", false));
        // Options of their own.
        press_keys(&mut a, [KeyCode::Down, KeyCode::Right]);
        assert_eq!((a.cfg.options_of(Role::Agents).temperature, a.cfg.options().temperature), (Some(0.0), None));
        press(&mut a, KeyCode::Esc);
        assert!(line(&a).contains("small-model at llama.cpp (temperature 0)"), "{}", line(&a));
        // An endpoint of their own, with its own key and model.
        a.cfg.added_endpoints = vec!["http://gpu-box:9000/v1".into()];
        open_part(&mut a, Role::Agents, Part::Endpoint);
        press_keys(&mut a, [KeyCode::Right, KeyCode::Right]);
        assert_eq!((a.cfg.endpoint_of(Role::Agents).as_str(), a.cfg.endpoint().as_str()), ("http://gpu-box:9000/v1", PRESETS[0].url));
        press_keys(&mut a, [KeyCode::Down, KeyCode::Enter]);
        enter(&mut a, "sk-agents");
        press_keys(&mut a, [KeyCode::Esc]);
        assert_eq!((a.cfg.key_of(Role::Agents).0.as_str(), a.cfg.api_key().0.as_str()), ("sk-agents", "k"));
        assert!(line(&a).contains("No model chosen for http://gpu-box:9000/v1"), "{}", line(&a));
        // Del goes back to all of Cube's.
        press(&mut a, KeyCode::Delete);
        assert!(a.cfg.agents_follow() && line(&a).contains("Same as Cube’s"));
        // Capture scope says what it means for them, once they are on.
        a.screen = settings(Field::Screen);
        a.cfg.scope = Scope::Window;
        assert!(!render(&a).contains("background agents don’t use the screen"));
        a.cfg.set_tool(cube_core::subagent::TOOL, true);
        assert!(render(&a).contains("background agents don’t use the screen"));
    }

    #[test]
    fn rewinding_an_unsaved_session_asks_first() {
        let (mut a, rx) = app_with(Screen::Home);
        a.cfg.save_sessions = false;
        with_points(&mut a);
        run(&mut a, "/rewind");
        assert!(render(&a).contains("will be lost"));
        press_keys(&mut a, [KeyCode::Down, KeyCode::Enter]);
        assert!(render(&a).contains("Go back?"), "{}", render(&a));
        press_keys(&mut a, [KeyCode::Enter, KeyCode::Up, KeyCode::Char('n')]);
        assert!(rx.try_recv().is_err() && a.confirm.is_none() && matches!(&a.screen, Screen::Rewind(p) if p.sel == 1), "nothing changed");
        press_keys(&mut a, [KeyCode::Enter, KeyCode::Char('y')]);
        assert!(matches!(rx.try_recv(), Ok(Cmd::Rewind { look: 1, .. })) && matches!(a.screen, Screen::Home));
        // Summarized while it asked.
        a.open_rewind();
        press(&mut a, KeyCode::Enter);
        a.shared.lock().rewind_points.pop();
        press(&mut a, KeyCode::Char('y'));
        assert!(rx.try_recv().is_err() && render(&a).contains("summarized just now"));
    }

    #[test]
    fn a_question_takes_a_command_as_its_answer() {
        let (mut a, rx) = app_with(Screen::Home);
        a.shared.lock().state = State::Question("Type what?".into());
        enter(&mut a, "/clear");
        assert!(matches!(rx.try_recv(), Ok(Cmd::Reply(t, _)) if t == "/clear") && rx.try_recv().is_err());
    }

    /// `/help` and `/model` go back to where you were: the main screen, or
    /// the settings when opened there.
    #[test]
    fn help_and_the_model_list_go_back_where_they_opened() {
        let (mut a, rx) = app_with(Screen::Home);
        run(&mut a, "/help");
        assert!(render(&a).contains("Using Cube"));
        press(&mut a, KeyCode::Esc);
        assert!(matches!(a.screen, Screen::Home));
        list(&a, Role::Cube, &["one", "two"]);
        run(&mut a, "/model");
        assert!(render(&a).contains("Models (2)"));
        press(&mut a, KeyCode::Esc);
        assert!(matches!(a.screen, Screen::Home) && a.picker.is_none());
        run(&mut a, "/model");
        enter(&mut a, "two");
        assert!(matches!(a.screen, Screen::Home) && a.cfg.model() == "two");
        assert!(matches!(rx.try_recv(), Ok(Cmd::Config(_))));
        run(&mut a, "/resume");
        assert!(matches!(a.screen, Screen::Sessions(_)));
        open_part(&mut a, Role::Cube, Part::Model);
        press_keys(&mut a, [KeyCode::Enter, KeyCode::Esc]);
        assert!(a.panel.is_some() && a.picker.is_none());
        press(&mut a, KeyCode::Esc);
        assert!(matches!(a.screen, Screen::Settings { .. }) && a.panel.is_none());
        press_keys(&mut a, [KeyCode::Tab, KeyCode::Esc]);
        assert!(matches!(a.screen, Screen::Settings { sel, .. } if FIELDS[sel].0 == Field::Model(Role::Cube)));
    }

    #[test]
    fn a_new_session_asks_only_where_the_last_would_be_lost() {
        for on in [true, false] {
            let (mut a, _rx) = app_with(Screen::Home);
            a.cfg.save_sessions = on;
            a.shared.lock().said.clear();
            run(&mut a, "/clear");
            assert_eq!(a.flash.take().unwrap().0, "New session", "nothing was said in it");
        }
        let (mut a, rx) = app_with(Screen::Home);
        a.cube.say("hello").unwrap();
        ctrl(&mut a, 'l');
        assert!(a.flash.take().unwrap().0.contains("Press Ctrl+S to open the one before") && rx.try_iter().any(|c| matches!(c, Cmd::New(_))));
        for typed in [false, true] {
            let (mut a, rx) = app_with(Screen::Home);
            a.cfg.save_sessions = false;
            a.input = Editor::new(if typed { "/clear" } else { "draft" });
            let start = |a: &mut App| if typed { press(a, KeyCode::Enter) } else { ctrl(a, 'l') };
            for no in [KeyCode::Char('n'), KeyCode::Esc] {
                start(&mut a);
                assert!(render(&a).contains("Start a new session?") && render(&a).contains("this conversation will be lost"), "{}", render(&a));
                press(&mut a, no);
                assert!(rx.try_recv().is_err() && a.confirm.is_none() && !a.input.value().is_empty() && !a.shared.lock().pause.is_on());
            }
            start(&mut a);
            press(&mut a, KeyCode::Char('y'));
            assert!(matches!(rx.try_recv(), Ok(Cmd::New(_))));
            assert_eq!(a.input.value(), if typed { "" } else { "draft" });
        }
    }

    /// One of each confirmation, with what it says and its keys.
    fn confirmations() -> Vec<(App, mpsc::Receiver<Cmd>, &'static str, &'static str)> {
        let tidy = |files| listed("a", "Tidy the desktop", files);
        let mut all = vec![];
        let mut add = |screen: Screen, what: Doubt, says, keys| {
            let (mut a, rx) = app_with(screen);
            a.cfg.save_sessions = false;
            a.cfg.security_rules.push(Rule { name: "Notes".into(), pattern: "notes".into(), ..Rule::default() });
            a.cfg.added_endpoints = vec!["http://gpu-box:9000/v1".into()];
            a.cfg.endpoint = "http://gpu-box:9000/v1".into();
            with_points(&mut a);
            a.offer = offer("- Faster looks", Install::Asked);
            a.ask(what);
            all.push((a, rx, says, keys));
        };
        let sessions = || listing(vec![tidy(3)]);
        let point = RewindPoint { look: 1, clock: "14:01:50".into(), texts: vec!["tidy up".into()] };
        add(settings(Field::Security), Doubt::DeleteRule(0), "Delete this security rule?", "yn");
        add(settings(Field::Model(Role::Cube)), Doubt::DeleteEndpoint(Role::Cube), "Delete this endpoint?", "yn");
        add(sessions(), Doubt::DeleteSession(tidy(0)), "Delete the session?", "yn");
        add(sessions(), Doubt::DeleteSession(tidy(3)), "Its scratch files are deleted too", "ykn");
        add(sessions(), Doubt::OpenSession { session: tidy(0), runs: Some("make -j8 all".into()), loses: true }, "stops: make -j8 all", "yn");
        add(sessions(), Doubt::OpenSession { session: tidy(0), runs: None, loses: true }, "this conversation will be lost", "yn");
        add(Screen::Home, Doubt::Rewind(point), "Go back?", "yn");
        add(Screen::Home, Doubt::NewSession { typed: false }, "Start a new session?", "yn");
        add(Screen::Home, Doubt::Quit(vec!["python3 -m http.server".into()]), "Quit Cube?", "yln");
        add(Screen::Update, Doubt::Update, "to v9.0.0?", "yn");
        all
    }

    /// As if the confirmation had been in view for long enough.
    fn settle_confirm(a: &App) {
        render(a);
        let c = a.confirm.as_ref().unwrap();
        c.since.set(c.since.get().map(|at| at - CLICK_GUARD));
    }

    /// Whatever it is about, only its own keys, alone, do anything, and
    /// `n` and Esc change nothing.
    #[test]
    fn every_confirmation_takes_only_its_keys() {
        for (mut a, rx, says, keys) in confirmations() {
            let shown = render(&a);
            assert!(shown.contains(says) && shown.contains(" y  ") && shown.contains(" n  "), "{says}:\n{shown}");
            let (cfg, before) = (a.cfg.clone(), a.input.value());
            let mut stray: Vec<KeyEvent> = "abcdefghijklmopqrstuvwxz12 ".chars().filter(|c| !keys.contains(*c)).map(|c| KeyEvent::from(KeyCode::Char(c))).collect();
            stray.extend([KeyCode::Enter, KeyCode::Tab, KeyCode::Delete, KeyCode::Backspace, KeyCode::Up, KeyCode::Down, KeyCode::Left, KeyCode::Right].map(KeyEvent::from));
            for held in [KeyModifiers::CONTROL, KeyModifiers::ALT, KeyModifiers::SUPER] {
                stray.extend(keys.chars().map(|c| KeyEvent::new(KeyCode::Char(c), held)));
            }
            for k in stray {
                assert!(a.key(k) && a.confirm.is_some(), "{says}: {k:?}");
            }
            a.paste("y");
            for no in [KeyCode::Char('n'), KeyCode::Char('N'), KeyCode::Esc] {
                let what = a.confirm.as_ref().unwrap().what.clone();
                let screen = std::mem::discriminant(&a.screen);
                assert!(a.key(KeyEvent::from(no)) && a.confirm.is_none(), "{says}: {no:?}");
                assert!(rx.try_recv().is_err() && a.cfg == cfg && a.input.value() == before && a.restart.is_none(), "{says}: {no:?}");
                assert!(matches!(a.offer.as_ref().unwrap().state, Install::Asked) && !a.shared.lock().pause.is_on());
                assert!(matches!(what, Doubt::Update) || std::mem::discriminant(&a.screen) == screen, "{says}");
                if matches!(what, Doubt::Update) {
                    a.screen = Screen::Update;
                }
                a.ask(what);
            }
        }
    }

    /// `y` does what the question says.
    #[test]
    fn y_does_what_was_asked() {
        for (mut a, rx, says, _) in confirmations() {
            let what = a.confirm.as_ref().unwrap().what.clone();
            // It would download it.
            if matches!(what, Doubt::Update) {
                continue;
            }
            let on = a.key(KeyEvent::from(KeyCode::Char('y')));
            assert!(a.confirm.is_none() && on != matches!(what, Doubt::Quit(_)), "{says}");
            let sent = rx.try_recv();
            let done = match what {
                Doubt::DeleteRule(_) => a.cfg.security_rules.is_empty() && a.flash.as_ref().unwrap().0 == "Deleted “Notes”",
                Doubt::DeleteEndpoint(_) => a.cfg.added_endpoints.is_empty(),
                // There is none by that name on disk here.
                Doubt::DeleteSession(_) => a.flash.is_some(),
                Doubt::OpenSession { .. } => matches!(sent, Ok(Cmd::Open(id, _)) if id == "a"),
                Doubt::Rewind(_) => matches!(sent, Ok(Cmd::Rewind { look: 1, .. })),
                Doubt::NewSession { .. } => matches!(sent, Ok(Cmd::New(_))),
                Doubt::Quit(_) | Doubt::Update => true,
            };
            assert!(done, "{says}");
        }
    }

    /// `y` deletes a session with its files, `k` and its button keep them.
    #[test]
    fn k_keeps_the_files_of_a_deleted_session() {
        for (kept, answer) in [(false, "y"), (true, "k"), (true, "K"), (true, "click")] {
            let (mut a, rx) = app_with(Screen::Home);
            // The one open: the engine is told to delete it.
            let id = a.cube.session().0;
            a.ask(Doubt::DeleteSession(sessions::Listed { held: true, ..listed(&id, "Tidy", 3) }));
            settle_confirm(&a);
            if answer == "click" { tap(&mut a, "Delete, keep scratch files") } else { press(&mut a, KeyCode::Char(answer.chars().next().unwrap())) }
            assert!(matches!(rx.try_recv(), Ok(Cmd::Delete { id: d, keep, .. }) if d == id && keep.is_some() == kept), "{answer}");
            assert!(a.confirm.is_none() && a.flash.as_ref().unwrap().0.contains("kept its scratch files") == kept, "{answer}");
        }
    }

    /// The buttons do what their keys do, once they can have been seen.
    #[test]
    fn a_confirmation_takes_clicks_on_its_buttons() {
        for (mut a, _rx, says, keys) in confirmations() {
            let no = spot(&a, " n  ");
            tap(&mut a, " n  ");
            assert!(a.confirm.is_some(), "{says}: too soon after it appeared");
            settle_confirm(&a);
            // Beside it, and on what it covers.
            click(&mut a, (0, 3));
            click(&mut a, (no.0, no.1 - 1));
            assert!(a.confirm.is_some(), "{says}");
            if keys.contains('l') {
                let (x, y) = spot(&a, "Leave them running");
                let at = |kind| MouseEvent { kind, column: x + 3, row: y, modifiers: KeyModifiers::NONE };
                assert!(!a.mouse(at(MouseEventKind::Down(MouseButton::Left))), "it quits");
                a.ask(Doubt::Quit(vec!["python3 -m http.server".into()]));
                settle_confirm(&a);
            }
            click(&mut a, (no.0 + 5, no.1));
            assert!(a.confirm.is_none(), "{says}");
        }
        let (mut a, _rx, ..) = confirmations().swap_remove(0);
        settle_confirm(&a);
        tap(&mut a, "Delete   ");
        assert!(a.cfg.security_rules.is_empty());
    }

    /// The buttons show whole in any window that has rows for them, and with
    /// one more so does what is asked.
    #[test]
    fn a_confirmation_fits_narrow_and_short_windows() {
        for (a, _rx, says, _) in confirmations() {
            let what = a.confirm.as_ref().unwrap().what.clone();
            let Asking { lines, buttons, .. } = a.asking(&what);
            let start = lines[0].split_whitespace().next().unwrap().to_string();
            for (width, height) in [(110, 30), (60, 12), (40, 24), (40, 12), (34, 14)] {
                let out = sized(&a, width, height);
                assert!(out.contains(&start), "{says} at {width}×{height}:\n{out}");
                for (key, label) in &buttons {
                    let first = wrap(label, width as usize - 8).remove(0);
                    assert!(out.contains(&format!(" {key}  {first}")), "{label} at {width}×{height}:\n{out}");
                }
            }
        }
    }

    /// An approval or a question that comes up goes first, and a key meant
    /// for one never answers the other.
    #[test]
    fn what_comes_up_over_a_confirmation_goes_first() {
        for (mut a, rx, says, _) in confirmations() {
            render(&a);
            ask(&a, 1, "Run this shell command?\nls");
            press(&mut a, KeyCode::Char('y'));
            assert!(a.confirm.is_some() && rx.try_recv().is_err(), "{says}: not even drawn yet");
            shows(&render(&a), &["Approval required"], &[" n  Cancel", " n  Not now"]);
            press_keys(&mut a, [KeyCode::Char('y'), KeyCode::Char('n'), KeyCode::Esc]);
            assert!(a.confirm.is_some() && rx.try_recv().is_err(), "{says}: meant for the confirmation");
            settle(&a);
            press(&mut a, KeyCode::Char('y'));
            assert!(a.confirm.is_some() && matches!(rx.try_recv(), Ok(Cmd::Answer(1, 'y'))), "{says}");
            // Answered: the confirmation is back, and the same key once more isn't for it.
            a.shared.lock().pending = None;
            press(&mut a, KeyCode::Char('y'));
            render(&a);
            press(&mut a, KeyCode::Char('y'));
            assert!(a.confirm.is_some() && rx.try_recv().is_err(), "{says}");
            // A question takes no key at first either: Esc would dismiss it.
            a.shared.lock().state = State::Question("Which one?".into());
            press_keys(&mut a, [KeyCode::Char('y'), KeyCode::Esc]);
            assert!(render(&a).contains("Which one?") && a.reply.value().is_empty() && rx.try_recv().is_err());
            a.question_from = None;
            press_keys(&mut a, [KeyCode::Char('y'), KeyCode::Enter]);
            assert!(a.confirm.is_some() && matches!(rx.try_recv(), Ok(Cmd::Reply(t, _)) if t == "y"), "{says}");
            a.shared.lock().state = State::Watching;
            settle_confirm(&a);
            press(&mut a, KeyCode::Char('n'));
            assert!(a.confirm.is_none() && rx.try_recv().is_err(), "{says}");
        }
        // Asked over an approval, quitting is on top of it; a newer one goes first again.
        let (mut a, rx) = app_with(Screen::Home);
        ask(&a, 1, "Run this shell command?\nls");
        render(&a);
        settle(&a);
        a.ask(Doubt::Quit(vec!["python3 -m http.server".into()]));
        assert!(render(&a).contains("Quit Cube?") && !render(&a).contains("Approval required"));
        press_keys(&mut a, [KeyCode::Char('n'), KeyCode::Char('n')]);
        assert!(a.confirm.is_none() && rx.try_recv().is_err(), "the second isn't a no to the approval");
        assert!(render(&a).contains("Approval required"));
        a.ask(Doubt::Quit(vec!["python3 -m http.server".into()]));
        ask(&a, 2, "Run this shell command?\nls");
        assert!(render(&a).contains("Approval required") && !render(&a).contains("Quit Cube?"));
    }

    #[test]
    fn the_session_list_opens_renames_and_deletes() {
        let (mut a, rx) = app_with(Screen::Home);
        let all = [("a", "Watch my mail", 0), ("b", "Tidy the desktop", 3), ("c", "", 0)].map(|(id, title, files)| listed(id, title, files));
        let open = |a: &mut App| a.screen = listing(all.to_vec());
        open(&mut a);
        shows(&render(&a), &["Sessions (3)", "12 KB  Watch my mail", "(untitled)", "In another Cube  Tidy the desktop"], &[]);
        // The first click selects, the next opens.
        tap(&mut a, "Tidy the desktop");
        assert!(rx.try_recv().is_err());
        tap(&mut a, "Tidy the desktop");
        assert!(matches!(rx.try_recv(), Ok(Cmd::Open(id, _)) if id == "b") && matches!(a.screen, Screen::Home));
        assert!(a.flash.as_ref().unwrap().0.starts_with("Moving it here"));
        // Typing searches; Enter opens what is left.
        open(&mut a);
        type_text(&mut a, "mail WATCH");
        assert!(render(&a).contains("Sessions (1 of 3)"));
        press_keys(&mut a, [KeyCode::Enter]);
        assert!(matches!(rx.try_recv(), Ok(Cmd::Open(id, _)) if id == "a"));
        // Deleting asks, and offers to keep files only where there are some.
        open(&mut a);
        press_keys(&mut a, [KeyCode::Delete]);
        shows(&render(&a), &["Delete the session?"], &["keep scratch files"]);
        press_keys(&mut a, [KeyCode::Char('k'), KeyCode::Delete, KeyCode::Esc, KeyCode::Down, KeyCode::Delete]);
        shows(&render(&a), &["Its scratch files are deleted too", " k  Delete, keep scratch files"], &[]);
        press_keys(&mut a, [KeyCode::Esc]);
        ctrl(&mut a, 'r');
        type_text(&mut a, "!");
        assert!(render(&a).contains("New title") && render(&a).contains("Tidy the desktop!"));
        press_keys(&mut a, [KeyCode::Esc, KeyCode::Esc]);
        assert!(matches!(a.screen, Screen::Home) && rx.try_recv().is_err());
    }

    /// Click where `text` is drawn.
    fn tap(a: &mut App, text: &str) {
        let at = spot(a, text);
        click(a, at);
    }

    /// In a phone-width window the footer keys wrap onto more rows, whole,
    /// and the ones on a later row still take a tap.
    #[test]
    fn footer_wraps_when_narrow() {
        let (mut a, _rx) = app_with(Screen::Home);
        let size = (40, 24);
        let rows: Vec<u16> = ["Enter send", "Ctrl+T talk", "Tab settings", "Ctrl+L new", "Ctrl+S sessions", "pause", "Ctrl+C quit"]
            .iter()
            .map(|key| spot_in(&a, key, size).1)
            .collect();
        assert!(rows.windows(2).all(|r| r[0] <= r[1]) && rows[0] < rows[6] && rows[6] == size.1 - 1, "{rows:?}");
        let at = spot_in(&a, "Tab settings", size);
        click(&mut a, at);
        assert!(matches!(a.screen, Screen::Settings { .. }));
        // Wide enough, they stay on one row.
        assert_eq!(spot(&a, "Esc back").1, spot(&a, "Tab help").1);
        assert_eq!(pack_keys(&[("Enter", "send", None), ("Tab", "settings", None)], 80), (3, vec![vec![(2, 0), (15, 1)]]));
        assert_eq!(pack_keys(&[("Enter", "send", None), ("Tab", "settings", None)], 20), (2, vec![vec![(2, 0)], vec![(2, 1)]]));
    }

    /// The message sits in the lowest box's bottom border, and it and the
    /// footer keys start in the column of the text in the box.
    #[test]
    fn a_message_sits_in_the_bottom_border() {
        let mut a = app(Screen::Home);
        a.input = Editor::new("typed here");
        a.flash = Some(("Copied".into(), Color::Green));
        assert_eq!(["typed here", "Copied", "Enter send"].map(|t| spot(&a, t)), [(INSET, 27), (INSET, 28), (INSET, 29)]);
        assert!(render(&a).contains("╰ Copied ─"));
        // Settings don't fill a tall window: it stays on their last box.
        a.screen = settings(Field::Notify);
        for size in [(110, 30), (110, 80), (40, 24)] {
            let (x, y) = spot_in(&a, "╰ Copied ─", size);
            assert!(x == 0 && y < size.1 - 1, "{size:?}: {y}");
        }
        // One too long is cut inside the corners.
        a.flash = Some(("long ".repeat(40), Color::Red));
        let out = render(&a);
        assert!(out.lines().any(|l| l.contains("╰ long") && l.contains("… ╯")), "{out}");
    }

    #[test]
    fn clicks() {
        let (mut a, rx) = app_with(Screen::Home);
        // A reply opens and closes; a short line of another kind does nothing.
        let at = spot(&a, "The guard accepted");
        click(&mut a, at);
        assert_eq!(a.expanded, Some(9));
        click(&mut a, at);
        assert_eq!(a.expanded, None);
        tap(&mut a, "Stopped desktop actions");
        assert_eq!(a.expanded, None);
        // Footer keys press; quit and ↑↓ don't take clicks.
        tap(&mut a, "pause  Ctrl+C");
        assert!(a.shared.lock().pause.is_on());
        tap(&mut a, "Ctrl+C quit");
        tap(&mut a, "Ctrl+R to execute immediately");
        assert!(matches!(rx.try_recv(), Ok(Cmd::Run(..))), "{:?}", rx.try_recv().map(|_| ()));
        while rx.try_recv().is_ok() {}
        tap(&mut a, "Ctrl+L new");
        assert!(matches!(rx.try_recv(), Ok(Cmd::New(_))));
        tap(&mut a, "settings");
        assert!(matches!(a.screen, Screen::Settings { sel: 0, .. }));
        // A setting: the first click chooses it, the next changes it.
        let cursor = FIELDS.iter().position(|&(f, _, _)| f == Field::Cursor).unwrap();
        let row = spot(&a, "Borrow cursor");
        click(&mut a, row);
        assert!(matches!(a.screen, Screen::Settings { sel, .. } if sel == cursor) && !a.cfg.allow_cursor);
        click(&mut a, row);
        assert!(a.cfg.allow_cursor && !a.cfg.human_cursor);
        click(&mut a, row);
        assert!(a.cfg.allow_cursor && a.cfg.human_cursor);
        assert!(sized(&a, 116, 60).contains("Human-like"));
        click(&mut a, row);
        assert!(!a.cfg.allow_cursor && !a.cfg.human_cursor, "goes around to Off");
        tap(&mut a, "Idle time");
        tap(&mut a, "‹ 1.5 s");
        assert_eq!(a.cfg.quiet_secs, 1.0);
        tap(&mut a, " ›");
        tap(&mut a, " ›");
        assert_eq!(a.cfg.quiet_secs, 2.0);
        while rx.try_recv().is_ok() {}
        // An approval takes clicks only on its buttons, after a moment.
        ask(&a, 7, "Run this shell command?\nls");
        let allow = spot(&a, " s  Allow all this");
        tap(&mut a, "Model");
        assert!(matches!(a.screen, Screen::Settings { sel, .. } if sel != 0), "covered rows ignore clicks");
        click(&mut a, allow);
        assert!(rx.try_recv().is_err(), "too soon after it appeared");
        settle(&a);
        click(&mut a, (allow.0 + 6, allow.1));
        assert!(matches!(rx.try_recv(), Ok(Cmd::Answer(7, 's'))));
        tap(&mut a, "Decline");
        assert!(matches!(rx.try_recv(), Ok(Cmd::Answer(7, 'n'))));
        a.shared.lock().pending = None;
        // Help: a click anywhere goes back.
        a.open_help(Some(0));
        tap(&mut a, "Getting started");
        assert!(matches!(a.screen, Screen::Settings { .. }));
    }

    /// Help taller than the window scrolls, by key and by wheel; any other
    /// key, or any key when it all fits, goes back.
    #[test]
    fn help_scrolls() {
        let mut a = app(Screen::Settings { sel: 0 });
        let at = |a: &App, height| sized(a, 110, height);
        let last = cube_core::os::SELECT_TEXT.split_whitespace().last().unwrap();
        press(&mut a, KeyCode::Tab);
        let start = at(&a, 19);
        shows(&start, &["Getting started", "lines 1–15 of ", "↑↓ scroll", "any other key back"], &["Click a message"]);
        press(&mut a, KeyCode::Up);
        assert_eq!(at(&a, 19), start, "already at the top");
        press(&mut a, KeyCode::Down);
        assert!(at(&a, 19).contains("lines 2–16 of "));
        let wheel = |a: &mut App, kind| a.mouse(MouseEvent { kind, column: 5, row: 5, modifiers: KeyModifiers::NONE });
        wheel(&mut a, MouseEventKind::ScrollDown);
        assert!(at(&a, 19).contains("lines 3–17 of "));
        press_keys(&mut a, [KeyCode::PageDown; 10]);
        let end = at(&a, 19);
        assert!(end.contains("Click a message") && end.contains(last) && !end.contains("What the model sees"), "{end}");
        press(&mut a, KeyCode::Up);
        assert_ne!(at(&a, 19), end, "one press up from the end moves at once");
        // Back to the settings, and it opens at the top again.
        press(&mut a, KeyCode::Enter);
        assert!(matches!(a.screen, Screen::Settings { sel: 0 }));
        press(&mut a, KeyCode::Tab);
        assert_eq!(at(&a, 19), start);
        // It all fits: the wheel does nothing, and ↓ is any key.
        let tall = at(&a, 80);
        assert!(tall.contains("What the model sees") && tall.contains(last) && !tall.contains("lines 1–") && tall.contains(" any key back"), "{tall}");
        wheel(&mut a, MouseEventKind::ScrollDown);
        assert!(matches!(a.screen, Screen::Help));
        press(&mut a, KeyCode::Down);
        assert!(matches!(a.screen, Screen::Settings { .. }));
    }

    fn sized(a: &App, width: u16, height: u16) -> String {
        let mut t = Terminal::new(TestBackend::new(width, height)).unwrap();
        t.draw(|f| a.draw(f)).unwrap();
        format!("{}", t.backend())
    }

    /// The wheel over where `text` is drawn at this size.
    fn wheel_over(a: &mut App, text: &str, (width, height): (u16, u16), kind: MouseEventKind) {
        let shown = sized(a, width, height);
        let row = shown.lines().position(|l| l.contains(text)).unwrap_or_else(|| panic!("{text:?} not on screen:\n{shown}"));
        a.mouse(MouseEvent { kind, column: 5, row: row as u16, modifiers: KeyModifiers::NONE });
    }

    /// In a short window the settings scroll with the selection, and the
    /// texts under them with PgUp and PgDn.
    #[test]
    fn settings_scroll_in_a_short_window() {
        let (w, h) = (116, 22);
        let mut a = app(Screen::Settings { sel: 0 });
        a.perms.capture_fix = None;
        a.log_path = "C:\\cube.log".into();
        let top = sized(&a, w, h);
        assert!(top.contains("Settings (lines 1–7 of 16)") && top.contains("▸ Model") && !top.contains("Borrow cursor"), "{top}");
        // Every setting is on screen once it is selected, with its value.
        for (_, label, _) in FIELDS {
            let out = sized(&a, w, h);
            assert!(out.contains(&format!("▸ {label}")), "{label}:\n{out}");
            press(&mut a, KeyCode::Down);
        }
        assert_eq!(sized(&a, w, h), top, "down from the last goes around");
        press(&mut a, KeyCode::Up);
        let end = sized(&a, w, h);
        assert!(end.contains("lines 10–16 of 16") && end.contains("▸ Check for updates") && !end.contains("Subagent"), "{end}");
        // Up moves the mark first, and the list only once it has to.
        press(&mut a, KeyCode::Up);
        assert!(sized(&a, w, h).contains("lines 10–16 of 16"));

        // PgDn goes on to the rest of the setup, PgUp back.
        assert!(end.contains("Setup (lines 1–4 of ") && !end.contains("cube.log"), "{end}");
        press_keys(&mut a, [KeyCode::PageDown; 4]);
        shows(&sized(&a, w, h), &["Log: C:\\cube.log", "▸ Save sessions"], &[]);
        press_keys(&mut a, [KeyCode::PageUp; 4]);
        assert!(sized(&a, w, h).contains("Setup (lines 1–4 of "));

        // A text longer than its box comes first; another setting's starts at its top.
        a.screen = Screen::Settings { sel: 1 };
        shows(&sized(&a, 34, 23), &["About this setting (lines 1–3"], &["Cube’s."]);
        press_keys(&mut a, [KeyCode::PageDown; 2]);
        shows(&sized(&a, 34, 23), &["Cube’s.", "Setup (lines 1–4 of "], &[]);
        press(&mut a, KeyCode::Up);
        assert!(sized(&a, 34, 23).contains("Choose where Cube"));
        // While a value is typed too, and the keys don't reach it.
        open_part(&mut a, Role::Cube, Part::ApiKey);
        press(&mut a, KeyCode::Enter);
        type_text(&mut a, "sk");
        let before = sized(&a, 34, 17);
        press(&mut a, KeyCode::PageDown);
        assert!(typing(&a) && sized(&a, 34, 17) != before, "{before}");
        press_keys(&mut a, [KeyCode::Esc, KeyCode::Esc]);
        a.screen = Screen::Settings { sel: 1 };

        // With the room, nothing scrolls and all of it shows.
        shows(&sized(&a, 80, 44), &["goes back to Cube", "cube.log"], &["(lines"]);
    }

    /// In a wide window the settings are two columns of groups, and a click
    /// lands on the one drawn. Setup is one line once nothing is missing.
    #[test]
    fn settings_take_two_columns_in_a_wide_window() {
        assert_eq!(COLUMNS.iter().flatten().map(|g| g.1).sum::<usize>(), FIELDS.len());
        let mut a = app(Screen::Settings { sel: 0 });
        a.perms = Perms { ax: true, screen: true, input: true, key: KeySource::Settings, capture_fix: None };
        let size = (142, 32);
        let out = sized(&a, size.0, size.1);
        for (heads, rows) in [(["Models and cost", "Looks and actions"], ["Model", "Capture scope"]), (["Safety", "App"], ["Tools", "Desktop notifications"])] {
            let at = out.lines().position(|l| heads.iter().all(|h| l.contains(h))).unwrap_or_else(|| panic!("{heads:?}:\n{out}"));
            assert!(rows.iter().all(|r| out.lines().nth(at + 1).unwrap().contains(r)), "{rows:?}:\n{out}");
        }
        assert!(out.contains("llama.cpp") && out.contains("Same as Cube’s"), "{out}");
        assert!(out.contains(&format!("{} Ready", cube_core::os::YES)) && !out.contains(cube_core::os::PERM_AX), "{out}");
        let at = spot_in(&a, "Safety", size);
        click(&mut a, at);
        assert!(matches!(a.screen, Screen::Settings { sel: 0, .. }), "headings ignore clicks");
        // Every setting is on screen, marked once chosen, and takes a click.
        for (i, (_, label, _)) in FIELDS.iter().enumerate() {
            a.screen = Screen::Settings { sel: (i + 1) % FIELDS.len() };
            let at = spot_in(&a, &format!("  {label} "), size);
            click(&mut a, (at.0 + 2, at.1));
            assert!(matches!(a.screen, Screen::Settings { sel, .. } if sel == i), "{label}");
            assert!(sized(&a, size.0, size.1).contains(&format!("▸ {label}")), "{label}");
        }
        assert!(!sized(&a, 100, 40).contains("Safety"), "one list in a narrow window");
        a.perms.input = false;
        assert!(sized(&a, size.0, size.1).contains(cube_core::os::PERM_INPUT));
    }

    /// The wheel moves what it is over, and a click lands on the row drawn.
    #[test]
    fn settings_take_the_mouse_when_scrolled() {
        let size = (116, 23);
        let (w, h) = size;
        let mut a = app(Screen::Settings { sel: 0 });
        let sel = |a: &App| match a.screen {
            Screen::Settings { sel, .. } => sel,
            _ => panic!("not in settings"),
        };
        wheel_over(&mut a, "Subagent model", size, MouseEventKind::ScrollUp);
        assert_eq!(sel(&a), 0, "the wheel stops at the ends");
        for _ in 0..20 {
            wheel_over(&mut a, "Settings (", size, MouseEventKind::ScrollDown);
        }
        assert_eq!(sel(&a), FIELDS.len() - 1);
        wheel_over(&mut a, "Setup (", size, MouseEventKind::ScrollDown);
        let out = sized(&a, w, h);
        assert!(out.contains("Setup (lines 2–") && sel(&a) == FIELDS.len() - 1, "{out}");
        // The first click chooses, the list stays put, the second changes.
        let row = out.lines().position(|l| l.contains("Look interval while you’re busy")).unwrap() as u16;
        click(&mut a, (5, row));
        assert!(FIELDS[sel(&a)].0 == Field::BusyLook);
        assert!(sized(&a, w, h).lines().nth(row as usize).unwrap().contains("▸ Look interval while you’re busy"));
        let before = Field::BusyLook.value(&a.cfg);
        click(&mut a, (5, row));
        assert_ne!(Field::BusyLook.value(&a.cfg), before);
        // Where it all fits the wheel changes nothing.
        let before = sized(&a, 116, 50);
        wheel_over(&mut a, "Subagent model", (116, 50), MouseEventKind::ScrollDown);
        assert_eq!(sized(&a, 116, 50), before);
    }

    /// Request options take rows from the list, then scroll like it.
    #[test]
    fn request_options_scroll_in_a_short_window() {
        let mut a = app(settings(Field::Model(Role::Cube)));
        a.cfg.set_endpoint(Role::Cube, OPENROUTER);
        let list = sized(&a, 116, 23);
        press(&mut a, KeyCode::Enter);
        shows(&sized(&a, 116, 23), &["▸ Endpoint", "Extra fields", "Sends (chat/completions)"], &[]);
        press(&mut a, KeyCode::Esc);
        assert_eq!(sized(&a, 116, 23), list, "the list comes back as it was");
        let mut cfg = a.cfg.clone();
        cfg.set_options(Role::Cube, Options { tool_choice: ToolChoice::Auto, temperature: Some(0.5), top_p: Some(0.9), reasoning: Some("high".into()), ..Default::default() });
        a.commit(cfg);
        press(&mut a, KeyCode::Enter);
        for part in Part::all() {
            let (label, out) = (part.label(), sized(&a, 60, 16));
            assert!(out.contains(&format!("▸ {label}")) && out.contains("Model (lines "), "{label}:\n{out}");
            press(&mut a, KeyCode::Down);
        }
        assert!(!sized(&a, 60, 16).contains(r#""high"}}"#));
        press_keys(&mut a, [KeyCode::PageDown; 10]);
        let end = sized(&a, 60, 16);
        assert!(end.contains(r#""high"}}"#) && end.contains("▸ Endpoint"), "{end}");
        // A long value wraps, and the row with the cursor stays on screen.
        press_keys(&mut a, [KeyCode::Up, KeyCode::Enter]);
        type_text(&mut a, &format!("{{\"note\":\"{}the end", "word ".repeat(60)));
        assert!(sized(&a, 60, 16).contains("the end"));
        press(&mut a, KeyCode::Home);
        shows(&sized(&a, 60, 16), &["{\"note\""], &["the end"]);
    }

    /// Its levels step, warn about what they undo, and only a real change is saved.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn shell_access_steps_levels_and_warns() {
        let (mut a, rx) = app_with(settings(Field::Access));
        assert!(render(&a).contains("Shell access") && render(&a).contains("All set to Ask"));
        press(&mut a, KeyCode::Enter);
        assert!(render(&a).contains("Desktop and services"), "{}", render(&a));
        assert!(sized(&a, 60, 24).contains("Cube asks before a command can"));
        a.panel.as_mut().unwrap().sel = Privilege::Desktop as usize;
        press(&mut a, KeyCode::Right);
        assert_eq!(a.cfg.shell_access.get(Privilege::Desktop), Level::Allow);
        assert!(matches!(rx.try_recv(), Ok(Cmd::Config(c)) if c.shell_access.get(Privilege::Desktop) == Level::Allow));
        assert!(render(&a).contains("outside the sandbox"), "{}", render(&a));
        press(&mut a, KeyCode::Delete);
        assert_eq!(a.cfg.shell_access.get(Privilege::Desktop), Level::Ask);
        a.panel.as_mut().unwrap().sel = Privilege::ALL.len() + 2;
        press(&mut a, KeyCode::Enter);
        enter(&mut a, "github.com, a.org");
        assert_eq!(a.cfg.shell_also.hosts, ["github.com", "a.org"]);
        press(&mut a, KeyCode::Esc);
        assert!(a.panel.is_none() && render(&a).contains("▸ Shell access"));
    }

    /// What can't be limited says so and has no choice: whether each command
    /// asks is one of its own.
    #[cfg(windows)]
    #[test]
    fn shell_access_says_what_is_not_limited() {
        let (mut a, rx) = app_with(settings(Field::Access));
        assert!(render(&a).contains("All set to Ask"), "{}", render(&a));
        press(&mut a, KeyCode::Enter);
        let open = sized(&a, 60, 24);
        assert!(open.contains("▸ Run commands") && open.contains("‹ Ask ›") && open.contains("asks before each command"), "{open}");
        assert!(open.matches("Not limited on Windows").count() == 2 && open.contains("Writable paths") && !open.contains("Allowed hosts"), "{open}");
        press(&mut a, KeyCode::Right);
        assert!(matches!(rx.try_recv(), Ok(Cmd::Config(c)) if !c.ask_commands));
        assert!(sized(&a, 60, 24).contains("without asking"));
        press(&mut a, KeyCode::Delete);
        assert!(a.cfg.ask_commands && rx.try_recv().is_ok());

        let at = |row| access_rows().iter().position(|r| *r == row).unwrap();
        a.panel.as_mut().unwrap().sel = at(AccessRow::Level(Privilege::Network));
        press_keys(&mut a, [KeyCode::Right, KeyCode::Enter, KeyCode::Delete]);
        assert!(rx.try_recv().is_err() && sized(&a, 60, 24).contains("internet"), "there is nothing to choose");
        a.panel.as_mut().unwrap().sel = at(AccessRow::Level(Privilege::Read));
        press(&mut a, KeyCode::Right);
        assert!(matches!(rx.try_recv(), Ok(Cmd::Config(c)) if c.shell_access.get(Privilege::Read) == Level::Allow));
        assert!(sized(&a, 60, 30).contains("delete any file"), "{}", sized(&a, 60, 30));
        a.panel.as_mut().unwrap().sel = at(AccessRow::List(0));
        press(&mut a, KeyCode::Enter);
        enter(&mut a, "D:\\data, ~\\x");
        assert_eq!(a.cfg.shell_also.write, ["D:\\data", "~\\x"]);
        press(&mut a, KeyCode::Esc);
        assert!(render(&a).contains("Allow 1, ") || render(&a).contains("Ask 3, Allow 1"), "{}", render(&a));
    }

    #[test]
    fn security_panel_lists_rules_and_saves_only_changed_actions() {
        let (mut a, rx) = app_with(settings(Field::Security));
        assert!(render(&a).contains(&format!("{} rules, all Redact", BUILTIN.len())));
        press(&mut a, KeyCode::Enter);
        let open = render(&a);
        assert!(open.contains("Security rules") && open.contains("‹ Redact ›"));
        let mut rest = open.as_str();
        for b in &BUILTIN {
            rest = rest.split_once(b.name).unwrap().1;
        }
        assert!(rest.contains("+ Add a rule"));
        let first = &BUILTIN[0];
        assert!(open.contains(first.pattern) && open.contains(first.until));
        press(&mut a, KeyCode::Right);
        assert_eq!(a.cfg.security[first.id], Action::Hold);
        assert!(matches!(rx.try_recv(), Ok(Cmd::Config(c)) if c.security[first.id] == Action::Hold));
        assert!(render(&a).contains("‹ Hold ›"));
        press(&mut a, KeyCode::Left);
        assert!(a.cfg.security.is_empty());
        press(&mut a, KeyCode::Left);
        assert_eq!(a.cfg.security[first.id], Action::Off);
        press(&mut a, KeyCode::Left);
        assert_eq!(a.cfg.security[first.id], Action::Stop);
        press(&mut a, KeyCode::Right);
        tap(&mut a, BUILTIN[1].name);
        assert_eq!(a.cfg.security.len(), 1);
        tap(&mut a, BUILTIN[1].name);
        assert_eq!(a.cfg.security[BUILTIN[1].id], Action::Hold);
        assert_eq!(Field::Security.value(&a.cfg), format!("Redact {}, Hold 1, Off 1", BUILTIN.len() - 2));
        press(&mut a, KeyCode::Delete);
        assert!(!a.cfg.security.contains_key(BUILTIN[1].id));
        assert_eq!(a.cfg.security[first.id], Action::Off);
        press(&mut a, KeyCode::Esc);
        assert!(a.panel.is_none() && render(&a).contains("▸ Security"));
    }

    #[test]
    fn security_add_and_edit_commit_only_after_until() {
        let (mut a, rx) = app_with(settings(Field::Security));
        press_keys(&mut a, [KeyCode::Char(' '), KeyCode::Up]);
        wheel_over(&mut a, "▸ + Add a rule", (60, 16), MouseEventKind::ScrollDown);
        assert!(sized(&a, 60, 16).contains("▸ + Add a rule"));
        assert!(render(&a).contains("Rust regular expression"));
        press(&mut a, KeyCode::Enter);
        enter(&mut a, "Notes");
        a.paste("(?i)begin  notes\n");
        press(&mut a, KeyCode::Enter);
        a.paste("end notes");
        assert!(a.cfg.security_rules.is_empty() && rx.try_recv().is_err());
        press(&mut a, KeyCode::Enter);
        let rule = Rule { name: "Notes".into(), pattern: "(?i)begin  notes".into(), until: "end notes".into(), action: Action::Redact };
        assert_eq!(a.cfg.security_rules, [rule]);
        assert!(matches!(rx.try_recv(), Ok(Cmd::Config(c)) if c.security_rules == a.cfg.security_rules));
        shows(&render(&a), &["▸ Notes", "Pattern: (?i)begin  notes", "Until: end notes"], &[]);
        press(&mut a, KeyCode::Right);
        let saved = a.cfg.clone();
        press(&mut a, KeyCode::Enter);
        enter(&mut a, " draft");
        enter(&mut a, " draft");
        press_keys(&mut a, [KeyCode::Esc]);
        assert!(a.cfg == saved);
        tap(&mut a, "▸ Notes");
        type_text(&mut a, " revised");
        press_keys(&mut a, [KeyCode::Enter; 3]);
        assert_eq!(a.cfg.security_rules.len(), 1);
        assert_eq!(a.cfg.security_rules[0].name, "Notes revised");
        assert_eq!(a.cfg.security_rules[0].action, Action::Hold);
    }

    #[test]
    fn security_refuses_bad_patterns_and_accepts_an_empty_name_and_until() {
        let mut a = app(settings(Field::Security));
        press_keys(&mut a, [KeyCode::Enter, KeyCode::Up, KeyCode::Enter, KeyCode::Enter]);
        enter(&mut a, "(");
        shows(&render(&a), &["▸ Pattern", "Unclosed group"], &[]);
        enter(&mut a, "notes)");
        enter(&mut a, "x*");
        shows(&render(&a), &["▸ Until", "It matches empty text"], &[]);
        assert!(a.cfg.security_rules.is_empty());
        ctrl(&mut a, 'u');
        press(&mut a, KeyCode::Enter);
        assert_eq!(a.cfg.security_rules, [Rule { name: "(notes)".into(), pattern: "(notes)".into(), ..Rule::default() }]);
    }

    #[test]
    fn deleting_a_security_rule_asks_about_that_one() {
        let mut a = app(settings(Field::Security));
        for name in ["One", "Two"] {
            a.cfg.security_rules.push(Rule { name: name.into(), pattern: name.into(), ..Rule::default() });
        }
        press(&mut a, KeyCode::Enter);
        tap(&mut a, "One   ");
        press(&mut a, KeyCode::Delete);
        assert!(render(&a).contains("Delete this security rule?"));
        press_keys(&mut a, [KeyCode::Delete, KeyCode::Char('n')]);
        tap(&mut a, "Two   ");
        press(&mut a, KeyCode::Delete);
        assert_eq!(a.cfg.security_rules.len(), 2);
        press(&mut a, KeyCode::Char('y'));
        assert_eq!(a.cfg.security_rules.len(), 1);
        assert_eq!(a.cfg.security_rules[0].name, "One");
        assert!(render(&a).contains("▸ + Add a rule"));
        // One of Cube's own only goes back to what it was.
        tap(&mut a, BUILTIN[0].name);
        press(&mut a, KeyCode::Delete);
        assert!(a.confirm.is_none());
    }

    /// Tools open from their row; each turns on and off, the last one stays.
    #[test]
    fn tools_panel_turns_each_tool_on_and_off() {
        let (mut a, rx) = app_with(settings(Field::Tools));
        shows(&sized(&a, 116, 30), &["computer, ask, idle"], &["Shell commands"]);
        press(&mut a, KeyCode::Enter);
        shows(&sized(&a, 116, 30), &["▸ computer   ‹ On ›", "shell      Off", "See and control apps"], &[]);
        // Agents, the last row, then shell above it: on.
        press(&mut a, KeyCode::Up);
        assert!(sized(&a, 116, 30).contains("▸ agents     ‹ Off ›"));
        press_keys(&mut a, [KeyCode::Up, KeyCode::Right]);
        assert!(a.cfg.tool_on(cube_core::tools::NAME));
        assert!(matches!(rx.try_recv(), Ok(Cmd::Config(c)) if c.tool_on(cube_core::tools::NAME)));
        shows(&sized(&a, 116, 30), &["▸ shell      ‹ On ›"], &["All, "]);
        // Idle by a click: select, then toggle.
        tap(&mut a, "idle   ");
        assert!(a.cfg.tool_on("idle"));
        tap(&mut a, "idle   ");
        assert!(!a.cfg.tool_on("idle"));
        // All off but one: that one stays.
        for name in ["computer", "ask"] {
            a.panel = Some(Panel { sel: TOOLS.iter().position(|t| t.0 == name).unwrap(), ..Panel::new(PanelOf::Tools) });
            press(&mut a, KeyCode::Enter);
        }
        assert_eq!(a.cfg.tools_on(), [cube_core::tools::NAME]);
        a.panel.as_mut().unwrap().sel = TOOLS.iter().position(|t| t.0 == cube_core::tools::NAME).unwrap();
        press(&mut a, KeyCode::Enter);
        assert_eq!(a.cfg.tools_on(), [cube_core::tools::NAME], "the last tool stays on");
        assert!(a.flash.as_ref().is_some_and(|f| f.0.contains("at least one tool")));
        press(&mut a, KeyCode::Esc);
        assert!(a.panel.is_none() && sized(&a, 116, 30).contains("▸ Tools"));
        assert!(sized(&a, 116, 30).contains(" shell"), "the row lists what's on");
    }

    /// What the model thinks shows as it comes, its newest rows only. Opened, it
    /// is there in full, and stays open once it is an entry like the others.
    #[test]
    fn reasoning_shows_as_it_comes() {
        let mut a = app(Screen::Home);
        let before = render(&a);
        let think = |a: &App, text: &str| a.shared.lock().thinking.add(text);
        think(&a, "First, the **guard**.");
        assert!(render(&a).contains("thought First, the **guard**."));
        for i in 1..=9 {
            think(&a, &format!("\n\nIdea {i}."));
        }
        shows(&render(&a), &["thought Idea 6.", "Idea 9."], &["Idea 5."]);
        // What comes meanwhile goes above it, and isn't opened in its place.
        press(&mut a, KeyCode::Up);
        log(&a, Kind::User, "hurry up");
        let open = sized(&a, 110, 50);
        assert!(open.contains("First, the guard.") && open.contains("Idea 5."), "{open}");
        assert!(open.find("hurry up") < open.find("First, the guard."), "{open}");
        assert!(!a.tend_thought(), "it still comes");
        ctrl(&mut a, 'o');
        let copied = a.copy.take().unwrap();
        assert!(copied.starts_with("First, the **guard**.") && copied.ends_with("Idea 9."));
        // The call ended.
        let done = |a: &App| {
            let mut s = a.shared.lock();
            let e = s.thinking.entry().unwrap().clone();
            s.thinking = Default::default();
            s.push_log(e);
            s.push_log(ambient::Entry::new("14:30:02", Kind::Tell, "Done."));
        };
        done(&a);
        assert!(a.tend_thought() && !a.tend_thought());
        assert_eq!(a.expanded, Some(a.shared.lock().log_end() - 2));
        assert!(sized(&a, 110, 50).contains("Idea 5."));
        press_keys(&mut a, [KeyCode::Down, KeyCode::Down]);
        let closed = sized(&a, 110, 50);
        assert!(closed.contains("thought First, the guard. Idea 1.") && a.expanded.is_none(), "{closed}");
        // Scrolled up, it moves nothing.
        press(&mut a, KeyCode::PageUp);
        let here = render(&a);
        think(&a, "One\ntwo\nthree");
        // The thought has the time it is now, which may be 14:… too.
        let rows = |out: &str| out.lines().filter(|l| l.contains(" 14:") && !l.contains(" thought ")).map(String::from).collect::<Vec<_>>();
        assert_eq!(rows(&render(&a)), rows(&here));
        assert!(!before.contains("thought"));
    }

    /// The activity log scrolls to its oldest entry and stays there as new
    /// ones come; a reply taller than it can be read to its end.
    #[test]
    fn the_activity_log_scrolls() {
        let size = (110, 20);
        let (w, h) = size;
        let mut a = app(Screen::Home);
        let newest = sized(&a, w, h);
        assert!(newest.contains("The guard accepted") && !newest.contains("Resumed via Esc"), "{newest}");
        go(&mut a, (w, h), &[KeyCode::PageUp; 10]);
        shows(&sized(&a, w, h), &["Resumed via Esc", "newer below"], &["The guard accepted"]);
        log(&a, Kind::Info, "something new");
        shows(&sized(&a, w, h), &["Resumed via Esc"], &["something new"]);
        // Down to the end by the wheel, and it follows new entries again.
        for _ in 0..20 {
            wheel_over(&mut a, "Activity", size, MouseEventKind::ScrollDown);
        }
        assert!(sized(&a, w, h).contains("something new"));
        log(&a, Kind::Info, "newer still");
        assert!(sized(&a, w, h).contains("newer still"));

        // A long reply shows its end as it comes. Selected, it shows from
        // its start, then the rest.
        let reply = words(200);
        log(&a, Kind::Tell, &reply);
        shows(&sized(&a, w, h), &["word200"], &["word1 "]);
        press(&mut a, KeyCode::Up);
        shows(&sized(&a, w, h), &["word1 ", "PgDn for the rest"], &["word200"]);
        go(&mut a, (w, h), &[KeyCode::PageDown; 10]);
        shows(&sized(&a, w, h), &["word200"], &["word1 ", "for the rest"]);
        press(&mut a, KeyCode::Down);
        assert!(a.expanded.is_none() && sized(&a, w, h).contains("word200"), "it stays in full, at its end");
        // Scrolled up past its end, ↑ selects it where it shows.
        go(&mut a, (w, h), &[KeyCode::PageUp]);
        shows(&sized(&a, w, h), &["PgDn for the rest"], &["word200"]);
        press(&mut a, KeyCode::Up);
        assert_eq!(a.expanded, Some(a.shared.lock().log_end() - 1));
        // In a narrower window it takes more rows, and still ends at the end.
        press(&mut a, KeyCode::Down);
        assert!(sized(&a, 60, h).contains("word200") && sized(&a, w, h).contains("word200"));

        // Opened and closed by a click, the log stays where you scrolled.
        for _ in 0..40 {
            if !sized(&a, w, h).contains("The guard accepted") || sized(&a, w, h).contains("word1 ") {
                wheel_over(&mut a, "Activity", size, MouseEventKind::ScrollUp);
            }
        }
        let here = sized(&a, w, h);
        let row = here.lines().position(|l| l.contains("next time pick the funniest")).unwrap() as u16;
        click(&mut a, (30, row));
        assert!(sized(&a, w, h).contains("next time pick the funniest"));
        click(&mut a, (30, row));
        assert_eq!(sized(&a, w, h), here);
        // ↑ opens from what is on screen, not from the newest.
        press(&mut a, KeyCode::Up);
        assert_eq!(a.expanded, Some(9), "the guard’s answer");
    }

    /// At its end, the log follows new entries even while one is open.
    #[test]
    fn the_log_follows_with_an_entry_open() {
        let size = (110, 20);
        let (w, h) = size;
        let follows = |a: &App| {
            for i in 0..30 {
                log(a, Kind::Info, &format!("later {i}."));
                shows(&sized(a, w, h), &[&format!("later {i}.")], &[]);
            }
            assert!(a.expanded.is_some(), "it stays open");
        };
        // Opened at the end, by key or by click.
        for by_click in [false, true] {
            let mut a = app(Screen::Home);
            log(&a, Kind::Tell, &words(30));
            let before = sized(&a, w, h);
            if by_click {
                click(&mut a, (30, before.lines().position(|l| l.contains("word1 ")).unwrap() as u16));
            } else {
                press(&mut a, KeyCode::Up);
            }
            assert!(sized(&a, w, h).contains("word30"));
            follows(&a);
        }
        // Too tall to fit, it stays at its start until you scroll to the end.
        let mut a = app(Screen::Home);
        log(&a, Kind::Tell, &words(200));
        sized(&a, w, h);
        press(&mut a, KeyCode::Up);
        sized(&a, w, h);
        log(&a, Kind::Info, "while you read");
        shows(&sized(&a, w, h), &["word1 "], &["while you read"]);
        for _ in 0..20 {
            wheel_over(&mut a, "Activity", size, MouseEventKind::ScrollDown);
        }
        follows(&a);
    }

    /// A question longer than its box scrolls while you answer.
    #[test]
    fn a_long_question_scrolls() {
        let mut a = app(Screen::Home);
        let q = |n: usize| State::Question((1..=n).map(|i| format!("Line {i}.")).collect::<Vec<_>>().join("\n"));
        a.shared.lock().state = q(40);
        shows(&sized(&a, 80, 16), &["Cube asks (lines 1–", "Line 1."], &["Line 40."]);
        press_keys(&mut a, [KeyCode::PageDown; 10]);
        type_text(&mut a, "yes");
        shows(&sized(&a, 80, 16), &["Line 40.", "yes"], &[]);
        wheel_over(&mut a, "Line 40.", (80, 16), MouseEventKind::ScrollUp);
        assert!(!sized(&a, 80, 16).contains("Line 40."));
        // The next question starts at its top.
        a.shared.lock().state = q(41);
        assert!(sized(&a, 80, 16).contains("Line 1."));
    }

    /// Long values in the Now panel never push the last ones out.
    #[test]
    fn now_panel_keeps_every_row() {
        let a = app(Screen::Home);
        a.shared.lock().wake = Some(("14:30:00".into(), "see whether the download finished. ".repeat(6) + "That is all."));
        shows(&sized(&a, 80, 40), &["That is all.", "Session"], &[]);
        let short = sized(&a, 60, 20);
        assert!(short.contains("Session") && short.contains("…") && short.contains("The guard accepted"), "{short}");
        // Too short even for one row each: the wheel over it scrolls, and
        // your message says it is cut. (The footer takes two rows here.)
        let size = (60, 16);
        let mut a = a;
        shows(&sized(&a, size.0, size.1), &["Now (lines 1–2 of 3)", "appears, pi…", "The guard accepted"], &[]);
        wheel_over(&mut a, "State", size, MouseEventKind::ScrollDown);
        shows(&sized(&a, size.0, size.1), &["Session", "The guard accepted"], &[]);
    }

    /// Any size draws, and the selected row is on screen whenever its list is.
    #[test]
    fn every_size_draws() {
        use KeyCode::{Down, Enter, PageDown, PageUp, Up};
        // A thread for each height: this is the slowest test here.
        let draws = |height: u16| {
            for width in [1, 12, 30, 116] {
                let draw = |a: &App| sized(a, width, height);
                let go = |a: &mut App, codes: &[KeyCode]| go(a, (width, height), codes);
                for sel in [0, 6, FIELDS.len() - 1] {
                    let mut a = app(Screen::Settings { sel });
                    for code in [PageDown, Down, PageUp, Up] {
                        let out = draw(&a);
                        assert!(width < 30 || height < 8 || out.contains('▸'), "{width}×{height}:\n{out}");
                        press(&mut a, code);
                    }
                    a.panel = Some(Panel { sel: sel.min(Part::all().len() - 1), ..Panel::new(PanelOf::Model(Role::Cube)) });
                    go(&mut a, &[PageDown]);
                }
                let mut a = app(Screen::Home);
                go(&mut a, &[PageUp, Up, PageUp, Up, PageDown, Down]);
                a.input = Editor::new("/");
                go(&mut a, &[Down; COMMANDS.len()]);
                let said = std::mem::take(&mut a.shared.lock().said);
                a.input = Editor::new("/cd ");
                go(&mut a, &[Down; 3]);
                a.input = Editor::new("read @");
                go(&mut a, &[Down; 3]);
                a.shared.lock().said = said;
                with_points(&mut a);
                a.shared.lock().rewind_points[1].texts[0] = "a long message ".repeat(40);
                a.open_rewind();
                go(&mut a, &[Down, Up]);
                with_agents(&mut a);
                a.shared.lock().agents[1].task = "a long task ".repeat(60);
                a.screen = Screen::Home;
                draw(&a);
                a.open_agents();
                go(&mut a, &[Down, Up, Enter, PageDown, Down]);
                a.shared.lock().state = State::Question("Which file? ".repeat(30));
                go(&mut a, &[PageDown]);
                draw(&app(Screen::Help));
            }
        };
        std::thread::scope(|s| [1, 4, 7, 8, 10, 13, 16, 20, 23, 30].map(|height| s.spawn(move || draws(height))).map(|t| t.join().unwrap()));
    }

    #[test]
    fn wraps_words() {
        assert_eq!(wrap("pick the kindest option", 10), ["pick the", "kindest", "option"]);
        assert_eq!(wrap("a abcdefghijkl b", 5), ["a", "abcde", "fghij", "kl b"]);
        assert_eq!(wrap("ab 😅😆😅", 4), ["ab", "😅😆", "😅"]);
        assert_eq!(wrap("a 👩‍👩‍👧👩‍👩‍👧 b", 2), ["a", "👩‍👩‍👧", "👩‍👩‍👧", "b"], "one emoji is never split");
        assert_eq!(wrap("日本", 1), ["日", "本"], "wider than a row");
        assert_eq!(wrap("", 5), [""]);
    }

    /// What you type wraps in its box, with the cursor always in it.
    #[test]
    fn editor_wraps_and_keeps_the_cursor() {
        let rows = |e: &Editor, width| {
            let (lines, at) = e.wrapped(width);
            (lines.iter().map(|l| l.to_string()).collect::<Vec<_>>(), at)
        };
        // The last space of the row with the cursor is the cursor.
        assert_eq!(rows(&Editor::new(""), 10), (vec![" ".into()], 0));
        assert_eq!(rows(&Editor::new("pick the kindest one"), 10), (vec!["pick the ".into(), "kindest ".into(), "one ".into()], 2));
        assert_eq!(rows(&Editor::new("a abcdefghijkl b"), 6).0, ["a ", "abcde", "fghij", "kl b "]);
        assert_eq!(rows(&Editor::new("ab 日本語"), 6).0, ["ab ", "日本", "語 "]);
        // Nothing is lost, every row fits, and each place the cursor can be
        // is drawn, once, over the character it is on.
        for text in ["The brown fox jumps over hte lazy dog......................The brown", "two  spaces   three ", "    ", "ab 日本語 😅😆😅 x"] {
            for width in 3..30 {
                let mut e = Editor::new(text);
                for at in 0..=e.text.len() {
                    e.at = at;
                    let (lines, row) = e.wrapped(width);
                    let all: String = lines.iter().map(|l| l.to_string()).collect();
                    assert_eq!(all.strip_suffix(if at == e.text.len() { " " } else { "" }), Some(text), "width {width}, cursor {at}");
                    assert!(lines.iter().all(|l| l.width() <= width), "width {width}, cursor {at}: {lines:?}");
                    let cursor = |l: &Line| l.spans.iter().filter(|s| s.style.add_modifier.contains(Modifier::REVERSED)).map(|s| s.content.to_string()).collect::<String>();
                    let under = e.text.get(at).copied().unwrap_or(' ').to_string();
                    assert!(lines.iter().enumerate().all(|(n, l)| cursor(l) == if n == row { under.as_str() } else { "" }), "width {width}, cursor {at}: {lines:?}");
                }
            }
        }
    }

    /// A message longer than the box is wide shows in full; one longer than
    /// the box can grow scrolls with the cursor, and nothing else is pushed out.
    #[test]
    fn a_long_message_shows_while_you_type_it() {
        let mut a = app(Screen::Home);
        let at = |a: &App, height| sized(a, 110, height);
        let short = at(&a, 30);
        type_text(&mut a, &format!("The brown fox jumps{}The end", " over the lazy dog".repeat(8)));
        shows(&at(&a, 30), &["The brown fox", "The end", "╭ Ctrl+R to execute immediately ─", "Session", "The guard accepted your offer."], &[]);
        a.input = Editor::new(&words(200));
        for height in [30, 24, 20] {
            a.input.at = a.input.text.len();
            shows(&at(&a, height), &["word200", "immediately (lines ", "Session", "kindest option", "The guard accepted your offer."], &["word1 "]);
            press(&mut a, KeyCode::Home);
            shows(&at(&a, height), &["word1 ", "immediately (lines 1–"], &["word200"]);
        }
        // Once it's gone the box is one row again.
        a.input = Editor::default();
        assert_eq!(at(&a, 30), short);

        // The same for an answer.
        a.shared.lock().state = State::Question("Which file?".into());
        a.reply = Editor::new(&"notes ".repeat(40));
        type_text(&mut a, "the end");
        for height in [30, 12] {
            shows(&at(&a, height), &["Which file?", "Your answer", "the end"], &[]);
        }
    }

    /// A field on one row scrolls with the cursor and marks what it hides.
    #[test]
    fn a_one_row_field_scrolls_with_the_cursor() {
        let row = |text: &str, at, width| Editor { at, ..Editor::new(text) }.scrolled(width).to_string();
        assert_eq!(row("abcdefghi", 9, 10), "abcdefghi ", "it fits, cursor included");
        assert_eq!(row("abcdefghij", 10, 10), "…defghij ");
        assert_eq!(row("abcdefghij", 0, 10), "abcdefgh…");
        assert_eq!(row("abcdefghijklmno", 9, 10), "…cdefghij…");
        for text in ["https://example.com/v1/chat/completions", "ab 日本語 😅😆😅 x"] {
            for width in 4..50 {
                let mut e = Editor::new(text);
                for at in 0..=e.text.len() {
                    e.at = at;
                    let line = e.scrolled(width);
                    assert!(line.width() <= width, "width {width}, cursor {at}: {line:?}");
                    let cursor: Vec<_> = line.spans.iter().filter(|s| s.style.add_modifier.contains(Modifier::REVERSED)).map(|s| s.content.to_string()).collect();
                    assert_eq!(cursor, [e.text.get(at).copied().unwrap_or(' ').to_string()], "width {width}, cursor {at}");
                    let all = line.to_string();
                    let seen = all.trim_start_matches('…').trim_end_matches('…');
                    assert!(format!("{text} ").contains(seen), "width {width}, cursor {at}: {all:?}");
                }
            }
        }
    }

    /// Long settings keep the end you type at on screen, and their arrows.
    #[test]
    fn long_settings_show_where_you_type() {
        let url = format!("https://llm.example.com/{}/v1", "team/".repeat(20));
        let mut a = at_part(Role::Cube, Part::Endpoint);
        a.panel.as_mut().unwrap().edit = Some(Editor::new(&url));
        shows(&render(&a), &["team//v1 "], &[]);
        // Not being edited: both arrows take clicks, wherever the value ends.
        a.panel.as_mut().unwrap().edit = None;
        a.cfg.set_endpoint(Role::Cube, &url);
        let (x, y) = spot(&a, "v1 ›");
        click(&mut a, (x + 3, y));
        assert_eq!(a.cfg.endpoint(), PRESETS[0].url);
        tap(&mut a, "‹ llama.cpp");
        assert_eq!(a.cfg.endpoint(), url);
        // A key stays hidden, and so does a filter's start once it's long.
        open_part(&mut a, Role::Cube, Part::ApiKey);
        a.panel.as_mut().unwrap().edit = Some(Editor::new(&"secret".repeat(20)));
        shows(&render(&a), &["••••"], &["secret"]);
        open_part(&mut a, Role::Cube, Part::Model);
        a.picker = Some(Picker { filter: Editor::new(&format!("{}the-end", "model-".repeat(20))), sel: None, role: Role::Cube });
        assert!(render(&a).contains("model-the-end "));
    }

    /// Your newest message, longer than its panel, says that it is cut.
    #[test]
    fn a_long_sent_message_marks_its_cut() {
        let a = app(Screen::Home);
        let long = words(200);
        let drawn = |a: &App| {
            let Told { title, rows, .. } = told(&a.shared.lock(), 106, TOLD_ROWS);
            assert!(rows.len() <= 6 && rows.iter().all(|r| r.line.width() <= 106), "{rows:?}");
            (title, rows.iter().map(|r| r.line.to_string()).collect::<Vec<_>>())
        };
        a.shared.lock().said.push(("14:03:00".into(), long));
        let (title, rows) = drawn(&a);
        assert!(title == "Your messages (1 earlier)" && rows.len() == 6, "{title} {rows:?}");
        assert!(rows[0].starts_with("14:03:00 word1 ") && rows[5].ends_with('…'), "{rows:?}");
        a.shared.lock().unread = 1;
        let (_, rows) = drawn(&a);
        assert!(rows.len() == 6 && rows[5].ends_with("… (queued for the next look)"), "{rows:?}");
        // Six rows exactly are shown in full.
        a.shared.lock().unread = 0;
        a.shared.lock().said.last_mut().unwrap().1 = ["x"; 6].map(|c| c.repeat(97)).join(" ");
        let (_, rows) = drawn(&a);
        assert!(rows.len() == 6 && !rows[5].contains('…'), "{rows:?}");
    }

    /// A click opens a long message in place, and another closes it.
    #[test]
    fn a_long_sent_message_opens_and_closes() {
        let mut a = app(Screen::Home);
        let short = render(&a);
        tap(&mut a, "In my game, when");
        assert_eq!(render(&a), short, "one that fits has nothing to open");
        let long = words(120);
        a.shared.lock().said.push(("14:03:00".into(), long));
        let closed = render(&a);
        assert!(closed.contains("…") && !closed.contains("word120"), "{closed}");
        tap(&mut a, "14:03:00");
        let open = render(&a);
        assert!(open.contains("word1 ") && open.contains("word120") && open.contains("Session") && open.contains("The guard accepted your offer."), "{open}");
        tap(&mut a, "word120");
        assert_eq!(render(&a), closed);
        tap(&mut a, "14:03:00");
        // What you type keeps its rows; the open message gives way.
        a.input = Editor::new(&"typing ".repeat(80));
        for height in [30, 24, 20] {
            shows(&sized(&a, 110, height), &["word1 ", "typing", "The guard accepted your offer."], &[]);
        }
        a.input = Editor::default();
        // It stays open once read, and a newer message starts closed.
        a.shared.lock().unread = 1;
        shows(&render(&a), &["word120 (queued for the next"], &[]);
        let newer = "more ".repeat(150);
        a.shared.lock().sent.push(("14:04:00".into(), newer));
        shows(&render(&a), &["… (queued for the next look)"], &["word1 "]);
    }

    #[test]
    fn editor_keys() {
        let mut e = Editor::new("pick the kind one");
        let mut key = |c, m| {
            e.key(KeyEvent::new(c, m));
            e.value()
        };
        assert_eq!(key(KeyCode::Char('w'), KeyModifiers::CONTROL), "pick the kind ");
        key(KeyCode::Home, KeyModifiers::NONE);
        assert_eq!(key(KeyCode::Char('>'), KeyModifiers::NONE), ">pick the kind ");
        key(KeyCode::Char('e'), KeyModifiers::CONTROL);
        assert_eq!(key(KeyCode::Char('u'), KeyModifiers::CONTROL), "");
    }

    #[test]
    fn editor_word_and_kill_keys() {
        let (ctrl, alt, none) = (KeyModifiers::CONTROL, KeyModifiers::ALT, KeyModifiers::NONE);
        let mut e = Editor::new("open https://example.com/a-b now");
        let mut key = |c, m| {
            e.key(KeyEvent::new(c, m));
            (e.value(), e.at)
        };
        // Ctrl+Backspace (most terminals send ^H), Alt+Backspace: a word, stopping at punctuation.
        assert_eq!(key(KeyCode::Char('h'), ctrl).0, "open https://example.com/a-b ");
        assert_eq!(key(KeyCode::Backspace, alt).0, "open https://example.com/a-");
        assert_eq!(key(KeyCode::Backspace, ctrl).0, "open https://example.com/");
        // ^W stops only at spaces.
        assert_eq!(key(KeyCode::Char('w'), ctrl).0, "open ");
        // ^Y puts back what ^W took.
        assert_eq!(key(KeyCode::Char('y'), ctrl).0, "open https://example.com/");
        // Words by arrows with Ctrl or Alt, and Alt+B/F.
        assert_eq!(key(KeyCode::Left, ctrl).1, 21);
        assert_eq!(key(KeyCode::Char('b'), alt).1, 13);
        assert_eq!(key(KeyCode::Right, alt).1, 20);
        assert_eq!(key(KeyCode::Char('f'), alt).1, 24);
        assert_eq!(key(KeyCode::Char('a'), ctrl).1, 0);
        // Alt+D and Ctrl+Delete take the next word; ^D and Delete a character.
        assert_eq!(key(KeyCode::Char('d'), alt).0, " https://example.com/");
        assert_eq!(key(KeyCode::Delete, ctrl).0, "://example.com/");
        assert_eq!(key(KeyCode::Char('d'), ctrl).0, "//example.com/");
        // ^K to the end; ^B ^F by character.
        assert_eq!(key(KeyCode::Char('f'), ctrl).1, 1);
        assert_eq!(key(KeyCode::Char('k'), ctrl).0, "/");
        assert_eq!(key(KeyCode::Char('b'), ctrl).1, 0);
        // A letter held with Alt is a command, not text; shifted letters are text.
        assert_eq!(key(KeyCode::Char('x'), alt).0, "/");
        assert_eq!(key(KeyCode::Char('X'), KeyModifiers::SHIFT).0, "X/");
        assert_eq!(key(KeyCode::Char('y'), none).0, "Xy/");
    }

    #[test]
    fn editor_undo_and_paste() {
        let ctrl = KeyModifiers::CONTROL;
        let mut e = Editor::new("hi");
        for c in " there".chars() {
            e.key(KeyEvent::from(KeyCode::Char(c)));
        }
        e.key(KeyEvent::new(KeyCode::Char('u'), ctrl));
        assert_eq!(e.value(), "");
        // ^Z undoes the cut, then the run of typing as one step; ^_ too.
        e.key(KeyEvent::new(KeyCode::Char('z'), ctrl));
        assert_eq!((e.value().as_str(), e.at), ("hi there", 8));
        e.key(KeyEvent::new(KeyCode::Char('7'), ctrl));
        assert_eq!(e.value(), "hi");
        e.key(KeyEvent::new(KeyCode::Char('z'), ctrl));
        assert_eq!(e.value(), "hi");
        // A paste stays on one line, without its final line break.
        e.key(KeyEvent::from(KeyCode::Home));
        e.paste("one\r\ntwo\tthree\n");
        assert_eq!((e.value().as_str(), e.at), ("one two threehi", 13));
        e.key(KeyEvent::new(KeyCode::Char('z'), ctrl));
        assert_eq!(e.value(), "hi");
    }

    #[test]
    fn an_image_goes_where_you_write() {
        let image = || Ok(Some(platform::screen::Frame::picture(4, 2, vec![9; 32])));
        let (mut a, rx) = app_with(Screen::Home);
        assert!(a.takes_images());
        type_text(&mut a, "like");
        a.paste_image(image(), true);
        a.paste_image(image(), true);
        assert_eq!(a.input.value(), "like [Image 1] [Image 2] ");
        // The marker goes whole, and its image isn't sent.
        press_keys(&mut a, [KeyCode::Backspace, KeyCode::Backspace]);
        assert_eq!(a.input.value(), "like [Image 1] ");
        press(&mut a, KeyCode::Enter);
        let Ok(Cmd::Say(text, _, late)) = rx.try_recv() else { panic!("sent") };
        assert_eq!((text.as_str(), late.len(), a.cube.next_image()), ("like [Image 1]", 0, 2), "it is in the session already");
        assert!(a.pasted.is_empty());
        // Its number isn't given again.
        a.paste_image(image(), true);
        assert_eq!(a.input.value(), "[Image 2] ");
        a.paste_image(Ok(None), false);
        assert!(a.flash.is_none());
        a.paste_image(Ok(None), true);
        assert!(a.flash.take().unwrap().0.contains("No image"));
        a.paste_image(Err("no".into()), false);
        assert!(a.flash.is_some());
        // A file dropped on the terminal, with its path.
        let file = std::env::temp_dir().join(format!("cube-drop-{}.png", std::process::id()));
        std::fs::write(&file, include_bytes!("../../cube-frame/src/pixel.png")).unwrap();
        let path = file.display().to_string();
        a.input = Editor::default();
        a.pasted.clear();
        assert!(a.paste_files(&path) && !a.paste_files(&format!("look at {path}")));
        assert_eq!((a.input.value(), a.pasted.len()), (format!("[Image 2] {path} "), 1));
        std::fs::write(&file, "broken").unwrap();
        assert!(a.paste_files(&path) && a.pasted.len() == 1);
        assert!(a.flash.take().unwrap().0.contains("Couldn’t attach"));
        std::fs::remove_file(&file).unwrap();
        // Into the answer to a question, on any screen; else not in settings.
        a.screen = settings(Field::Model(Role::Cube));
        assert!(!a.takes_images());
        a.shared.lock().state = State::Question("Which one?".into());
        assert!(a.takes_images());
        a.paste_image(image(), true);
        press(&mut a, KeyCode::Enter);
        let Ok(Cmd::Reply(text, images)) = rx.try_recv() else { panic!("answered") };
        assert_eq!((text.as_str(), images.len()), ("[Image 3]", 0));
        assert_eq!(a.pasted.len(), 1, "the draft keeps its own");
    }

    #[test]
    fn paste_goes_to_the_field_taking_keys() {
        let mut a = app(Screen::Home);
        a.paste("look at\nthis");
        assert_eq!(a.input.value(), "look at this");
        press(&mut a, KeyCode::Tab);
        a.paste("ignored");
        assert_eq!(a.input.value(), "look at this");
    }

    #[test]
    fn a_pasted_secret_is_hidden_and_can_be_shown_again() {
        // Unlike any in the other tests: what is hidden is so for all of them.
        let key = |c: char| format!("ghp_{}", format!("{c}7Rk2Vx9Lq4Tz").repeat(3));
        let (mut a, rx) = app_with(Screen::Home);
        let undo = KeyEvent::new(KeyCode::Char('z'), KeyModifiers::CONTROL);
        type_text(&mut a, "deploy with ");
        a.paste(&key('b'));
        assert!(a.input.value().starts_with("deploy with $") && a.input.value().contains("CUBE_SECRET_GITHUB_TOKEN_"));
        shows(&render(&a), &["GitHub token", "Ctrl+Z"], &["ghp_"]);
        press(&mut a, KeyCode::Enter);
        assert!(matches!(rx.try_recv(), Ok(Cmd::Say(t, ..)) if t.contains("CUBE_SECRET_") && !t.contains("ghp_")));

        // Typed, it is hidden as it is sent.
        type_text(&mut a, &key('c'));
        press(&mut a, KeyCode::Enter);
        assert!(matches!(rx.try_recv(), Ok(Cmd::Say(t, ..)) if t.contains("CUBE_SECRET_") && !t.contains("ghp_")));
        shows(&render(&a), &["Cube asks you before a command uses it"], &["ghp_"]);

        // Undo shows it, and then it is sent as it is.
        a.paste(&key('d'));
        a.key(undo);
        assert_eq!(a.input.value(), key('d'));
        press(&mut a, KeyCode::Enter);
        assert!(matches!(rx.try_recv(), Ok(Cmd::Say(t, ..)) if t == key('d')));
        // Undone with the paste, it is a secret still.
        a.paste(&key('e'));
        a.key(undo);
        a.key(undo);
        assert!(a.input.value().is_empty());
        a.paste(&key('e'));
        assert!(a.input.value().contains("CUBE_SECRET_"));

        // What was there already says what it is.
        a.input = Editor::default();
        type_text(&mut a, "password: ");
        a.paste("xk4vq9");
        assert!(a.input.value().contains("CUBE_SECRET_PASSWORD_"), "{}", a.input.value());
    }

    fn press(a: &mut App, code: KeyCode) {
        a.key(KeyEvent::from(code));
    }

    /// A newer release never takes the screen or the keys from you: the main
    /// screen mentions it, and `/update` opens it.
    #[test]
    fn an_update_waits_to_be_asked_for() {
        let mut a = app(Screen::Home);
        enter(&mut a, "/update");
        assert!(matches!(a.screen, Screen::Home) && a.flash.as_ref().is_some_and(|f| f.0.contains("cube update --check")), "none found");
        a.input = Editor::default();
        a.offer = offer("- Faster looks\r", Install::Asked);
        assert!(!a.tend_offer() && matches!(a.screen, Screen::Home) && a.confirm.is_none());
        assert!(render(&a).contains("Type /update to install v9.0.0") && sized(&a, 40, 24).contains("/update"));
        type_text(&mut a, "yes, now");
        assert!(!a.tend_offer() && a.input.value() == "yes, now" && matches!(a.offer.as_ref().unwrap().state, Install::Asked), "it takes no key");
        a.input = Editor::default();
        let open = |a: &mut App| {
            enter(a, "/update");
            assert!(matches!(a.screen, Screen::Update) && a.confirm.is_some() && a.input.value().is_empty());
        };
        open(&mut a);
        shows(&sized(&a, 100, 30), &["to v9.0.0?", "Cube will restart.", "• Faster looks", " y  Update and restart", " n  Not now"], &[]);
        settle_confirm(&a);
        press(&mut a, KeyCode::Enter);
        assert!(a.confirm.is_some(), "Enter doesn't confirm");
        press(&mut a, KeyCode::Char('n'));
        assert!(matches!(a.screen, Screen::Home) && matches!(a.offer.as_ref().unwrap().state, Install::Asked));
        assert!(!a.tend_offer() && render(&a).contains("Type /update to install"), "it can still be installed");
        // Esc at once, and a click on its button, are no too.
        open(&mut a);
        press(&mut a, KeyCode::Esc);
        assert!(matches!(a.screen, Screen::Home));
        open(&mut a);
        settle_confirm(&a);
        tap(&mut a, "Not now");
        assert!(matches!(a.screen, Screen::Home));
        // An install that failed says why and can be tried again.
        let (tx, rx) = mpsc::channel();
        tx.send(Err("permission denied".into())).unwrap();
        open(&mut a);
        a.confirm = None;
        a.offer.as_mut().unwrap().state = Install::Running(rx);
        assert!(render(&a).contains("Updating Cube to v9.0.0"));
        press_keys(&mut a, [KeyCode::Char('y'), KeyCode::Esc, KeyCode::Enter]);
        assert!(matches!(a.screen, Screen::Update) && a.tend_offer());
        shows(&sized(&a, 100, 30), &["Update failed", "permission denied", " y  Try again"], &[]);
        // Quitting takes its place, and gives it back.
        a.ask(Doubt::Quit(vec!["python3 -m http.server".into()]));
        press(&mut a, KeyCode::Char('n'));
        assert!(render(&a).contains(" y  Try again"));
    }

    /// Long release notes scroll under the choices, which stay on screen.
    #[test]
    fn update_choices_stay_over_long_notes() {
        let mut a = app(Screen::Home);
        let notes: String = (1..=60).map(|i| format!("- change {i}.\n")).collect();
        a.offer = offer(&notes, Install::Asked);
        assert!(a.open_update());
        shows(&sized(&a, 60, 20), &[" y  Update and restart", "change 1."], &["change 60."]);
        go(&mut a, (60, 20), &[KeyCode::PageDown; 20]);
        shows(&sized(&a, 60, 20), &[" y  Update and restart", " n  Not now", "change 60."], &[]);
        shows(&sized(&a, 40, 12), &[" y  Update and restart", " n  Not now"], &[]);
    }

    /// An update restarts Cube once nothing waits for your answer. What
    /// commands left running is asked about first, and Esc or Ctrl+C there
    /// doesn't restart.
    #[test]
    fn restarts_after_an_update() {
        let updated = || {
            let mut a = app(Screen::Update);
            let (tx, rx) = mpsc::channel();
            tx.send(Ok(PathBuf::from("cube"))).unwrap();
            a.offer = offer("", Install::Running(rx));
            a
        };
        let mut a = updated();
        a.shared.lock().state = State::Question("Which one?".into());
        assert!(!a.tend_offer() && a.restart.is_none(), "not over a question");
        a.shared.lock().state = State::Watching;
        assert!(a.tend_offer() && a.restart.is_some() && a.confirm.is_none());

        let asking = || {
            let mut a = updated();
            a.tend_offer();
            a.ask_unasked(Doubt::Quit(vec!["python3 -m http.server".into()]));
            a
        };
        let mut a = asking();
        shows(&sized(&a, 100, 30), &["Restart Cube to finish updating?", " y  Stop them and restart", " n  Not now"], &[]);
        assert!(a.key(KeyEvent::from(KeyCode::Char('y'))) && a.confirm.is_some(), "it came up by itself");
        settle_confirm(&a);
        assert!(!a.key(KeyEvent::from(KeyCode::Char('y'))) && a.restart.is_some());
        let mut a = asking();
        press(&mut a, KeyCode::Esc);
        assert!(a.restart.is_none() && a.confirm.is_none() && matches!(a.screen, Screen::Home));
        assert!(render(&a).contains("Updated. Restart Cube to finish."));
        let mut a = asking();
        assert!(!a.key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)) && a.restart.is_none(), "Ctrl+C quits");
    }

    /// Press keys, drawing before each and at the end.
    fn go(a: &mut App, (width, height): (u16, u16), codes: &[KeyCode]) {
        for &code in codes {
            sized(a, width, height);
            press(a, code);
        }
        sized(a, width, height);
    }

    /// An entry as a command that changed `files` makes it: path, what was
    /// done, lines, text and what is left out of it.
    fn log_edit(a: &App, line: &str, files: serde_json::Value) {
        let diff = serde_json::from_value(serde_json::json!({ "files": files })).unwrap();
        a.shared.lock().push_log(ambient::Entry { diff: Some(Arc::new(diff)), ..ambient::Entry::new("14:30:00", Kind::Edit, line) });
    }

    /// The color of the first cell of the row that has `text`.
    fn color_of(a: &App, text: &str) -> Color {
        let mut t = Terminal::new(TestBackend::new(110, 30)).unwrap();
        t.draw(|f| a.draw(f)).unwrap();
        let (x, y) = spot(a, text);
        t.backend().buffer().cell((x, y)).unwrap().fg
    }

    #[test]
    fn an_edits_entry_opens_to_its_diff() {
        let mut a = app(Screen::Home);
        log_edit(&a, "changed src/a.rs +2 −1", serde_json::json!([{"path": "/p/src/a.rs", "what": "changed", "lines": [2, 1], "text": "@@ -1,2 +1,3 @@\n same\n-old line\n+new line\n+\tindented\n", "cut": 7}]));
        shows(&render(&a), &["edits", "changed src/a.rs +2 −1"], &["old line"]);
        press(&mut a, KeyCode::Up);
        shows(&render(&a), &["@@ -1,2 +1,3 @@", " same", "-old line", "+new line", "+    indented", "… 7 more changed lines"], &["/p/src/a.rs"]);
        assert_eq!((color_of(&a, "-old line"), color_of(&a, "+new line"), color_of(&a, "@@ -1")), (Color::Red, Color::Green, Color::DarkGray));
        ctrl(&mut a, 'o');
        assert_eq!(a.copy.take().unwrap(), "changed src/a.rs +2 −1\n/p/src/a.rs  +2 −1\n@@ -1,2 +1,3 @@\n same\n-old line\n+new line\n+\tindented\n… 7 more changed lines\n");
        // Several are named, and one without a text says why.
        log_edit(&a, "changed 2 in src/", serde_json::json!([{"path": "/p/b.rs", "what": "created", "lines": [1, 0], "text": "@@ -0,0 +1,1 @@\n+b\n"}, {"path": "/p/c.png", "what": "changed", "why": "binary"}]));
        press(&mut a, KeyCode::Down);
        shows(&render(&a), &["/p/b.rs  +1  created", "/p/c.png  binary"], &["old line"]);
        // Every entry is open in an agent's log, so a long diff is cut there.
        let long: String = (0..90).map(|i| format!("+{i}\n")).collect();
        let entry = |text: &str| ambient::Entry { diff: Some(Arc::new(serde_json::from_value(serde_json::json!({"files": [{"path": "/p/a", "what": "changed", "text": text}]})).unwrap())), ..ambient::Entry::new("", Kind::Edit, "changed a") };
        let rows = agent_entry(entry(&long), 80);
        assert!(rows.len() == 42 && rows[41].line.to_string().contains("50 more lines. /diff shows them."), "{}", rows.len());
    }

    #[test]
    fn diff_shows_what_changed_in_the_session() {
        let mut a = app(Screen::Home);
        type_text(&mut a, "/diff");
        press(&mut a, KeyCode::Enter);
        assert!(matches!(a.screen, Screen::Home) && a.flash.as_ref().unwrap().0.contains("hasn’t changed any"));
        let edit = |path: &str, text: &str, before: &str, after: &str| serde_json::json!([{"path": path, "what": "changed", "lines": [1, 1], "text": text, "before": before, "after": after}]);
        log_edit(&a, "changed a", edit("/p/a.rs", "-one\n+two\n", "1", "2"));
        log_edit(&a, "changed back", edit("/p/back.rs", "-x\n+y\n", "1", "2"));
        log_edit(&a, "changed back", edit("/p/back.rs", "-y\n+x\n", "2", "1"));
        a.open_diff();
        shows(&render(&a), &["Changes in this session (1 file, +1 −1)", "/p/a.rs  +1 −1  changed  14:30:00", "-one", "+two", "Esc back"], &["back.rs"]);
        // It goes on while you look, also with a second change of a file.
        log_edit(&a, "changed a", edit("/p/a.rs", &(0..60).map(|i| format!("+line {i}\n")).collect::<String>(), "2", "3"));
        shows(&render(&a), &["/p/a.rs  +2 −2  changed  2 changes", "+line 3", "lines 1–"], &["+line 59"]);
        press(&mut a, KeyCode::End);
        shows(&render(&a), &["+line 59"], &["-one"]);
        press(&mut a, KeyCode::Up);
        press(&mut a, KeyCode::Esc);
        assert!(matches!(a.screen, Screen::Home));
        // All that changed was put back.
        let mut a = app(Screen::Home);
        log_edit(&a, "changed back", edit("/p/back.rs", "", "1", "2"));
        log_edit(&a, "changed back", edit("/p/back.rs", "", "2", "1"));
        assert!(!a.open_diff() && a.flash.as_ref().unwrap().0.contains("put back"));
    }

    #[test]
    fn an_approval_shows_the_change_in_color() {
        let a = app(Screen::Home);
        ask(&a, 7, "Agent a: Change this file?\nRead and change files: ~/notes.txt\nModel’s reason: to tidy\n\n+1 −1\n@@ -1,1 +1,1 @@\n-old\n+new\n");
        shows(&render(&a), &["Approval required", "Change this file?", "-old", "+new"], &[]);
        assert_eq!((color_of(&a, "-old"), color_of(&a, "+new"), color_of(&a, "+1 −1")), (Color::Red, Color::Green, Color::Reset));
        ask(&a, 8, "Run this shell command?\nx\n\ny\n-old\n");
        assert_eq!(color_of(&a, "-old"), Color::Reset);
    }

    fn log(a: &App, kind: Kind, text: &str) {
        a.shared.lock().push_log(ambient::Entry::new("14:30:00", kind, text));
    }

    fn words(n: usize) -> String {
        (1..=n).map(|i| format!("word{i}")).collect::<Vec<_>>().join(" ")
    }

    fn offer(notes: &str, state: Install) -> Option<Offer> {
        Some(Offer { release: Arc::new(Release::sample("v9.0.0", notes)), state })
    }

    fn listed(id: &str, title: &str, files: usize) -> sessions::Listed {
        sessions::Listed { id: id.into(), title: title.into(), used: 1_766_664_000_000, bytes: 12_345, files, held: id == "b" }
    }

    fn listing(all: Vec<sessions::Listed>) -> Screen {
        Screen::Sessions(SessionPicker { filter: Editor::default(), sel: 0, rename: None, list: Arc::new(Mutex::new(Some(all))) })
    }

    /// Type it and press Enter.
    fn enter(a: &mut App, text: &str) {
        type_text(a, text);
        press(a, KeyCode::Enter);
    }

    /// The same with an empty message box, all at once.
    fn run(a: &mut App, text: &str) {
        a.input = Editor::new(text);
        press(a, KeyCode::Enter);
    }

    /// A request for your approval comes up.
    fn ask(a: &App, id: u64, question: &str) {
        a.shared.lock().pending = Some(Approval { id, scope: ambient::ApprovalScope::ShellCommand, question: question.into(), agent: None });
    }

    /// As if it had been in view for long enough.
    fn settle(a: &App) {
        a.approval.borrow_mut().as_mut().unwrap().at -= CLICK_GUARD;
    }

    fn type_text(a: &mut App, text: &str) {
        text.chars().for_each(|c| press(a, KeyCode::Char(c)));
    }

    /// Stepping through providers only shows them: the engine hears of the
    /// one chosen once you leave the row, and never of those passed on the way.
    #[test]
    fn passing_a_provider_does_not_switch_to_it() {
        let (mut a, rx) = app_with(Screen::Home);
        open_part(&mut a, Role::Cube, Part::Endpoint);
        a.cfg.endpoint = PRESETS[0].url.into();
        let added = ["http://a:9000/v1", "http://b:9000/v1"];
        a.cfg.added_endpoints = added.map(String::from).to_vec();
        for _ in 0..2 {
            press(&mut a, KeyCode::Right);
            a.settle();
        }
        assert_eq!(a.cfg.endpoint, added[1]);
        assert!(rx.try_recv().is_err(), "nothing sent while on the row");
        press(&mut a, KeyCode::Down);
        a.settle();
        assert!(matches!(rx.try_recv(), Ok(Cmd::Config(c)) if c.endpoint == added[1]));
        assert!(rx.try_recv().is_err(), "once");
        // Closing the panel from the row sends it too.
        press_keys(&mut a, [KeyCode::Up, KeyCode::Left, KeyCode::Esc]);
        a.settle();
        assert!(matches!(rx.try_recv(), Ok(Cmd::Config(c)) if c.endpoint == added[0]));
    }

    #[test]
    fn endpoint_steps_through_presets_and_takes_any_url() {
        use cube_llm::route::KNOWN;
        let mut a = at_part(Role::Cube, Part::Endpoint);
        a.cfg.endpoint = PRESETS[0].url.into();
        assert!(render(&a).contains("‹ llama.cpp (http://localhost:8080/v1) ›"));
        press_keys(&mut a, [KeyCode::Enter, KeyCode::Char('u')]);
        ctrl(&mut a, 'u');
        enter(&mut a, "http://gpu-box:9000/v1/");
        assert_eq!(a.cfg.endpoint, "http://gpu-box:9000/v1/");
        if std::env::var_os("CUBE_MODEL").is_none() {
            assert!(a.flash.as_ref().is_some_and(|f| f.0.contains("Choose a model")), "no usual model");
        }
        assert!(render(&a).contains("‹ http://gpu-box:9000/v1/ ›"));
        // What you typed stays among the providers, after them.
        press(&mut a, KeyCode::Right);
        assert_eq!(a.cfg.endpoint, PRESETS[0].url);
        press(&mut a, KeyCode::Left);
        assert_eq!(a.cfg.endpoint, "http://gpu-box:9000/v1/");
        press(&mut a, KeyCode::Left);
        assert_eq!(a.cfg.endpoint, PRESETS[PRESETS.len() - 1].url);
        // Del on a provider does nothing.
        press_keys(&mut a, [KeyCode::Delete, KeyCode::Delete]);
        assert!(a.flash.as_ref().is_some_and(|f| f.0.contains("can’t be deleted")));
        assert_eq!((a.cfg.endpoint.as_str(), a.cfg.added_endpoints.len()), (PRESETS[PRESETS.len() - 1].url, 1));
        // Del deletes only the selected URL you added.
        press(&mut a, KeyCode::Enter);
        ctrl(&mut a, 'u');
        enter(&mut a, "http://other:8000/v1");
        assert_eq!(a.cfg.added_endpoints, ["http://gpu-box:9000/v1/", "http://other:8000/v1"]);
        // It asks, and only y does it.
        press_keys(&mut a, [KeyCode::Delete, KeyCode::Char('r'), KeyCode::Delete]);
        assert!(render(&a).contains("Delete this endpoint?"));
        assert_eq!(a.cfg.added_endpoints.len(), 2);
        press(&mut a, KeyCode::Char('y'));
        assert_eq!(a.cfg.added_endpoints, ["http://gpu-box:9000/v1/"]);
        assert_eq!(a.cfg.endpoint, "http://gpu-box:9000/v1/");
        // A provider that isn't offered has its usual model once typed.
        press(&mut a, KeyCode::Enter);
        ctrl(&mut a, 'u');
        enter(&mut a, KNOWN[0].url);
        assert_eq!(a.cfg.endpoint, KNOWN[0].url);
        if std::env::var_os("CUBE_MODEL").is_none() {
            assert_eq!(a.cfg.model(), KNOWN[0].model);
        }
    }

    #[test]
    fn api_key_is_typed_hidden_and_shown_by_its_end() {
        let mut a = at_part(Role::Cube, Part::ApiKey);
        press(&mut a, KeyCode::Enter);
        type_text(&mut a, "sk-secret-1234");
        shows(&render(&a), &["••••••••••••••"], &["secret"]);
        press(&mut a, KeyCode::Enter);
        assert_eq!(a.cfg.api_key().0, "sk-secret-1234");
        // This machine's capture grant must not decide what fits on screen
        // (a test binary never has KWin's grant, and its hint takes two rows).
        a.perms.capture_fix = None;
        let shown = render(&a);
        assert!(shown.contains("Saved (••••1234)") && !shown.contains("secret") && a.perms.key == KeySource::Settings, "{shown}");
        assert_eq!(a.flash.as_ref().map(|f| f.0.as_str()), Some("API key saved"), "a new key isn't a new endpoint");
    }

    #[test]
    fn model_picker_filters_the_endpoints_list() {
        let mut a = at_part(Role::Cube, Part::Model);
        list(&a, Role::Cube, &["anthropic/claude-haiku-5.5", "anthropic/claude-sonnet-5.5", "google/gemini-3-flash", "openai/gpt-5.2"]);
        press(&mut a, KeyCode::Enter);
        shows(&render(&a), &["Models (4) ", &format!("{} anthropic/claude-haiku-5.5", cube_core::os::YES), "Esc cancel"], &[]);
        type_text(&mut a, "son 5.5");
        assert!(render(&a).contains("Models (1 of 4)"));
        press(&mut a, KeyCode::Enter);
        assert_eq!(a.cfg.model(), "anthropic/claude-sonnet-5.5");
        assert!(a.picker.is_none());
        // Nothing matches: what you typed is the model. Esc keeps the old one.
        press(&mut a, KeyCode::Enter);
        type_text(&mut a, "my/finetune");
        assert!(render(&a).contains("No match. Press Enter to use “my/finetune”"));
        press(&mut a, KeyCode::Enter);
        assert_eq!(a.cfg.model(), "my/finetune");
        press_keys(&mut a, [KeyCode::Enter, KeyCode::Down, KeyCode::Esc]);
        assert_eq!(a.cfg.model(), "my/finetune");
        // A click on a model chooses it.
        press(&mut a, KeyCode::Enter);
        tap(&mut a, "google/gemini-3-flash");
        assert_eq!(a.cfg.model(), "google/gemini-3-flash");
        // A list that couldn't be fetched says why.
        a.models.lock().unwrap().state = Models::Failed("http://x/v1/models answered HTTP 404".into());
        a.picker = Some(Picker { filter: Editor::default(), sel: None, role: Role::Cube });
        assert!(render(&a).contains("couldn’t list them") && render(&a).contains("HTTP 404"));
    }

    #[test]
    fn request_options_open_under_the_model() {
        let mut a = at_part(Role::Cube, Part::Opt(Opt::Temperature));
        a.cfg.set_endpoint(Role::Cube, OPENROUTER);
        a.cfg.set_key(Role::Cube, "k");
        let tall = |a: &App| sized(a, 110, 44);
        let open = tall(&a);
        assert!(open.contains("‹ Provider default ›") && open.contains("Sends (chat/completions): {}"), "{open}");
        // ←→ steps.
        press(&mut a, KeyCode::Right);
        assert_eq!(a.cfg.options().temperature, Some(0.0));
        assert!(tall(&a).contains(r#"Sends (chat/completions): {"temperature":0.0}"#), "{}", tall(&a));
        // Typed values, and a bad one is said and kept for fixing.
        press_keys(&mut a, [KeyCode::Down, KeyCode::Enter]);
        enter(&mut a, "x");
        assert!(a.flash.as_ref().is_some_and(|f| f.0.contains("isn’t a number")) && typing(&a));
        press(&mut a, KeyCode::Backspace);
        enter(&mut a, "0.9");
        assert_eq!(a.cfg.options().top_p, Some(0.9));
        assert!(open.contains("Soft context limit"), "{open}");
        press_keys(&mut a, [KeyCode::Down, KeyCode::Down, KeyCode::Right]);
        assert!(a.cfg.options().context.is_some());
        press(&mut a, KeyCode::Left);
        assert_eq!(a.cfg.options().context, None);
        press(&mut a, KeyCode::Enter);
        enter(&mut a, "1");
        assert!(a.flash.is_some() && typing(&a), "too small");
        press(&mut a, KeyCode::Backspace);
        enter(&mut a, "40k");
        assert_eq!(a.cfg.options().context, Some(40_000));
        // Tool choice: Enter steps too.
        assert!(open.lines().any(|line| line.contains("Tool choice") && line.contains("Provider default")), "{open}");
        press_keys(&mut a, [KeyCode::Down; 2]);
        press_keys(&mut a, [KeyCode::Enter; 2]);
        assert_eq!(a.cfg.options().tool_choice, ToolChoice::Forced);
        let shown = tall(&a);
        for choice in TOOL_CHOICES {
            assert_eq!(shown.contains(tool_choice_help(choice)), choice == ToolChoice::Forced, "{shown}");
        }
        // Keep reasoning: Enter switches it off and back on.
        press_keys(&mut a, [KeyCode::Down, KeyCode::Enter]);
        assert!(a.cfg.options().drop_reasoning && tall(&a).contains("‹ Off ›"));
        press(&mut a, KeyCode::Enter);
        assert!(!a.cfg.options().drop_reasoning);
        // Extra fields: a JSON object, and never the conversation's own.
        press_keys(&mut a, [KeyCode::Down, KeyCode::Enter]);
        enter(&mut a, r#"{"model":"x"}"#);
        assert!(a.flash.as_ref().is_some_and(|f| f.0.contains("“model”")));
        press_keys(&mut a, [KeyCode::Esc, KeyCode::Enter]);
        enter(&mut a, r#"{"parallel_tool_calls":false}"#);
        shows(&tall(&a), &[r#"{"tool_choice":"required","temperature":0.0,"top_p":0.9,"parallel_tool_calls":false}"#], &[]);
        // Del takes it back out; the row sums up what you set.
        press_keys(&mut a, [KeyCode::Delete, KeyCode::Esc]);
        assert!(a.panel.is_none());
        assert!(model_line(&a.cfg, Role::Cube).contains(" at https://openrouter.ai/api/v1 (temperature 0, Top P 0.9, tool choice required, "));
        // Another model has its own.
        let mut cfg = a.cfg.clone();
        cfg.set_model(Role::Cube, "openai/gpt-5.2");
        a.commit(cfg);
        assert!(a.cfg.options().is_default());
    }

    #[test]
    fn max_output_tokens_steps_through_each_choice_once() {
        for protocol in [Protocol::OpenAi, Protocol::Anthropic] {
            for dir in [-1, 1] {
                let mut o = Options::default();
                let mut shown = vec![];
                loop {
                    shown.push(Opt::MaxTokens.value(&o, protocol));
                    Opt::MaxTokens.adjust(&mut o, protocol, dir);
                    if o.is_default() {
                        break;
                    }
                }
                let distinct: std::collections::HashSet<_> = shown.iter().collect();
                assert_eq!(distinct.len(), shown.len(), "{shown:?}");
            }
        }
        let mut o = Options::default();
        Opt::MaxTokens.set_text(&mut o, Protocol::OpenAi, "20k").unwrap();
        assert_eq!(o.max_tokens, Some(20_000));
        assert!(Opt::MaxTokens.set_text(&mut o, Protocol::OpenAi, "lots").is_err());
    }

    #[test]
    fn reasoning_effort_offers_what_the_protocol_takes() {
        for (protocol, most) in [(Protocol::OpenAi, "xhigh"), (Protocol::Anthropic, "max")] {
            let mut o = Options::default();
            for level in efforts(protocol) {
                Opt::Reasoning.adjust(&mut o, protocol, 1);
                assert_eq!(Opt::Reasoning.value(&o, protocol), *level);
            }
            Opt::Reasoning.adjust(&mut o, protocol, 1);
            assert!(o.is_default());
            Opt::Reasoning.adjust(&mut o, protocol, -1);
            assert_eq!(o.reasoning.as_deref(), Some(most));
            Opt::Reasoning.set_text(&mut o, protocol, "").unwrap();
            assert!(o.is_default());
        }
        // Another can be typed, but not for Anthropic.
        let mut o = Options::default();
        Opt::Reasoning.set_text(&mut o, Protocol::OpenAi, "ultra").unwrap();
        assert_eq!(Opt::Reasoning.value(&o, Protocol::OpenAi), "ultra");
        assert_eq!(Opt::Reasoning.value(&o, Protocol::Anthropic), "ultra (not sent)");
        let old = Options { reasoning: Some("minimal".into()), ..Default::default() };
        assert_eq!(Opt::Reasoning.value(&old, Protocol::Anthropic), "minimal (sent as low)");
        assert!(Opt::Reasoning.set_text(&mut o, Protocol::Anthropic, "minimal").unwrap_err().contains("low, medium, high, xhigh, max"));
        Opt::Reasoning.set_text(&mut o, Protocol::Anthropic, "Max").unwrap();
        assert_eq!(o.reasoning.as_deref(), Some("max"));
    }

    #[test]
    fn unknown_cost_is_said() {
        let a = app(Screen::Home);
        a.shared.lock().cost_unknown = true;
        shows(&render(&a), &["spend unknown"], &[]);
    }
}
