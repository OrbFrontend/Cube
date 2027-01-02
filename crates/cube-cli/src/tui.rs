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
use cube_core::reach::Reach;
use cube_core::agent::{Scope, over_ssh};
use cube_core::config::{Config, KeySource, Role, TOOLS};
use cube_core::mcp::{self, Server};
use cube_core::skills::{self, Library, Mode, Skill};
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

use cube_host::{Settings, Voice};

/// Open the TUI in `session`; with `choose`, on the list of sessions.
pub fn run(session: ambient::Session, choose: bool) -> Result<(), String> {
    let mut cfg = Config::load();
    skills::start(&mut cfg);
    // Now, while it is in front (macOS): an update may end behind another app.
    // On a thread: the first call to the window server takes ~0.1 s, which the
    // first frame would wait for.
    #[cfg(target_os = "macos")]
    std::thread::spawn(|| TERMINAL.set(platform::session::terminal_pid()));
    // Anything printed to stderr would scribble over the screen.
    let log_path = redirect_stderr();
    let (host, link) = cube_host::start(&cfg);
    let offered = crate::update::check();
    let ui = {
        let (cube, voice, settings, log_path) = (host.cube.clone(), host.voice.clone(), host.settings.clone(), log_path.clone());
        let tui = std::thread::Builder::new().name(TUI.into());
        tui.spawn(move || {
            let _ends = Ends(cube.clone());
            ui_main(cube, voice, settings, log_path, offered, choose)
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
pub fn redirect_stderr() -> String {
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

/// A text editor of one line, or several (`lines`), with the keys people bring from shells and text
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
    /// Enter starts a new line, and what is pasted keeps its own.
    lines: bool,
    /// Where ↑ or ↓ last left the cursor, and the column they keep to.
    goal: Option<(usize, usize)>,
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
        self.goal = None;
        match k.code {
            _ if Self::undoes(&k) => {
                if let Some((text, at)) = self.undo.pop() {
                    (self.text, self.at) = (text, at);
                }
                return;
            }
            KeyCode::Char('a') if ctrl && !alt => self.at = self.line().start,
            KeyCode::Char('e') if ctrl && !alt => self.at = self.line().end,
            KeyCode::Enter if self.lines => self.put(&['\n']),
            KeyCode::Char('b') if ctrl && !alt => self.at = self.at.saturating_sub(1),
            KeyCode::Char('f') if ctrl && !alt => self.at = (self.at + 1).min(end),
            KeyCode::Char('b') if alt && !ctrl => self.at = self.word_back(char::is_alphanumeric),
            KeyCode::Char('f') if alt && !ctrl => self.at = self.word_forward(),
            KeyCode::Char('d') if ctrl && !alt => self.cut_quietly(self.at, (self.at + 1).min(end)),
            KeyCode::Char('d') if alt && !ctrl => self.cut(self.at, self.word_forward()),
            KeyCode::Char('h') if ctrl => self.cut(self.word_back(char::is_alphanumeric), self.at),
            KeyCode::Char('w') if ctrl && !alt => self.cut(self.word_back(|c| !c.is_whitespace()), self.at),
            KeyCode::Char('u') if ctrl && !alt => self.cut(self.line().start, self.at),
            KeyCode::Char('k') if ctrl && !alt => self.cut(self.at, self.line().end),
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
            KeyCode::Home => self.at = self.line().start,
            KeyCode::End => self.at = self.line().end,
            _ => {}
        }
        if self.text != before.0 && !(typing && self.typing) {
            self.remember(before);
        }
    }
    /// The line the cursor is on, without its break.
    fn line(&self) -> Range<usize> {
        let start = self.text[..self.at].iter().rposition(|&c| c == '\n').map_or(0, |i| i + 1);
        start..self.text[self.at..].iter().position(|&c| c == '\n').map_or(self.text.len(), |i| self.at + i)
    }
    /// Go `by` rows of `width` columns down, or up, as ↑ and ↓ do on a Mac:
    /// they keep to the column they started from, also past shorter rows, and
    /// from the first or last row go to the start or end of the text.
    fn move_rows(&mut self, width: usize, by: isize) {
        let cols = |c: &char| c.width().unwrap_or(0);
        let starts = self.starts(width);
        let row = starts.iter().rposition(|&s| s <= self.at).unwrap_or(0);
        let goal = match self.goal {
            Some((at, goal)) if at == self.at => goal,
            _ => self.text[starts[row]..self.at].iter().map(cols).sum(),
        };
        self.at = match row.checked_add_signed(by) {
            None => 0,
            Some(to) if to >= starts.len() => self.text.len(),
            Some(to) => {
                let end = starts.get(to + 1).map_or(self.text.len(), |next| next - 1);
                let mut used = 0;
                let fits = |c: &&char| {
                    used += cols(c);
                    used <= goal
                };
                starts[to] + self.text[starts[to]..end].iter().take_while(fits).count()
            }
        };
        self.goal = Some((self.at, goal));
        self.typing = false;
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
    /// Pasted text, on one line unless this has several.
    fn paste(&mut self, s: &str) {
        let flat = if self.lines { plain_lines(s) } else { on_one_line(s) };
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
        let under: String = self.text.get(self.at).filter(|c| **c != '\n').map(|c| c.to_string()).unwrap_or(" ".into());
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
        let starts = self.starts(width);
        let row = starts.iter().rposition(|&s| s <= self.at).unwrap_or(0);
        let ends = starts.iter().skip(1).copied().chain([self.text.len()]);
        let lines = starts.iter().zip(ends).enumerate().map(|(n, (&from, to))| {
            let mut text = self.text[from..to].to_vec();
            text.pop_if(|c| *c == '\n');
            if n == row { Editor { text, at: self.at - from, ..Self::default() }.spans() } else { Line::from(text.into_iter().collect::<String>()) }
        });
        (lines.collect(), row)
    }
    /// Where each of those rows starts.
    fn starts(&self, width: usize) -> Vec<usize> {
        let mut starts = vec![0];
        let (mut start, mut word, mut used) = (0, 0, 0);
        // The space at the end stands for the cursor there.
        for (i, &c) in self.text.iter().chain(&[' ']).enumerate() {
            if c == '\n' {
                (start, word, used) = (i + 1, i + 1, 0);
                starts.push(start);
                continue;
            }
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
        starts
    }
}

/// Text as pasted, with its lines.
fn plain_lines(s: &str) -> Vec<char> {
    s.replace("\r\n", "\n").replace('\r', "\n").replace('\t', "    ").chars().filter(|c| *c == '\n' || !c.is_control()).collect()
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
    /// Opens the panel with the skills there are.
    Skills,
    /// Opens the panel with what shell commands may do.
    Access,
    Yolo,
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
const FIELDS: [(Field, &str, &str); 18] = [
    (Field::Model(Role::Cube), "Model", "Choose where Cube’s requests go: the endpoint, API key, model and request options."),
    (Field::Model(Role::Agents), "Subagent model", "Background agents use this once the agents tool is on. It is the same as Cube’s until you give them an endpoint, model or request options of their own. Del goes back to Cube’s."),
    (Field::Budget, "Hourly model budget", "Cube waits when reported costs reach this limit over the past 60 minutes. Unreported costs don’t count."),
    (Field::Suggest, "Suggest messages", "After a reply, suggest your next message in the empty message box. Press → to use it. Each one is another short request to Cube’s model."),
    (Field::Tools, "Tools", "Choose what Cube can do in always-on mode."),
    (Field::Skills, "Skills", "Choose which instructions Cube uses and when."),
    (Field::Access, "Shell access", "Choose when shell commands need permission to access files, the network, apps and environment variables. Enable the shell in Tools."),
    (Field::Yolo, "YOLO mode", cube_core::os::YOLO_HELP),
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
const COLUMNS: [[(&str, usize); 2]; 2] = [[("Models and cost", 4), ("Safety", 5)], [("Looks and actions", 5), ("App", 4)]];
/// Rows in the taller column, with a blank one between groups. The second
/// ones start side by side.
const COLUMN_ROWS: u16 = 13;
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
    fn steps(self, c: &Config) -> bool {
        !matches!(self, Field::Model(_) | Field::Tools | Field::Skills | Field::Security | Field::Access) && !self.no_use(c)
    }
    /// It is about shell commands and MCP servers, and there are neither: no key changes it.
    fn no_use(self, c: &Config) -> bool {
        self == Field::Yolo && ![cube_core::tools::NAME, cube_core::mcp::NAME].iter().any(|t| c.tool_on(t))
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
            Field::Skills if c.skills.is_empty() => "None".into(),
            Field::Skills => c.skills.keys().map(String::as_str).collect::<Vec<_>>().join(", "),
            Field::Access if c.yolo => "Not used in YOLO mode".into(),
            Field::Access => access_line(c),
            Field::Yolo if self.no_use(c) => "Enable shell or mcp in Tools".into(),
            Field::Yolo => onoff(c.yolo),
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
            Field::Yolo if self.no_use(c) => {}
            Field::Yolo => c.yolo = !c.yolo,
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
            Field::Model(_) | Field::Tools | Field::Skills | Field::Security | Field::Access => {}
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
    let unused = if c.yolo { "Not used while YOLO mode is on. " } else { "" };
    format!("{unused}{}", row_help(c, row))
}

fn row_help(c: &Config, row: AccessRow) -> String {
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
    /// An MCP server of Cube's own list.
    RemoveServer(String),
    DeleteSkill(String),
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
    key: KeySource,
    /// None until the first check is done.
    reach: Option<Reach>,
    /// The check that runs.
    checking: Option<mpsc::Receiver<Reach>>,
}

impl Perms {
    /// Check what Cube can reach, on a thread: on Linux other programs answer
    /// that, and one that hangs (a portal without a desktop, over SSH) would
    /// take the screen and the keys along. One check at a time.
    fn check(&mut self, cfg: &Config) {
        self.key = cfg.api_key().1;
        if self.checking.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.checking = Some(rx);
        std::thread::spawn(move || {
            let _ = tx.send(Reach::check());
        });
    }

    /// Take in a check that is done. True when there is something new to draw.
    fn tend(&mut self) -> bool {
        let done = match self.checking.as_ref().map(mpsc::Receiver::try_recv) {
            None | Some(Err(mpsc::TryRecvError::Empty)) => return false,
            Some(done) => done.ok(),
        };
        self.checking = None;
        let news = done.is_some();
        self.reach = done.or(self.reach.take());
        news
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
    /// Where `cfg` is from: connected apps change them too.
    settings: Settings,
    /// The version of them that `cfg` is.
    settings_seen: u64,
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
    /// The MCP servers you tried to connect to, by `Server::id`.
    tried: HashMap<String, Tried>,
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
    tall_rows: RefCell<TallRows>,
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
    /// Where the skills are.
    library: Library,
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
    /// A skill to use for the message, and what it is for.
    Skill(String, String),
    Folder(Folder),
    /// A file or folder, as `mentions::Finder` lists it.
    File(String),
    /// A reasoning effort level for `/effort`; `None` is the provider default.
    Effort(Option<&'static str>),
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
    fn wheel(&mut self, down: bool) {
        self.scroll(wheel_step(down, self.rows));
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

/// How many rows each reply and each diff in the activity log takes, by the
/// entry's number, in a log this wide: laying them all out for every frame
/// would be slow.
#[derive(Default)]
struct TallRows {
    width: usize,
    rows: HashMap<u64, usize>,
}

impl TallRows {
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
    /// The MCP servers there were when the panel opened or `mcp` was turned on.
    servers: Vec<Server>,
    /// The skills there are, why others can't be used, and the one being written.
    skills: Vec<Skill>,
    unusable: Vec<String>,
    form: Option<SkillForm>,
}

/// A skill as it is written: its name, description and instructions.
struct SkillForm {
    /// The one it changes. None: a new one.
    old: Option<Skill>,
    fields: [Editor; 3],
    /// The field that takes the keys.
    on: usize,
    /// The key that was pressed once to leave it, with something to lose.
    leaves: Option<KeyCode>,
    /// The columns the instructions had when last drawn.
    width: Cell<usize>,
}

/// Its fields, with their help.
const SKILL_FIELDS: [(&str, &str); 3] = [
    ("Name", "Use letters, digits and hyphens. “Code Review” becomes /code-review."),
    ("Description", "Describe when Cube should use this skill. Be specific about the task."),
    ("Instructions", "Write the steps Cube should follow. Press Enter for a new line."),
];
const TEXT: usize = 2;

impl SkillForm {
    fn new(old: Option<Skill>) -> Self {
        let has = |of: fn(&Skill) -> &str| Editor::new(old.as_ref().map_or("", of));
        let mut fields = [has(|s| &s.name), has(|s| &s.description), has(|s| &s.text)];
        fields[TEXT].lines = true;
        // Reading starts at the top.
        fields[TEXT].at = 0;
        Self { on: if old.is_some() { TEXT } else { 0 }, old, fields, leaves: None, width: Cell::new(80) }
    }

    /// Move in the instructions, as last drawn. What is around the cursor shows.
    fn scroll(&mut self, by: isize) {
        self.on = TEXT;
        self.fields[TEXT].move_rows(self.width.get(), by);
    }

    fn values(&self) -> [String; 3] {
        self.fields.each_ref().map(Editor::value)
    }

    fn changed(&self) -> bool {
        let [name, description, text] = self.values();
        match &self.old {
            Some(o) => (&o.name, &o.description, &o.text) != (&name, &description, &text),
            None => [name, description, text].iter().any(|v| !v.trim().is_empty()),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum PanelOf {
    /// The endpoint, key, model and options of one role: `Part::all`.
    Model(Role),
    /// `config::TOOLS`, then the MCP servers while that tool is on.
    Tools,
    /// The skills, then the row for adding one.
    Skills,
    /// What shell commands may do: `access_rows`.
    Access,
    /// Cube's rules, yours, then the row for adding one.
    Security,
}

impl Panel {
    fn new(of: PanelOf) -> Self {
        let servers = if of == PanelOf::Tools { cube_core::mcp::find().0 } else { vec![] };
        Self { of, sel: 0, edit: None, rule: Rule::default(), field: RuleField::Name, servers, skills: vec![], unusable: vec![], form: None }
    }

    /// Those of them that have a row.
    fn servers(&self, c: &Config) -> &[Server] {
        if c.tool_on(cube_core::mcp::NAME) { &self.servers } else { &[] }
    }

    /// The help for the row it is on, for `PanelOf::Tools`.
    fn tool_help(&self, c: &Config) -> String {
        match (TOOLS.get(self.sel), self.server(c)) {
            (Some(&(cube_core::mcp::NAME, _)), _) if !c.tool_on(cube_core::mcp::NAME) && !self.servers.is_empty() => {
                let names: Vec<&str> = self.servers.iter().map(|s| &*s.name).collect();
                format!("{} Detected servers: {}.", tool_help(cube_core::mcp::NAME), names.join(", "))
            }
            (Some(t), _) => tool_help(t.0).into(),
            (None, Some(s)) => server_help(s),
            (None, None) => ADD_SERVER.into(),
        }
    }

    /// The server it is on.
    fn server(&self, c: &Config) -> Option<&Server> {
        self.servers(c).get(self.sel.checked_sub(TOOLS.len())?)
    }

    fn rows(&self, c: &Config) -> usize {
        match self.of {
            PanelOf::Model(_) => Part::all().len(),
            PanelOf::Tools => TOOLS.len() + self.servers(c).len() + usize::from(c.tool_on(cube_core::mcp::NAME)),
            PanelOf::Skills => self.skills.len() + 1,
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
        cube_core::mcp::NAME => "Use tools from apps and services. Local servers run outside the sandbox. By default, Cube asks before connecting and running tools.",
        _ => "",
    }
}

const ADD_SERVER: &str = "Paste a server URL, launch command or JSON configuration. Saving won’t start the server.";

/// A try to connect to an MCP server from the settings.
enum Tried {
    /// It runs until its flag is set.
    Going(mpsc::Receiver<Result<usize, String>>, Arc<AtomicBool>),
    /// How many tools it has, or why there is no connection.
    Done(Result<usize, String>),
}

/// What testing this server will do. The row already names the source app.
fn server_help(s: &Server) -> String {
    let (runs, with) = s.shown();
    let (label, test) = if s.starts() {
        ("Environment", "Testing runs this command outside the sandbox.")
    } else {
        ("Headers", "Testing connects to this URL and may open your browser to sign in.")
    };
    let with = if with.is_empty() { String::new() } else { format!(" · {label}: {with}") };
    let source = if matches!(s.place, mcp::Place::Project(_)) { format!(" · From: {}", s.from()) } else { String::new() };
    format!("{test} {runs}{with}{source}")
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
/// starts, ends, writes or has an error. The command and the MCP calls that run
/// now, the oldest first, and what the model thinks now come last.
fn activity_entries(s: &Shared) -> Vec<(u64, &ambient::Entry)> {
    let shown = |e: &ambient::Entry| e.agent.is_none() || matches!(e.kind, Kind::Agent | Kind::Error);
    let logged = (s.log_dropped()..).zip(s.log()).filter(|(_, e)| shown(e));
    let mut running: Vec<_> = s.running.iter().chain(&s.calling).map(|e| (RUNNING + e.at, e)).collect();
    running.sort_by_key(|e| e.0);
    logged.chain(running).chain(s.thinking.entry().map(|e| (LIVE, e))).collect()
}

/// From here on, the numbers of what isn't in the log yet. What runs now has
/// its start added, so the next one isn't taken for it.
const RUNNING: u64 = 1 << 63;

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
fn ui_main(cube: Handle, voice: Voice, settings: Settings, log_path: String, offered: mpsc::Receiver<Release>, choose: bool) -> Result<Option<PathBuf>, String> {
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
    let mut app = App::new(cube, voice, settings, log_path);
    app.shared.lock().suggests = true;
    app.perms.check(&app.cfg);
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
    let opened = Instant::now();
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
        input |= app.tend_live();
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
        input |= app.perms.tend();
        input |= app.tend_settings();
        input |= app.tend_tried();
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
        // Show soon that Cube is ready. Not for long: a dialog can hold it up.
        let wait = if opened.elapsed() < Duration::from_secs(1) && app.starting() { 15 } else { 120 };
        let next = held.take().map_or_else(|| read(Duration::from_millis(wait)), |ev| Ok(Some(ev)));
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

/// Columns of what runs in a panel: a script can be pages long, and the panel
/// takes its rows from the rest.
const COMMAND_SHOWN: usize = 240;

/// A command for a panel, with a dot at each line break: run together,
/// its lines would read as one other command.
fn command_line(cmd: &str) -> String {
    let lines: Vec<String> = cmd.lines().map(one_line).filter(|l| !l.is_empty()).collect();
    ellipsize(&lines.join(" · "), COMMAND_SHOWN)
}

/// The seconds left until `at`, as a countdown shows them: never 0.
fn secs_to(at: Instant) -> u64 {
    at.saturating_duration_since(Instant::now()).as_millis().div_ceil(1000).max(1) as u64
}

/// A state's badge, its colour, and what it means. `wake`: when Cube goes on
/// by itself, if it set itself a time.
fn state_shown(st: &State, wake: Option<&str>) -> (&'static str, Color, String) {
    match st {
        State::Starting => ("STARTING", Color::Blue, "Starting Cube.".into()),
        State::Unavailable(why) => ("NOT READY", Color::Yellow, why.split(cube_core::config::KEYS_PAGE).next().unwrap_or(why).into()),
        State::Held(why) => ("ON HOLD", Color::Blue, why.clone()),
        State::HeldUntil { until, .. } => ("ON HOLD", Color::Blue, until.clone()),
        State::Ready(why) if why.starts_with(ambient::LENT) => ("READY", Color::Green, format!("Ready for your message. {why}.")),
        State::Ready(why) if why == ambient::AWAY => ("READY", Color::Green, "Ready for your message. Cube looks again once you’re back in the window it works in.".into()),
        // It isn't done: it goes on without you.
        State::Ready(_) if let Some(at) = wake => ("READY", Color::Green, format!("Ready for your message. Cube continues at {at}.")),
        State::Ready(_) => ("READY", Color::Green, "Ready for your message. Cube doesn’t see your screen.".into()),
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
        // Which one, and how far it is, is in the activity log.
        State::Running(_) => ("RUNNING", Color::LightRed, "Running a shell command.".into()),
        // It goes on only once you have.
        State::Calling(what) if what.starts_with(mcp::SIGN_IN) => ("WAITING FOR SIGN-IN", Color::LightYellow, format!("{}.", capitalized(what))),
        State::Calling(_) => ("RUNNING", Color::LightRed, "Using an MCP server.".into()),
    }
}

fn kind_style(k: Kind) -> Style {
    match k {
        Kind::Info | Kind::Idle | Kind::Files => DIM,
        Kind::Look | Kind::Thought => Style::new().magenta(),
        Kind::Act | Kind::Shell | Kind::Mcp => Style::new().light_red().bold(),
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

/// How far a turn of the wheel scrolls text in a box of `rows`: three rows, as
/// in most terminal apps, or fewer in a short box, so none is passed unseen.
fn wheel_step(down: bool, rows: usize) -> isize {
    let by = rows.saturating_sub(1).clamp(1, 3) as isize;
    if down { by } else { -by }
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
    fn new(cube: Handle, voice: Voice, settings: Settings, log_path: String) -> Self {
        let (cfg, settings_seen) = settings.now();
        let perms = Perms { key: cfg.api_key().1, reach: None, checking: None };
        Self { shared: cube.shared.clone(), cube, drawn: Cell::default(), voice, draft_of: String::new(), settings, settings_seen, cfg, screen: Screen::Home, perms, log_path, flash: None, input: Editor::default(), reply: Editor::default(), pasted: vec![], hidden: vec![], tried: HashMap::new(), reply_for: None, confirm: None, question_from: None, restart: None, exits: false, unsent: false, help_back: None, slash: Default::default(), finder: Finder::default(), folders: Default::default(), file_finder: Default::default(), files: Default::default(), approval: Default::default(), expanded: None, told_open: None, help: Default::default(), asked: Default::default(), list: Default::default(), about: Default::default(), setup: Default::default(), opt_list: Default::default(), now_view: Default::default(), log_view: Default::default(), tall_rows: Default::default(), hits: Default::default(), texts: Default::default(), last: Default::default(), last_asks: Default::default(), select: None, copy: None, picker: None, picker_only: false, models: Default::default(), panel: None, offer: None, update_view: Default::default(), library: Library::own() }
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
            PanelOf::Tools if sel >= TOOLS.len() => {
                let Some(server) = p.server(&cfg) else {
                    if enter {
                        p.edit = Some(Editor::default());
                    }
                    return;
                };
                if enter {
                    let server = server.clone();
                    return self.try_server(&server);
                }
                if way == 0 {
                    let name = server.name.clone();
                    if server.place == cube_core::mcp::OWN {
                        return self.ask(Doubt::RemoveServer(name));
                    }
                    if server.signed_in() {
                        return self.flash = server.sign_out().map_or_else(red, |()| green(format!("Signed out of {name}")));
                    }
                    return self.flash = yellow(format!("Remove {name} in {} or select Block here.", server.from()));
                }
                let now = cfg.mcp_set(server);
                cfg.set_mcp_level(server, step(&Level::ALL, &now, way));
            }
            PanelOf::Tools if way == 0 => return,
            PanelOf::Tools => {
                cfg.set_tool(TOOLS[sel].0, !cfg.tool_on(TOOLS[sel].0));
                if cfg.tools_on().is_empty() {
                    return self.flash = yellow("Keep at least one tool on. With none, Cube can’t answer a look.");
                }
            }
            PanelOf::Skills => {
                let skill = p.skills.get(sel);
                if enter {
                    return p.form = Some(SkillForm::new(skill.cloned()));
                }
                let Some(s) = skill else { return };
                if way == 0 {
                    let name = s.name.clone();
                    return self.ask(Doubt::DeleteSkill(name));
                }
                let mode = step(&Mode::ALL, &cfg.skill_mode(&s.name), way);
                if mode == Mode::Always && !s.may_be_always() {
                    return self.flash = yellow(format!("{} exceeds the {} kB limit for Always. Choose When needed.", s.name, skills::MOST_ALWAYS / 1024));
                }
                cfg.set_skill(&s.name, mode);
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
            // It has a form (`save_skill`).
            PanelOf::Skills => {}
            PanelOf::Tools => match cube_core::mcp::add(&text) {
                Err(e) => return self.flash = red(e),
                Ok(names) => {
                    p.edit = None;
                    self.reread_servers(names.first().map(String::as_str));
                    return self.flash = green(format!("Added {}. Press Enter to test the connection.", names.join(", ")));
                }
            },
        }
        p.edit = None;
        self.commit(cfg);
    }

    /// Cube's own list changed: show it, with the server `on` selected, and
    /// have the engine read it.
    fn reread_servers(&mut self, on: Option<&str>) {
        if let Some(p) = self.panel.as_mut().filter(|p| p.of == PanelOf::Tools) {
            p.servers = cube_core::mcp::find().0;
            if let Some(i) = p.servers.iter().position(|s| Some(&*s.name) == on) {
                p.sel = TOOLS.len() + i;
            }
            p.sel = p.sel.min(p.rows(&self.cfg) - 1);
        }
        let _ = self.settings.send();
    }

    /// A key while a skill is written.
    fn form_key(&mut self, k: KeyEvent) {
        let Some(p) = &mut self.panel else { return };
        let Some(f) = &mut p.form else { return };
        let sure = f.leaves.take() == Some(k.code);
        let page = self.opt_list.get_mut().rows.saturating_sub(1).max(1) as isize;
        match k.code {
            KeyCode::Esc if f.changed() && !sure => {
                f.leaves = Some(k.code);
                self.flash = yellow("Press Ctrl+S to save, or Esc again to discard your changes.");
            }
            KeyCode::Esc => p.form = None,
            KeyCode::Char('s') if k.modifiers.contains(KeyModifiers::CONTROL) => self.save_skill(),
            KeyCode::Tab => f.on = (f.on + 1) % f.fields.len(),
            KeyCode::BackTab => f.on = (f.on + f.fields.len() - 1) % f.fields.len(),
            KeyCode::Enter | KeyCode::Down if f.on != TEXT => f.on += 1,
            KeyCode::Up if f.on != TEXT => f.on = f.on.saturating_sub(1),
            KeyCode::Up => f.scroll(-1),
            KeyCode::Down => f.scroll(1),
            KeyCode::PageUp => f.scroll(-page),
            KeyCode::PageDown => f.scroll(page),
            _ => f.fields[f.on].key(k),
        }
    }

    /// Save the skill being written. If it is refused, it stays.
    fn save_skill(&mut self) {
        let Some(f) = self.panel.as_ref().and_then(|p| p.form.as_ref()) else { return };
        let ([name, description, text], old) = (f.values(), f.old.as_ref());
        let same = old.is_some_and(|o| o.name == name.trim());
        if let Some(c) = COMMANDS.iter().find(|c| !same && skills::plain_name(&name).as_deref() == Some(c.name)) {
            return self.flash = red(format!("/{} is already a command. Choose another name.", c.name));
        }
        let name = match self.library.save(old, &name, &description, &text) {
            Ok(name) => name,
            Err(e) => return self.flash = red(e),
        };
        let mut cfg = self.cfg.clone();
        // You wrote it to be used.
        let mut mode = old.map_or(Mode::Needed, |o| cfg.skill_mode(&o.name));
        let mut done = format!("{} {name}", if old.is_some() { "Saved" } else { "Added" });
        if mode == Mode::Always && text.trim().len() > skills::MOST_ALWAYS {
            mode = Mode::Needed;
            done += &format!(". Switched to When needed because the instructions exceed {} kB.", skills::MOST_ALWAYS / 1024);
        }
        if let Some(o) = old {
            cfg.set_skill(&o.name, Mode::Off);
        }
        cfg.set_skill(&name, mode);
        if let Some(p) = &mut self.panel {
            p.form = None;
        }
        self.skills_changed(cfg, Some(&name), done);
    }

    /// The skills on disk changed, and maybe `cfg`: have the engine read them,
    /// and say what was `done`.
    fn skills_changed(&mut self, cfg: Config, on: Option<&str>, done: String) {
        if cfg == self.cfg {
            let _ = self.settings.send();
            self.flash = green(done);
        } else {
            self.commit(cfg);
            self.saved_as(done);
        }
        self.reread_skills(on);
    }

    /// Show the skills there are, with the one named `on` selected.
    fn reread_skills(&mut self, on: Option<&str>) {
        let Some(p) = self.panel.as_mut().filter(|p| p.of == PanelOf::Skills) else { return };
        (p.skills, p.unusable) = self.library.read();
        if let Some(i) = p.skills.iter().position(|s| Some(&*s.name) == on) {
            p.sel = i;
        }
        p.sel = p.sel.min(p.skills.len());
    }

    /// Connect to a server to see whether it works, on a thread: the first
    /// time it may be downloaded. Again: stop that.
    fn try_server(&mut self, server: &Server) {
        if let Some(Tried::Going(_, stop)) = self.tried.get(&server.id()) {
            return stop.store(true, Ordering::SeqCst);
        }
        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let (cfg, one, stopped) = (self.cfg.clone(), server.clone(), stop.clone());
        std::thread::spawn(move || {
            let _ = tx.send(cube_core::mcp::check(&cfg, &one, &|| stopped.load(Ordering::SeqCst)));
        });
        self.tried.insert(server.id(), Tried::Going(rx, stop));
    }

    /// Take in the tries that ended. True when there is something new to draw.
    fn tend_tried(&mut self) -> bool {
        let mut new = false;
        for t in self.tried.values_mut() {
            if let Tried::Going(rx, _) = t {
                let done = match rx.try_recv() {
                    Ok(done) => done,
                    Err(mpsc::TryRecvError::Empty) => continue,
                    Err(mpsc::TryRecvError::Disconnected) => Err("Cube couldn’t finish the connection test.".into()),
                };
                (*t, new) = (Tried::Done(done), true);
            }
        }
        new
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

    /// The engine or the check of what Cube can reach isn't done yet.
    fn starting(&self) -> bool {
        self.perms.checking.is_some() || matches!(self.shared.lock().state, State::Starting)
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
            let _ = self.settings.send();
        }
    }

    fn commit(&mut self, cfg: Config) {
        if cfg == self.cfg {
            return;
        }
        self.save(cfg);
        self.unsent = false;
        let _ = self.settings.send();
    }

    /// Save settings and show them here; the engine hears of them separately.
    fn save(&mut self, cfg: Config) {
        // An app may have changed others since.
        let changed = self.settings.change(|now| Ok(now.with_changes(&self.cfg, &cfg))).expect("nothing refuses it");
        self.settings_seen = changed.version;
        let (cfg, saved) = (changed.cfg, changed.unsaved.map_or(Ok(()), Err));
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
        self.cfg = cfg;
    }

    /// Take in what a connected app changed. True when there is something new to draw.
    fn tend_settings(&mut self) -> bool {
        if self.settings.version() == self.settings_seen {
            return false;
        }
        let (cfg, version) = self.settings.now();
        self.settings_seen = version;
        // These go by a place in a list, which may hold another now.
        if cfg.security_rules != self.cfg.security_rules {
            self.panel.take_if(|p| p.of == PanelOf::Security);
            self.confirm.take_if(|c| matches!(c.what, Doubt::DeleteRule(_)));
        }
        if Role::ALL.iter().any(|&r| cfg.endpoint_of(r) != self.cfg.endpoint_of(r)) {
            self.confirm.take_if(|c| matches!(c.what, Doubt::DeleteEndpoint(_)));
        }
        self.perms.key = cfg.api_key().1;
        self.cfg = cfg;
        true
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

    /// Whether quitting has to wait, as it would lose a skill you are writing.
    /// Asked again, it doesn't.
    fn warns_of_skill(&mut self) -> bool {
        const QUITS: Option<KeyCode> = Some(KeyCode::Char('c'));
        let Some(Panel { form: Some(f), .. }) = &mut self.panel else { return false };
        if !f.changed() || std::mem::replace(&mut f.leaves, QUITS) == QUITS {
            return false;
        }
        self.flash = yellow("Ctrl+S to save, or Ctrl+C again to quit without saving.");
        true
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
            return self.warns_of_skill() || !self.may_quit();
        }
        if self.confirming() {
            return self.confirm_key(k);
        }
        // Talk instead of typing: a message, or the answer to a question.
        // An approval takes only its keys.
        if k.code == KeyCode::Char('t') && k.modifiers.contains(KeyModifiers::CONTROL) && self.shared.lock().pending.is_none() {
            // Your own key: it may download TinyASR the first time (the log says so).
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
                // Until you write, they scroll the question.
                KeyCode::Up | KeyCode::Down if !self.reply.text.is_empty() => {
                    let width = self.typing_width();
                    self.reply.move_rows(width, if k.code == KeyCode::Up { -1 } else { 1 });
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
            Screen::Settings { .. } if matches!(&self.panel, Some(Panel { form: Some(_), .. })) => self.form_key(k),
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
            Doubt::RemoveServer(name) => {
                (vec![format!("Remove {name} from Cube?"), "This also deletes the server’s saved credentials.".into()], vec![('y', "Remove")])
            }
            Doubt::DeleteSkill(name) => {
                (vec![format!("Delete skill {name}?"), "This deletes the skill folder and all its files.".into()], vec![('y', "Delete")])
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
            (Doubt::RemoveServer(name), _) => match cube_core::mcp::remove(&name) {
                Err(e) => self.flash = red(e),
                Ok(()) => {
                    self.reread_servers(None);
                    self.flash = green(format!("Removed {name}"));
                }
            },
            (Doubt::DeleteSkill(name), _) => match self.library.delete(&name) {
                Err(e) => self.flash = red(e),
                Ok(()) => {
                    let mut cfg = self.cfg.clone();
                    cfg.set_skill(&name, Mode::Off);
                    self.skills_changed(cfg, None, format!("Deleted {name}"));
                }
            },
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
            Screen::Settings { .. } if let Some(Panel { form: Some(f), .. }) = &mut self.panel => {
                f.leaves = None;
                f.fields[f.on].paste(text);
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
            None => match commands::effort_argument(&input) {
                Some(typed) => {
                    // A level is one word, as `set_effort` takes: filter on
                    // the first word only, so `high extra` still offers high.
                    let first = typed.split_whitespace().next().unwrap_or_default();
                    let protocol = protocol_of(&self.cfg, Role::Cube);
                    commands::effort_levels(first, efforts(protocol)).into_iter().map(Choice::Effort).collect()
                }
                // Commands take no files.
                None if matches!(commands::parse(&input), Parsed::Message) => match mentions::typing(&self.input.text, self.input.at) {
                    Some((_, typed)) => self.files_for(&typed).into_iter().map(Choice::File).collect(),
                    None => vec![],
                },
                None => {
                    let found = commands::matching(&input).into_iter().filter(|c| new || c.command != Command::Cd).map(Choice::Command);
                    let (all, typed) = (self.cube.skills(), input.strip_prefix('/').unwrap_or_default());
                    let named = |s: &&Skill| s.name.starts_with(typed) && COMMANDS.iter().all(|c| c.name != s.name);
                    let skills = skills::ready(&all, &self.cfg, &self.cfg.tools_on()).into_iter().filter(named);
                    found.chain(skills.map(|s| Choice::Skill(s.name.clone(), s.description.clone()))).collect()
                }
            },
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
            KeyCode::Enter if let Choice::Effort(level) = &found[sel] => {
                self.command(Command::Effort, Some(level.unwrap_or("default")));
            }
            // Typed in full, it is sent with the message.
            KeyCode::Enter if let Choice::File(f) = &found[sel] && self.typed_whole(f) => return false,
            // Typed in full, it is sent.
            KeyCode::Enter if matches!(&found[sel], Choice::Skill(name, _) if input[1..] == *name) => return false,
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
            Some(Choice::Skill(name, _)) => format!("/{name} "),
            Some(Choice::Folder(f)) => {
                let folder = files::shown(&f.path);
                let end = if folder.ends_with(std::path::is_separator) { "" } else { std::path::MAIN_SEPARATOR_STR };
                format!("/cd {folder}{end}")
            }
            Some(Choice::File(f)) => return self.fill_file(f),
            Some(Choice::Effort(level)) => format!("/effort {}", level.unwrap_or("default")),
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
            Parsed::Command(command, text) => return self.command(command, text.as_deref()),
            _ if let Some(why) = self.unused_skill(&text) => return self.flash = yellow(why),
            // The engine finds the skill in it.
            Parsed::Wrong(why) if !self.names_skill(&text) => return self.flash = yellow(why),
            _ if now => self.cube.run_with(&text, &self.pasted),
            _ => self.cube.say_with(&text, &self.pasted),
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

    /// Whether a message starts with the name of a skill, and no command's.
    fn names_skill(&self, text: &str) -> bool {
        let of = skills::named(text).filter(|n| COMMANDS.iter().all(|c| c.name != *n));
        of.is_some_and(|name| self.cube.skills().iter().any(|s| s.name == name))
    }

    /// Why the skill a message starts with can't be used now.
    fn unused_skill(&self, text: &str) -> Option<String> {
        let name = skills::named(text).filter(|_| self.names_skill(text))?;
        let all = self.cube.skills();
        let s = all.iter().find(|s| s.name == name)?;
        if self.cfg.skill_mode(name) == Mode::Off {
            return Some(format!("/{name} is off. Enable it in Settings › Skills or add a leading space to send plain text."));
        }
        s.missing(&self.cfg.tools_on()).map(|tools| format!("Enable {tools} in Settings › Tools for /{name}, or add a leading space to send plain text."))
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
            Command::Effort => done = self.set_effort(text),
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

    /// Set the reasoning effort for Cube's model, as in Settings › Model.
    /// Without a level, put `/effort ` in the box so the levels can be
    /// picked; with one, set it at once and take effect on the next model
    /// call. False leaves what was typed for correcting.
    fn set_effort(&mut self, typed: Option<&str>) -> bool {
        let Some(typed) = typed.map(str::trim).filter(|t| !t.is_empty()) else {
            self.input.set("/effort ");
            return false;
        };
        // A level is one word; anything after it is ignored.
        let level = typed.split_whitespace().next().unwrap_or_default();
        let mut cfg = self.cfg.clone();
        let mut o = cfg.options_of(Role::Cube);
        if level.eq_ignore_ascii_case("default") {
            o.reasoning = None;
        } else if let Err(e) = Opt::Reasoning.set_text(&mut o, protocol_of(&cfg, Role::Cube), level) {
            self.flash = red(e);
            return false;
        }
        // `effort()` returns `Some` whenever `takes()` holds, so `None`
        // here is only the provider default.
        let level = o.reasoning.clone();
        cfg.set_options(Role::Cube, o);
        self.commit(cfg);
        self.flash = match &level {
            Some(level) => green(format!("Reasoning effort set to {level}")),
            None => green("Reasoning effort set to provider default"),
        };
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
        let text = point.texts.join("\n");
        self.input.paste(&if self.names_skill(&text) { text } else { commands::literal(&text) });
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
            KeyCode::Up | KeyCode::Down => self.up_or_down(k.code == KeyCode::Up),
            KeyCode::PageUp | KeyCode::PageDown => {
                let by = scroll_step(k.code, self.log_view.get().rows).unwrap_or(0);
                self.scroll_log(by);
            }
            KeyCode::Tab => {
                self.perms.check(&self.cfg);
                self.setup.take();
                self.screen = Screen::Settings { sel: 0 };
            }
            // Do it now: no answer here first; Cube goes back to your app.
            KeyCode::Char('r') if k.modifiers.contains(KeyModifiers::CONTROL) => self.submit(true),
            KeyCode::Char('o') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                let s = self.shared.lock();
                let open = self.expanded.and_then(|id| activity_entries(&s).into_iter().find(|e| e.0 == id));
                match open {
                    Some((_, e)) => self.copy = Some(e.diff.as_ref().map(|d| diffs::text(d)).or(e.more.clone()).iter().fold(e.text.clone(), |text, more| text + "\n" + more)),
                    None => self.flash = yellow("No activity entry is selected. Press ↑ until one is, then Ctrl+O to copy it."),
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

    /// ↑ and ↓ move in the message. From its start ↑ goes on to the activity
    /// log above it, and ↓ comes back from there.
    fn up_or_down(&mut self, up: bool) {
        let from = self.input.at;
        if self.input.text.is_empty() || from == 0 && (up || self.expanded.is_some()) {
            return self.expand_next(up);
        }
        let width = self.typing_width();
        self.input.move_rows(width, if up { -1 } else { 1 });
        // Passing an `@` doesn't open its list, which would take the next ↑ or ↓.
        if self.input.at != from && mentions::typing(&self.input.text, self.input.at).is_some() {
            self.slash = SlashList { of: self.input.value(), shut: true, ..Default::default() };
        }
    }

    /// The columns of the box you type in, as last drawn: it is as wide as
    /// the window.
    fn typing_width(&self) -> usize {
        text_width(self.last.borrow().area)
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
            (KeyCode::Char('r'), _) => return self.perms.check(&self.cfg),
            (KeyCode::Enter, Field::Model(role)) => return self.panel = Some(Panel::new(PanelOf::Model(role))),
            (KeyCode::Enter, Field::Tools) => return self.panel = Some(Panel::new(PanelOf::Tools)),
            (KeyCode::Enter, Field::Skills) => {
                self.panel = Some(Panel::new(PanelOf::Skills));
                return self.reread_skills(None);
            }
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

    /// Reasoning that was open while it came, or a command or call while it ran,
    /// is in the log now: it stays open there. True when the screen has to be drawn
    /// again.
    fn tend_live(&mut self) -> bool {
        let v = self.log_view.get_mut();
        let live = |id: &u64| *id >= RUNNING;
        let (open, held) = (self.expanded.filter(live), v.hold.map(|h| h.0).filter(live));
        if open.is_none() && held.is_none() {
            return false;
        }
        let s = self.shared.lock();
        let log = activity_entries(&s);
        let ended = |id: &u64| !log.iter().any(|e| e.0 == *id);
        let logged = |id: u64| {
            let kinds: &[Kind] = if id == LIVE { &[Kind::Thought] } else { &[Kind::Shell, Kind::Mcp] };
            // One from before it started is about something else.
            let since = |e: &ambient::Entry| id == LIVE || RUNNING + e.at >= id;
            log.iter().rev().find(|(n, e)| !live(n) && kinds.contains(&e.kind) && since(e)).map(|e| e.0)
        };
        let (open, held) = (open.filter(ended), held.filter(ended));
        if let Some(id) = open {
            self.expanded = logged(id);
        }
        if let Some(id) = held {
            v.hold = v.hold.and_then(|(_, row)| Some((logged(id)?, row)));
        }
        open.is_some() || held.is_some()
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
    /// the selection by one, so what the keys change is always on screen.
    fn wheel(&mut self, at: Position, down: bool) {
        if self.confirming() {
            if let Some(c) = &self.confirm {
                let mut pane = if matches!(c.what, Doubt::Update) { self.update_view.borrow_mut() } else { c.pane.borrow_mut() };
                pane.wheel(down);
            }
            return;
        }
        let (approval, question) = asks(&self.shared.lock());
        if question.is_some() {
            return self.asked.get_mut().wheel(down);
        }
        if let Some(q) = approval {
            // Only what has been drawn scrolls.
            if let Some(v) = self.approval.get_mut().as_mut().filter(|v| v.q == q) {
                v.pane.wheel(down);
            }
            return;
        }
        let presses = match &mut self.screen {
            Screen::Home => {
                let now = self.now_view.get_mut();
                if now.max() > 0 && now.area.contains(at) {
                    return now.wheel(down);
                }
                let rows = self.log_view.get().rows;
                return self.scroll_log(wheel_step(down, rows));
            }
            Screen::Help => return self.help.get_mut().wheel(down),
            Screen::Diff(_, pane) => return pane.get_mut().wheel(down),
            Screen::Agents(p) if p.open.is_some() => return p.log.get_mut().wheel(down),
            Screen::Update => return self.update_view.get_mut().wheel(down),
            Screen::Sessions(p) => p.rename.is_none(),
            Screen::Rewind(_) | Screen::Agents(_) => true,
            Screen::Settings { .. } if self.picker.is_some() => true,
            Screen::Settings { sel, .. } => {
                if let Some(pane) = [self.about.get_mut(), self.setup.get_mut()].into_iter().find(|p| p.area.contains(at)) {
                    return pane.wheel(down);
                }
                if let Some(Panel { form: Some(f), .. }) = &mut self.panel {
                    return f.scroll(wheel_step(down, self.opt_list.get_mut().rows));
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
            self.key(KeyEvent::from(if down { KeyCode::Down } else { KeyCode::Up }));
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
            Hit::Row(i) if let Some(Panel { form: Some(f), .. }) = &mut self.panel => f.on = i,
            // What it warned of stays until a key is pressed.
            Hit::Row(i) if let Some(p @ Panel { of: PanelOf::Tools, .. }) = &mut self.panel => {
                if p.edit.is_some() {
                    p.edit.take_if(|_| p.sel != i);
                    p.sel = i;
                } else if std::mem::replace(&mut p.sel, i) == i {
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
    /// opens. Past the newest, none is.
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
                    Choice::Effort(_) => ("set", "fill in"),
                    Choice::Command(_) if matches!(commands::parse(&self.input.value()), Parsed::Command(..)) => ("run", "fill in"),
                    Choice::Skill(name, _) if self.input.value()[1..] == *name => ("send", "fill in"),
                    Choice::Command(_) | Choice::Skill(..) => ("fill in", "fill in"),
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
                PanelOf::Skills if p.form.is_some() => &[ctrl("Ctrl+S", 's', "save"), tab("next field"), ("PgUp PgDn", "scroll", None), esc("cancel")],
                PanelOf::Skills if p.sel < p.skills.len() => &[enter("edit"), STEP, CHOOSE, del("delete"), esc("back")],
                PanelOf::Skills => &[enter("add"), CHOOSE, esc("back")],
                PanelOf::Model(_) if p.edit.is_some() && matches!(Part::all()[p.sel], Part::Opt(_)) => &[enter("save"), ("Blank", "use default", None), esc("cancel")],
                PanelOf::Security if p.edit.is_some() && p.field != RuleField::Until => &[enter("next"), esc("cancel")],
                _ if p.edit.is_some() => &[enter("save"), esc("cancel")],
                PanelOf::Model(_) => match Part::all()[p.sel] {
                    Part::Endpoint => &[enter("type a URL"), CHOOSE, STEP, del("delete"), esc("back")],
                    Part::ApiKey => &[enter("edit"), CHOOSE, esc("back")],
                    Part::Model => &[enter("list models"), CHOOSE, del("reset"), esc("back")],
                    Part::Opt(o) => &[if o.steps() { CHANGE } else { enter("edit") }, CHOOSE, del("reset"), esc("back")],
                },
                PanelOf::Tools if let Some(s) = p.server(&self.cfg) => {
                    let connect = if matches!(self.tried.get(&s.id()), Some(Tried::Going(..))) { enter("stop") } else { enter("test") };
                    match s.place == cube_core::mcp::OWN {
                        true => &[connect, STEP, CHOOSE, del("remove"), esc("back")],
                        false if s.signed_in() => &[connect, STEP, CHOOSE, del("sign out"), esc("back")],
                        false => &[connect, STEP, CHOOSE, esc("back")],
                    }
                }
                PanelOf::Tools if p.sel >= TOOLS.len() => &[enter("add"), CHOOSE, esc("back")],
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
                field if field.no_use(&self.cfg) => &[CHOOSE, RECHECK, tab("help"), esc("back")],
                field => &[if field.steps(&self.cfg) { CHANGE } else { enter("open") }, CHOOSE, RECHECK, tab("help"), esc("back")],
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

    /// The banner over every screen: `◆ Cube` with the state badge (and a
    /// voice or YOLO badge beside it), the model with its reasoning effort
    /// (unless that is the provider's default) and what it has spent past the
    /// hour on the right. The state itself is explained in the Now
    /// panel, not repeated here.
    fn draw_banner(&self, f: &mut Frame, head: Rect, s: &Shared) {
        let (badge, color, _) = state_shown(&s.shown_state(), None);
        let mut model = s.model.rsplit('/').next().unwrap_or(&s.model).to_string();
        if let Some(effort) = &s.effort {
            model += &format!(" · {effort}");
        }
        let budget = if self.cfg.budget_per_hour > 0.0 { format!(" / ${:.2}", self.cfg.budget_per_hour) } else { String::new() };
        let more = if s.spent_partial { "+" } else { "" };
        let mut right = if s.cost_unknown { format!("{model}  spend unknown ") } else { format!("{model}  ${:.3}{more}{budget} past hour ", s.spent_hour) };
        let badge_span = |text: &str, color: Color| Span::styled(format!(" {text} "), Style::new().fg(Color::Black).bg(color).bold());
        let mut left: Vec<Span> = vec![Span::styled(" ◆ Cube ", Style::new().bold()), badge_span(badge, color)];
        let voice = match s.hearing {
            Hearing::Off if s.speaking => Some(("SPEAKING", Color::Cyan)),
            Hearing::Off => None,
            Hearing::Preparing => Some(("GETTING READY TO LISTEN", Color::Blue)),
            Hearing::Listening => Some(("LISTENING", Color::LightRed)),
            Hearing::Transcribing => Some(("TRANSCRIBING", Color::Magenta)),
        };
        if let Some((what, color)) = voice {
            left.push(Span::raw(" "));
            left.push(badge_span(what, color));
        }
        if self.cfg.yolo && !Field::Yolo.no_use(&self.cfg) {
            left.push(Span::raw(" "));
            left.push(badge_span("YOLO", Color::LightRed));
        }
        // The spend is cut to what the badges leave, never pushed off the
        // edge of a narrow window.
        let room = (head.width as usize).saturating_sub(left.iter().map(|x| x.width()).sum::<usize>());
        if room > 4 && right.width() > room {
            right = ellipsize(right.trim_end(), room);
        }
        if room > 4 {
            left.push(Span::raw(" ".repeat(room.saturating_sub(right.width()))));
            left.push(Span::styled(right, DIM));
        }
        f.render_widget(Line::from(left), Rect { height: 1, ..head });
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

        // The banner: name, state badge, model and spend.
        self.draw_banner(f, head, &s);

        match &self.screen {
            _ if let State::Question(q) = &s.state => {
                let (height, lines_shown, reply) = input_box(&self.reply, body.width, (body.height / 2).saturating_sub(2));
                let [question, answer] = Layout::vertical([Constraint::Min(2), Constraint::Length(height)]).areas(body);
                let mut asked = self.asked.borrow_mut();
                asked.show(q);
                let keys = if self.reply.text.is_empty() { "↑↓" } else { PAGE_KEYS };
                self.text_box(f, question, "Cube asks", &[], keys, markdown::rows(q, text_width(question)), &mut asked);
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
        let sees = self.cfg.tool_on("computer");
        let mut told = told(s, sees, width, most);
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
        let run = sees.then(|| {
            let to = if s.target.is_empty() { String::new() } else { format!(" in {}", s.target) };
            format!("Ctrl+R to execute immediately{to}")
        });
        // What you type grows into the activity log, never into the rest. An
        // opened message then takes what the log can still give.
        let suggested = self.suggested(s).map(|text| Editor { at: 0, ..Editor::new(text) });
        let (height, lines_shown, mut message) = input_box(suggested.as_ref().unwrap_or(&self.input), area.width, area.height.saturating_sub(now + told.rows.len() as u16 + 2 + 3 + 2));
        if suggested.is_some() {
            message = message.into_iter().map(|r| r.style(DIM)).collect();
        }
        // Where shell commands start, in what the rest of the title leaves:
        // two corners, two spaces and the parentheses around that.
        let rest = match &run {
            Some(run) => with_facts(run, lines_shown.clone()),
            None => lines_shown.clone().unwrap_or_default(),
        };
        let room = (area.width as usize).saturating_sub(4 + if rest.is_empty() { 0 } else { rest.width() + 3 });
        let folder = s.folder.as_deref().map(|folder| ellipsize_start(&cube_core::files::shown(folder), room)).filter(|f| f != "…");
        // And where Ctrl+R starts in it.
        let (title, before) = match folder {
            Some(folder) => (with_facts(&folder, run.iter().cloned().chain(lines_shown)), folder.width() + 2),
            None if run.is_none() => (with_facts("Message", lines_shown), 0),
            None => (rest, 0),
        };
        if told.opens && self.told_open.as_ref() == newest_told(s) {
            told = self::told(s, sees, width, most.max(area.height.saturating_sub(now + 2 + 3 + height) as usize));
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
        if let Some(run) = run {
            // The title starts after the corner and a space.
            let tip = Rect { x: input.x + 2 + before as u16, width: run.width() as u16, height: 1, ..input };
            self.hit(tip.intersection(input), Hit::Key(KeyCode::Char('r'), KeyModifiers::CONTROL));
        }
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
        let skill = |name: &str| format!("/{name} [request]");
        // A long name doesn't push what the others are for off the row.
        let skills = found.iter().filter_map(|c| if let Choice::Skill(name, _) = c { Some(skill(name).width().min(area.width as usize / 3)) } else { None });
        let usage = COMMANDS.iter().map(|c| c.usage().width()).chain(skills).max().unwrap_or(0);
        let lines = self.list_lines(area, found, sel, Hit::Slash, |c, width| {
            match c {
                Choice::Command(c) => ellipsize(&format!("{:<usage$}  {}", c.usage(), c.about), width),
                Choice::Skill(name, about) => ellipsize(&format!("{:<usage$}  {}", skill(name), one_line(about)), width),
                Choice::Folder(f) => {
                    let why = match f.why {
                        Why::Recent => "  recent",
                        Why::Project => "  project",
                        Why::Typed | Why::Other => "",
                    };
                    ellipsize(&(ellipsize_start(&files::shown(&f.path), width.saturating_sub(why.width())) + why), width)
                }
                Choice::File(f) => ellipsize_start(f, width),
                Choice::Effort(level) => {
                    let current = self.cfg.options_of(Role::Cube).reasoning;
                    let is_current = match (level, &current) {
                        (None, None) => true,
                        (Some(l), Some(c)) => l.eq_ignore_ascii_case(c),
                        _ => false,
                    };
                    let mark = if is_current { cube_core::os::YES } else { " " };
                    ellipsize(&format!("{mark} /effort {}", level.unwrap_or("default")), width)
                }
            }
        });
        let title = match found.first() {
            Some(Choice::Folder(_)) => "Folders (type part of a name)",
            Some(Choice::File(_)) => "Files (type part of a name, or a path)",
            Some(Choice::Effort(_)) => "Reasoning effort (type part of a level)",
            Some(Choice::Skill(..)) => "Skills",
            _ => "Commands",
        };
        self.boxed(f, area, title, lines.into_iter().map(Row::from).collect());
    }

    /// What the Now panel says: label, value and its style. A value of several
    /// facts has them side by side, in `room` columns. In a `short` window the
    /// background agents share a row.
    fn now(&self, s: &Shared, short: bool, room: usize) -> Vec<(&'static str, Vec<String>, Style)> {
        let (_, color, state) = state_shown(&s.shown_state(), s.wake.as_ref().map(|(at, _)| at.as_str()));
        let mut items = vec![("State", vec![one_line(&state)], Style::new().fg(color))];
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
        // The state is about something else then. Which one is in the activity log.
        let commands = with_facts(&format!("Commands {}", s.commands), s.background.as_ref().map(|_| "1 background".into()));
        let session = vec![format!("Looks {}", s.looks), commands, format!("Times acted {}", s.action_batches), format!("Context {context}")];
        items.push(("Session", session, Style::new()));
        if let Some(o) = &self.offer {
            items.push(("Update", vec![format!("Type /update to install {} or see what’s new", o.release.tag)], Style::new()));
        }
        items
    }

    /// The log's rows on screen (see `LogView`): an entry is one line, except
    /// replies and the open one, wrapped in full, edits, with their diff, and
    /// what the model thinks now. The title says what is below.
    /// Each line comes with what a click on it does, if anything.
    fn activity(&self, s: &Shared, rows: usize, width: usize) -> (String, Vec<Row>, Vec<Option<Hit>>) {
        let log = activity_entries(s);
        let n = log.len();
        let open = self.expanded.and_then(|id| log.iter().position(|e| e.0 == id));
        // The last entry's rows, if it is still coming in and isn't open.
        let live = log.last().filter(|e| e.0 == LIVE && open != Some(n - 1)).map(|e| live_rows(e.1, LIVE_ROWS.min(rows / 2).max(1), width));
        let mut talls = self.tall_rows.borrow_mut();
        talls.keep(width, s.log_dropped());
        // Laid out once: a diff can have hundreds of rows.
        let opened = open.map(|o| entry_lines(log[o].1, true, width));
        // Where each entry starts, counting lines from the oldest, and the end.
        let mut starts = vec![0];
        for (i, &(id, e)) in log.iter().enumerate() {
            let tall = match &live {
                Some(rows) if i + 1 == n => rows.len(),
                _ if open == Some(i) => opened.as_ref().map_or(1, Vec::len),
                _ if e.kind == Kind::Tell || e.diff.is_some() => talls.of(id, e),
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
                about.show(&self.tools_help(p));
                (self.tools_text(p, width), "Tools")
            }
            PanelOf::Skills => {
                let (text, about_it) = self.skills_text(p, width);
                about.show(&about_it);
                (text, "Skills")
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
            let steps = on && fl.steps(&self.cfg);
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
            if fl == Field::Yolo && self.cfg.yolo && !fl.no_use(&self.cfg) {
                spans.extend(value.spans.into_iter().map(|s| s.patch_style(Style::new().yellow())));
            } else {
                spans.extend(cyan(value));
            }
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
        let key = (p.key != KeySource::Missing, p.key.describe());
        let ready = key.0 && p.reach.as_ref().is_some_and(Reach::ready);
        let checks = match &p.reach {
            _ if ready => vec![(true, "Ready".to_string())],
            None => vec![key],
            Some(r) => vec![
                (r.ax, cube_core::os::PERM_AX.into()),
                (r.screen, cube_core::os::PERM_SCREEN.into()),
                (r.input, cube_core::os::PERM_INPUT.into()),
                key,
            ],
        };
        let mut lines: Vec<Line> = checks.into_iter().map(|(ok, text)| Line::from(vec![mark(ok), Span::raw(text)])).collect();
        if p.reach.is_none() {
            lines.insert(0, Line::styled("Checking what Cube can reach on this desktop…", DIM));
        }
        if let Some(cmd) = p.reach.as_ref().and_then(|r| r.capture_fix.as_ref()) {
            lines.insert(2, Line::from(vec![mark(false), Span::raw("Enable direct window capture with this command, then press r: "), Span::styled(cmd.clone(), Style::new().yellow())]));
        }
        // Once ready, it is about apps no check can see.
        if p.reach.is_some() && !ready || cfg!(windows) {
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
            Protocol::SkyCua => "cua/act",
        };
        Line::from(vec![Span::styled(format!("Sends ({shape}): "), DIM), Span::raw(serde_json::Value::Object(sends).to_string())])
    }

    /// The tools, on or off, and what each MCP server may do, wrapped to
    /// `width` columns.
    fn tools_text(&self, p: &Panel, width: usize) -> OptsText {
        let (sel, servers) = (p.sel, p.servers(&self.cfg));
        let mut rows: Vec<Line> = TOOLS.iter().enumerate().map(|(i, &(name, _))| {
            let value = if self.cfg.tool_on(name) { "On" } else { "Off" };
            Line::from(vec![Span::raw(row_label(i == sel, name, 11)), Span::styled(arrows(i == sel, value.into()), CYAN)])
        }).collect();
        let pad = servers.iter().map(|s| s.name.len()).max().unwrap_or(0) + 2;
        rows.extend(servers.iter().enumerate().map(|(i, s)| {
            let on = TOOLS.len() + i == sel;
            let level = self.cfg.mcp_set(s);
            let value = arrows(on, level.label().into());
            let from = if let cube_core::mcp::Place::Project(_) = s.place { "this project".into() } else { s.from() };
            // What it is set to isn't what holds.
            let from = if self.cfg.mcp_level(s) == level { from } else { format!("{from} · allowed by YOLO mode") };
            let from = match self.tried.get(&s.id()) {
                None => from,
                Some(Tried::Going(..)) => format!("{from} · testing…"),
                Some(Tried::Done(Ok(1))) => format!("{from} · test passed, 1 tool"),
                Some(Tried::Done(Ok(n))) => format!("{from} · test passed, {n} tools"),
                Some(Tried::Done(Err(_))) => format!("{from} · test failed"),
            };
            Line::from(vec![Span::raw(row_label(on, &format!("  {}", s.name), pad + 2)), Span::styled(format!("{value:<9} "), CYAN), Span::styled(from, DIM)])
        }));
        if self.cfg.tool_on(cube_core::mcp::NAME) {
            let on = sel == rows.len();
            let mut spans = vec![Span::raw(row_label(on, "", 0))];
            match &p.edit {
                Some(ed) if on => spans.extend(cyan(ed.scrolled(width.saturating_sub(3)))),
                _ => spans.push(Span::raw("  + Add a server")),
            }
            rows.push(Line::from(spans));
        }
        let helps = servers.iter().map(server_help).collect::<Vec<_>>();
        let most = tallest(TOOLS.iter().map(|t| tool_help(t.0)).chain(helps.iter().map(|h| &**h)), width);
        OptsText::one_line_each(rows, sel, dim_rows(&self.tools_help(p), width), most)
    }

    /// The skills, or the one being written, and the text about the row it is on.
    fn skills_text(&self, p: &Panel, width: usize) -> (OptsText, String) {
        if let Some(f) = &p.form {
            const LABEL: usize = 17;
            let room = width.saturating_sub(LABEL).max(1);
            f.width.set(room);
            let (mut rows, mut at) = (vec![], 0..0);
            for (i, (ed, (label, _))) in f.fields.iter().zip(SKILL_FIELDS).enumerate() {
                let (lines, cursor) = ed.wrapped(room);
                if i == f.on {
                    at = rows.len() + cursor..rows.len() + cursor + 1;
                }
                for (n, line) in lines.into_iter().enumerate() {
                    let label = if n == 0 { row_label(i == f.on, label, LABEL - 3) } else { " ".repeat(LABEL) };
                    // The cursor shows in one of them only.
                    let line = if i == f.on { line } else { Line::from(line.to_string()) };
                    rows.push((i, Line::from_iter(std::iter::once(Span::raw(label)).chain(cyan(line)))));
                }
            }
            let help = SKILL_FIELDS[f.on].1;
            let most = tallest(SKILL_FIELDS.iter().map(|f| f.1), width);
            return (OptsText { rows, at, about: dim_rows(help, width), most }, help.into());
        }
        let on = self.cfg.tools_on();
        let lacks = |s: &Skill| s.missing(&on);
        let (pad, modes) = (p.skills.iter().map(|s| s.name.width()).max().unwrap_or(0) + 2, Mode::ALL.iter().map(|m| m.label().len()).max().unwrap_or(0) + 4);
        let mut rows: Vec<Line> = p.skills.iter().enumerate().map(|(i, s)| {
            let value = arrows(i == p.sel, self.cfg.skill_mode(&s.name).label().into());
            let mut facts = format!("about {} tokens", s.tokens());
            facts += &s.is_cut(self.cfg.skill_mode(&s.name)).map(|cut| format!(" · {cut}")).unwrap_or_default();
            if COMMANDS.iter().any(|c| c.name == s.name) {
                facts += &format!(" · /{} is a command", s.name);
            }
            if let Some(tools) = lacks(s) {
                facts += &format!(" · needs {tools}");
            }
            Line::from(vec![Span::raw(row_label(i == p.sel, &s.name, pad)), Span::styled(format!("{value:<modes$}  "), CYAN), Span::styled(facts, DIM)])
        }).collect();
        rows.push(Line::from(row_label(p.sel == p.skills.len(), "+ Add a skill", 0)));
        let help = |s: &Skill| {
            let usage = match lacks(s) {
                Some(tools) => format!("Enable {tools} in Settings › Tools to use this skill."),
                None => self.cfg.skill_mode(&s.name).describe().into(),
            };
            format!("{}\n{usage}", s.description)
        };
        let mut helps: Vec<String> = p.skills.iter().map(help).collect();
        let add = format!("Imported skills are off by default. Copy a folder containing SKILL.md into {} to import it.", files::shown(self.library.folder()));
        helps.push(p.unusable.iter().map(|why| format!("{why}.\n")).collect::<String>() + &add);
        let most = tallest(helps.iter().map(String::as_str), width);
        let help = helps.swap_remove(p.sel.min(p.skills.len()));
        (OptsText::one_line_each(rows, p.sel, dim_rows(&help, width), most), help)
    }

    /// The help for the row a panel of the tools is on, and why there is no
    /// connection to its server.
    fn tools_help(&self, p: &Panel) -> String {
        let help = p.tool_help(&self.cfg);
        match p.server(&self.cfg).and_then(|s| self.tried.get(&s.id())) {
            Some(Tried::Done(Err(why))) => format!("{}\n{help}", why.strip_prefix("ERROR ").unwrap_or(why)),
            _ => help,
        }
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
        if !s.calls.is_empty() || matches!(s.state, State::Calling(_)) {
            says.push("This stops all running MCP calls.");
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
            "# Skills",
            "Manage reusable instructions in Settings › Skills. Type / to pick a skill, or enter a request like /code-review the last commit.",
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
            "↑ and ↓ move in your message. From its start, or with the box empty, ↑ selects an activity entry, as a click does. Ctrl+O copies it. You can also drag over text to copy it.",
            "An edits entry shows the lines added and removed. If there are many, click it to see the rest. /diff shows all changes in this session.",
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
/// if it is longer still. Before the first one it says what to send, which is
/// about the screen only if Cube `sees` it.
fn told(s: &Shared, sees: bool, width: usize, most: usize) -> Told {
    let usual = most.min(TOLD_ROWS);
    let said: Vec<_> = s.said.iter().chain(&s.sent).collect();
    if said.is_empty() {
        let start = if sees { "Send an instruction or a question about what’s on screen." } else { "Computer use is off. Send an instruction or a question." };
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
/// What changed in files always shows, but cut if long and not `open`.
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
    // Its name is in the title.
    let e = ambient::Entry { agent: None, more, ..e };
    match e.kind {
        kind if e.diff.is_some() => entry_rows(&e, false, kind_style(kind), width),
        Kind::Look | Kind::Thought => entry_rows(&e, true, DIM, width).into_iter().map(|r| r.style(DIM)).collect(),
        kind => entry_rows(&e, true, kind_style(kind), width),
    }
}

fn entry_rows(e: &ambient::Entry, open: bool, tag_style: Style, width: usize) -> Vec<Row> {
    let room = entry_room(width);
    // Only the model writes Markdown: the rest shows as it is.
    let prose = matches!(e.kind, Kind::Tell | Kind::End | Kind::Thought);
    let body: Vec<Row> = match (open, prose) {
        _ if let Some(d) = &e.diff => {
            let mut rows: Vec<Row> = entry_text(e).lines().flat_map(|l| wrap_rows(l, room)).map(Row::from).collect();
            rows.extend(if open { diffs::entry_rows(d, room) } else { diffs::log_rows(d, room) });
            rows
        }
        (true, true) => markdown::rows(&e.text, room),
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

    /// Settings that are there already, for the test to start from.
    fn given(a: &mut App, set: impl FnOnce(&mut Config)) {
        let mut cfg = a.cfg.clone();
        set(&mut cfg);
        a.settings.change(|_| Ok(cfg)).ok().unwrap();
        a.tend_settings();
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
        let settings = Settings::in_memory(cube.clone(), voice.clone(), &cfg);
        let mut a = App { screen, ..App::new(cube, voice, settings, String::new()) };
        // Never the skills you have.
        a.library = Library::at(std::env::temp_dir().join(format!("cube-no-skills-{}", std::process::id())));
        // The same setup list whatever this machine allows.
        a.perms.reach = Some(Reach { ax: false, screen: true, input: true, capture_fix: None });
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

    /// What runs now is in the activity log, in the background too, and the Now
    /// panel only says that something runs: in State, or for a command in the
    /// background beside the count of them. Opened, it stays open once it has
    /// ended, and the next one isn't taken for it.
    #[test]
    fn what_runs_now_is_in_the_activity_log() {
        let a = &mut app(Screen::Home);
        let entry = |at: u64, text: &str, more: &str| ambient::Entry { at, more: Some(more.into()), ..ambient::Entry::new("14:02:12", Kind::Shell, text) };
        let runs = |a: &App, at: u64, name: &str| {
            let mut s = a.shared.lock();
            s.state = State::Running(format!("{name} --whole"));
            s.running = Some(entry(at, &format!("Running: {name:?}"), &format!("{name} --whole")));
        };
        runs(a, 1, "make");
        shows(&render(a), &["State         Running a shell command.", "14:02:12 shell   Running: \"make\""], &["--whole", "1 background"]);
        press(a, KeyCode::Up);
        shows(&render(a), &["make --whole"], &[]);
        assert!(!a.tend_live(), "it still runs");
        a.shared.lock().push_log(entry(1, "\"make\" → exit 0", "make --whole"));
        runs(a, 2, "test");
        assert!(a.tend_live() && !a.tend_live());
        shows(&render(a), &["\"make\" → exit 0", "make --whole", "Running: \"test\""], &["Running: \"make\"", "test --whole"]);
        {
            let mut s = a.shared.lock();
            (s.state, s.background) = (State::Thinking, Some("test --whole".into()));
            s.thinking.add("Hm.");
        }
        let out = render(a);
        shows(&out, &["Thinking.", "(1 background)  Times acted", "Running: \"test\""], &["test --whole"]);
        assert!(out.find("Running: \"test\"") < out.find("Hm."), "{out}");
        {
            let mut s = a.shared.lock();
            (s.state, s.calls) = (State::Calling("clay · count".into()), vec!["kiln · fire · 50 %".into()]);
            let call = |at, text: &str| ambient::Entry { kind: Kind::Mcp, ..entry(at, text, "{}") };
            s.calling = vec![call(1, "Running: kiln · fire · 50 %"), call(3, "Running: clay · count")];
        }
        let out = render(a);
        shows(&out, &["State         Using an MCP server.", "14:02:12 mcp     Running: kiln · fire · 50 %"], &["Still running"]);
        let at = ["Running: kiln", "Running: \"test\"", "Running: clay", "Hm."].map(|t| out.find(t).unwrap_or_else(|| panic!("no {t:?} in\n{out}")));
        assert!(at.is_sorted(), "{out}");
        a.shared.lock().background = None;
        shows(&render(a), &[], &["1 background"]);
        // What waits for you is in both.
        let waits = format!("{}clay", mcp::SIGN_IN);
        {
            let mut s = a.shared.lock();
            s.calling = vec![ambient::Entry::new("14:02:13", Kind::Mcp, waits.as_str())];
            s.state = State::Calling(waits);
        }
        shows(&render(a), &["WAITING FOR SIGN-IN", "State         Waiting for browser sign-in to clay.", "14:02:13 mcp     waiting for browser sign-in to clay"], &["Using an MCP server."]);
    }

    /// A diff shows under its entry as it comes. A long one is cut until its
    /// entry is opened, and nothing before it is out of reach.
    #[test]
    fn edits_show_their_lines() {
        let a = &mut app(Screen::Home);
        let edit = |a: &App, file: &str, n: usize| {
            let text: String = (1..=n).map(|i| format!("+{file} line {i}.\n")).collect();
            let edits = serde_json::json!({"files": [{"path": file, "what": "changed", "lines": [n, 0], "text": text}]});
            let diff = Some(Arc::new(serde_json::from_value(edits).unwrap()));
            a.shared.lock().push_log(ambient::Entry { diff, ..ambient::Entry::new("14:02:12", Kind::Edit, format!("changed {file} +{n}")) });
        };
        edit(a, "a.rs", 3);
        shows(&sized(a, 100, 50), &["changed a.rs +3", "+a.rs line 1.", "+a.rs line 3.", "The guard accepted"], &[]);
        edit(a, "b.rs", 200);
        shows(&sized(a, 100, 50), &["+b.rs line 9.", "more lines"], &["b.rs line 200."]);
        press(a, KeyCode::Up);
        sized(a, 100, 50);
        a.scroll_log(isize::MAX / 2);
        shows(&sized(a, 100, 50), &["+b.rs line 200."], &["more lines"]);
        press(a, KeyCode::Down);
        shows(&sized(a, 100, 50), &["more lines"], &["b.rs line 200."]);
        for _ in 0..20 {
            press(a, KeyCode::PageUp);
            sized(a, 100, 50);
        }
        shows(&sized(a, 100, 50), &["Resumed via Esc", "+a.rs line 1."], &[]);
    }

    #[test]
    fn spend_says_when_there_was_more() {
        let a = app(Screen::Home);
        shows(&sized(&a, 120, 20), &["$0.004 / $0.50 past hour"], &[]);
        a.cube.shared.lock().spent_partial = true;
        shows(&sized(&a, 120, 20), &["$0.004+ / $0.50 past hour"], &["spend unknown"]);
    }

    #[test]
    fn the_effort_is_next_to_the_model() {
        let a = app(Screen::Home);
        shows(&sized(&a, 120, 20), &["claude-haiku-5.5  $0.004"], &[]);
        a.cube.shared.lock().effort = Some("high".into());
        shows(&sized(&a, 120, 20), &["claude-haiku-5.5 · high  $0.004"], &[]);
        a.cube.shared.lock().cost_unknown = true;
        shows(&sized(&a, 120, 20), &["claude-haiku-5.5 · high  spend unknown"], &[]);
    }

    /// Ready for you, but not done.
    #[test]
    fn a_pending_wake_is_in_the_state() {
        let a = app(Screen::Home);
        a.shared.lock().state = State::Ready("Cube doesn’t have the screen".into());
        shows(&render(&a), &["Ready for your message. Cube doesn’t see your screen."], &["continues at", "Wakes"]);
        a.shared.lock().wake = Some(("23:42:14".into(), "whether the build is done".into()));
        shows(&render(&a), &["Ready for your message. Cube continues at 23:42:14.", "Wakes", "whether the build is done"], &["see your screen"]);
        a.shared.lock().state = State::Ready(ambient::AWAY.into());
        shows(&render(&a), &["once you’re back in the window", "Wakes"], &["continues at"]);
    }

    #[test]
    fn ctrl_r_only_sends_with_computer_off() {
        let (mut a, rx) = app_with(Screen::Home);
        a.cfg.set_tool("computer", false);
        a.shared.lock().target = "Firefox".into();
        a.shared.lock().state = State::Ready("Cube’s terminal has focus".into());
        shows(&render(&a), &["READY", "╭ Message ─", "Enter send"], &["ON HOLD", "Ctrl+R", "Enter to send"]);
        a.shared.lock().folder = Some("/work/notes".into());
        shows(&render(&a), &["╭ /work/notes ─"], &["Ctrl+R", "Enter to send"]);
        let ctrl_r = KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL);
        a.key(ctrl_r);
        assert!(rx.try_recv().is_err() && a.flash.is_some(), "nothing to send");
        type_text(&mut a, "go");
        a.key(ctrl_r);
        assert!(matches!(rx.try_recv(), Ok(Cmd::Say(t, ..)) if t == "go"));
        type_text(&mut a, "on");
        tap(&mut a, "Enter send");
        assert!(matches!(rx.try_recv(), Ok(Cmd::Say(t, ..)) if t == "on"));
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

    fn ctrl(a: &mut App, c: char) {
        a.key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL));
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

    /// Two messages to go back to, the newer look with two texts.
    fn with_points(a: &mut App) {
        let point = |look, clock: &str, texts: &[&str]| RewindPoint { look, clock: clock.into(), texts: texts.iter().map(|t| t.to_string()).collect() };
        a.shared.lock().rewind_points = vec![point(1, "14:01:50", &["/clear"]), point(2, "14:02:30", &["tidy [Image 3] up", "and hurry"])];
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
            a.cfg.set_skill("mine", Mode::Always);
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
        add(settings(Field::Skills), Doubt::DeleteSkill("mine".into()), "Delete skill mine?", "yn");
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
                // It would change your own list.
                Doubt::RemoveServer(_) => unreachable!("not among them"),
                Doubt::DeleteSkill(_) => a.cfg.skills.is_empty() && a.flash.as_ref().unwrap().0 == "Deleted mine",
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

    /// Click where `text` is drawn.
    fn tap(a: &mut App, text: &str) {
        let at = spot(a, text);
        click(a, at);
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

    /// An app's changes show here, and neither side undoes the other's.
    #[test]
    fn settings_an_app_changes_show_here() {
        let (mut a, rx) = app_with(settings(Field::Yolo));
        a.settings.change(|now| Ok(Config { speak: true, ..now.clone() })).ok().unwrap();
        // Before this side has seen it.
        let mine = Config { notify: false, ..a.cfg.clone() };
        a.commit(mine);
        assert!(a.cfg.speak && !a.cfg.notify);
        assert!(matches!(rx.try_recv(), Ok(Cmd::Config(c)) if c.speak && !c.notify));
        assert!(!a.tend_settings(), "its own changes are no news");
        a.ask(Doubt::DeleteRule(0));
        a.settings.change(|now| Ok(Config { security_rules: vec![Rule::default()], ..now.clone() })).ok().unwrap();
        assert!(a.tend_settings() && a.cfg.security_rules.len() == 1 && a.confirm.is_none(), "it was about another list");
    }

    /// The servers have rows of their own while the tool is on, and only a
    /// real change is saved.
    #[test]
    fn mcp_servers_are_listed_under_the_tools() {
        let (mut a, rx) = app_with(settings(Field::Tools));
        given(&mut a, |c| c.set_tool(cube_core::mcp::NAME, false));
        press(&mut a, KeyCode::Enter);
        let run = |c: &str| cube_core::mcp::Run::Command { command: c.into(), args: vec!["serve".into()], env: [("TOKEN".to_string(), "secret".to_string())].into(), folder: None };
        let server = |n: &str, place| Server::new(n.into(), run(n), place, None);
        let list = vec![server("clay", cube_core::mcp::OWN), server("glaze", cube_core::mcp::Place::App("Cursor"))];
        a.panel.as_mut().unwrap().servers = list.clone();
        shows(&render(&a), &["mcp"], &["▸   clay", "Add a server"]);
        // Past the first tool, the last one is one up from it.
        press(&mut a, KeyCode::Up);
        shows(&render(&a), &["▸ mcp", "‹ Off ›", "Local servers run outside the sandbox.", "Detected servers: clay, glaze."], &[]);
        press(&mut a, KeyCode::Right);
        assert!(matches!(rx.try_recv(), Ok(Cmd::Config(c)) if c.tool_on(cube_core::mcp::NAME)));
        press(&mut a, KeyCode::Down);
        let clay = list[0].id();
        shows(&render(&a), &["▸   clay", "‹ Ask ›", "Testing runs this command outside the sandbox.", "clay serve · Environment: TOKEN", "Enter test", "Del remove"], &["allowed by YOLO mode", "secret"]);
        press(&mut a, KeyCode::Right);
        assert!(matches!(rx.try_recv(), Ok(Cmd::Config(c)) if c.mcp_servers.get(&clay) == Some(&Level::Allow)));
        press(&mut a, KeyCode::Left);
        assert!(matches!(rx.try_recv(), Ok(Cmd::Config(c)) if c.mcp_servers.is_empty()));
        // Only Cube's own can be removed here.
        press(&mut a, KeyCode::Delete);
        shows(&render(&a), &["Remove clay from Cube?"], &[]);
        press(&mut a, KeyCode::Char('n'));
        press_keys(&mut a, [KeyCode::Down, KeyCode::Delete]);
        assert!(a.confirm.is_none());
        shows(&render(&a), &["Remove glaze in Cursor"], &["Del remove"]);
        // What came of connecting, and why it didn't.
        press(&mut a, KeyCode::Enter);
        let wait = Instant::now();
        while !a.tend_tried() && wait.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(10));
        }
        shows(&render(&a), &["Cursor · test failed", "Can’t find glaze"], &[]);
        a.tried.insert(clay, Tried::Done(Ok(14)));
        shows(&render(&a), &["Cube · test passed, 14 tools"], &[]);
        // What can't be a server stays to be corrected.
        press_keys(&mut a, [KeyCode::Down, KeyCode::Enter]);
        shows(&render(&a), &["Paste a server URL"], &["+ Add a server"]);
        a.paste("{\n \"a\": {}\n}");
        press(&mut a, KeyCode::Enter);
        shows(&render(&a), &["Add a command or URL for “a”", "\"a\": {} }"], &[]);
        press(&mut a, KeyCode::Esc);
        shows(&render(&a), &["+ Add a server"], &[]);
        given(&mut a, |c| c.yolo = true);
        shows(&render(&a), &["allowed by YOLO mode"], &[]);
        // Every row can be reached in a small window.
        for (i, says) in ["▸   clay", "▸   glaze", "▸   + Add"].iter().enumerate() {
            a.panel.as_mut().unwrap().sel = TOOLS.len() + i;
            let small = sized(&a, 70, 18);
            assert!(small.contains(says), "{small}");
        }
    }

    #[test]
    fn text_with_lines_is_edited_as_one() {
        let mut ed = Editor { lines: true, ..Editor::default() };
        ed.paste("one two\r\n\tthree\u{7}\n\nend\n");
        assert_eq!(ed.value(), "one two\n    three\n\nend\n");
        let shown = |ed: &Editor| ed.wrapped(8).0.iter().map(Line::to_string).collect::<Vec<_>>();
        // The space stands for the cursor.
        assert_eq!(shown(&ed), ["one two", "    ", "three", "", "end", " "]);
        let key = |ed: &mut Editor, code| ed.key(KeyEvent::from(code));
        for (up, at) in [(1, "end"), (2, ""), (3, "three")] {
            ed.at = ed.text.len();
            ed.move_rows(8, -up);
            assert_eq!(ed.text[ed.line()].iter().collect::<String>().trim(), at);
        }
        key(&mut ed, KeyCode::End);
        ed.key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        key(&mut ed, KeyCode::Enter);
        assert_eq!(ed.value(), "one two\n\n\n\nend\n", "only that line was cut");
        ed.move_rows(8, -9);
        assert_eq!((ed.at, shown(&ed)[0].as_str()), (0, "one two"));
        ed.move_rows(8, 9);
        assert_eq!(ed.at, ed.text.len());
        // Pasted elsewhere it stays on one line.
        let mut one = Editor::default();
        one.paste("a\nb");
        assert_eq!(one.value(), "a b");
    }

    #[test]
    fn up_and_down_keep_their_column() {
        let mut ed = Editor { lines: true, ..Editor::default() };
        ed.paste("abcdef\nx\n日本語\nghijkl");
        // From after the l: after the 語, as wide as six letters, and the x.
        for (by, to) in [(-1, 12), (-1, 8), (-1, 6), (-1, 0), (-1, 0), (1, 8), (1, 12), (1, 19), (1, 19)] {
            ed.move_rows(20, by);
            assert_eq!(ed.at, to, "{by}");
        }
        // Any other key starts from where the cursor is.
        ed.at = 8;
        ed.key(KeyEvent::from(KeyCode::Left));
        ed.move_rows(20, -1);
        assert_eq!(ed.at, 0);
        ed.key(KeyEvent::from(KeyCode::Right));
        ed.move_rows(20, 2);
        assert_eq!(ed.at, 9, "no half of a wide letter");
    }

    /// ↑ and ↓ move in the message, and from its start in the activity log.
    #[test]
    fn up_and_down_move_in_the_message() {
        let a = &mut app(Screen::Home);
        a.shared.lock().push_log(ambient::Entry { at: 1, more: Some("make --whole".into()), ..ambient::Entry::new("14:02:12", Kind::Shell, "make") });
        // Two rows of 36 columns.
        a.input.set("Sort the files in the folder @src/main by size.");
        let all = a.input.text.len();
        sized(a, 40, 30);
        let row = a.input.starts(36)[1];
        press(a, KeyCode::Up);
        assert_eq!(a.input.at, all - row);
        press(a, KeyCode::Up);
        assert!(a.input.at == 0 && a.expanded.is_none());
        press(a, KeyCode::Up);
        assert!(a.input.at == 0 && a.expanded.is_some());
        press(a, KeyCode::Down);
        assert!(a.input.at == 0 && a.expanded.is_none());
        press_keys(a, [KeyCode::Down, KeyCode::Down]);
        assert!(a.input.at == all && a.expanded.is_none());
        // On the way an `@` opens no list, which would keep the keys.
        a.input.set("Sort @src/main.rs and all the others by size.");
        a.input.at = a.input.starts(36)[1] + 8;
        press(a, KeyCode::Up);
        assert!(a.input.at == 8 && a.slash.shut && a.slash_list(&a.shared.lock()).0.is_empty());
        press(a, KeyCode::Up);
        assert_eq!(a.input.at, 0);
        // Empty, it leaves them to the log.
        a.input.set("");
        press(a, KeyCode::Up);
        assert!(a.expanded.is_some());
    }

    /// They scroll a long question until you write, and then move in the answer.
    #[test]
    fn up_and_down_move_in_an_answer() {
        let a = &mut app(Screen::Home);
        a.shared.lock().state = State::Question("Which file? ".repeat(200));
        shows(&sized(a, 60, 20), &[", ↑↓)"], &[]);
        press(a, KeyCode::Down);
        assert_eq!(a.asked.get_mut().top, 1);
        type_text(a, "Notes");
        shows(&sized(a, 60, 20), &[", PgUp PgDn)"], &[]);
        press(a, KeyCode::Up);
        assert!(a.reply.at == 0 && a.asked.get_mut().top == 1);
        press(a, KeyCode::Down);
        assert_eq!(a.reply.at, 5);
        press(a, KeyCode::PageUp);
        assert!(a.reply.at == 5 && a.asked.get_mut().top == 0);
    }

    /// Skills are written, changed, turned on and deleted in Settings, and the
    /// ones put there by hand show up.
    #[test]
    fn skills_are_managed_in_settings() {
        let (mut a, rx) = app_with(settings(Field::Skills));
        let folder = std::env::temp_dir().join(format!("cube-tui-skills-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        a.library = Library::at(folder.clone());
        let ctrl_s = KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL);
        let modes = |rx: &mpsc::Receiver<Cmd>| match rx.try_iter().last() {
            Some(Cmd::Config(c)) => c.skills,
            _ => panic!("no settings were sent"),
        };
        shows(&render(&a), &["▸ Skills", "None", "Enter open"], &[]);
        press_keys(&mut a, [KeyCode::Enter, KeyCode::Enter]);
        shows(&render(&a), &["▸ Name", "Description", "Instructions", "Ctrl+S save"], &["+ Add a skill"]);
        a.paste("Release Notes");
        press(&mut a, KeyCode::Enter);
        a.paste("Write release notes. Use when asked for them.");
        // Not without instructions.
        a.key(ctrl_s);
        shows(&render(&a), &["Enter instructions for this skill.", "▸ Description"], &[]);
        // Nor with a name that does something else.
        let form = |a: &mut App, name: &str| a.panel.as_mut().unwrap().form.as_mut().unwrap().fields[0].set(name);
        form(&mut a, "Diff");
        a.key(ctrl_s);
        shows(&render(&a), &["/diff is already a command"], &[]);
        form(&mut a, "Release Notes");
        press(&mut a, KeyCode::Tab);
        a.paste("Read the log.\nGroup by kind.");
        press_keys(&mut a, [KeyCode::Enter, KeyCode::Char('x')]);
        shows(&render(&a), &["▸ Instructions  Read the log.", "Group by kind."], &[]);
        a.key(ctrl_s);
        assert_eq!(modes(&rx), [("release-notes".to_string(), Mode::Needed)].into());
        shows(&render(&a), &["▸ release-notes  ‹ When needed ›", "about 8 tokens", "Write release notes.", "Added release-notes", "Del delete"], &[]);
        press(&mut a, KeyCode::Right);
        assert_eq!(modes(&rx)["release-notes"], Mode::Always);
        // Changed, it stays as it was set, under its new name.
        press(&mut a, KeyCode::Enter);
        press_keys(&mut a, [KeyCode::BackTab, KeyCode::BackTab, KeyCode::Char('2')]);
        press(&mut a, KeyCode::Esc);
        shows(&render(&a), &["release-notes2", "Esc again to discard"], &[]);
        a.key(ctrl_s);
        assert_eq!(modes(&rx), [("release-notes2".to_string(), Mode::Always)].into());
        assert!(std::fs::read_to_string(folder.join("release-notes2/SKILL.md")).unwrap().ends_with("\n\nRead the log.\nGroup by kind.\nx\n"));
        // Nothing to lose: Esc closes it at once.
        press_keys(&mut a, [KeyCode::Enter, KeyCode::Esc]);
        shows(&render(&a), &["+ Add a skill"], &[]);
        press_keys(&mut a, [KeyCode::Enter, KeyCode::Char('y'), KeyCode::Esc, KeyCode::Esc]);
        assert!(a.panel.as_ref().unwrap().form.is_none());
        // By hand: off, whatever it says. One too long can't be on Always.
        for (name, text) in [("by-hand", "---\nname: by-hand\ndescription: d\nmetadata:\n  cube-needs: agents\n---\n".to_string() + &"long ".repeat(2_000)), ("broken", "no head".into())] {
            std::fs::create_dir(folder.join(name)).unwrap();
            std::fs::write(folder.join(name).join("SKILL.md"), text).unwrap();
        }
        press_keys(&mut a, [KeyCode::Esc, KeyCode::Enter]);
        shows(&render(&a), &["▸ by-hand", "‹ Off ›", "needs agents", "Enable agents in Settings › Tools"], &["broken"]);
        press(&mut a, KeyCode::Left);
        shows(&render(&a), &["by-hand exceeds the 8 kB limit for Always"], &[]);
        assert!(rx.try_recv().is_err());
        press(&mut a, KeyCode::Up);
        shows(&render(&a), &["▸ + Add a skill", "broken — SKILL.md must start", "Imported skills are off by default."], &[]);
        press_keys(&mut a, [KeyCode::Up, KeyCode::Delete]);
        shows(&render(&a), &["Delete skill release-notes2?"], &[]);
        press(&mut a, KeyCode::Char('y'));
        assert!(modes(&rx).is_empty() && !folder.join("release-notes2").exists());
        shows(&render(&a), &["Deleted release-notes2"], &["Write release notes"]);
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// The list says that a skill takes a request, and that is sent as a
    /// message with the skill's name.
    #[test]
    fn a_skill_takes_a_request() {
        let (a, _rx) = app_with(Screen::Home);
        let skill = |name: &str| Choice::Skill(name.into(), format!("About {name}."));
        let found = [skill("code-review"), skill("quarterly-release-notes")];
        let mut t = Terminal::new(TestBackend::new(110, 6)).unwrap();
        t.draw(|f| a.draw_slash(f, f.area(), &found, 0)).unwrap();
        let out = format!("{}", t.backend());
        shows(&out, &["/code-review [request]", "/quarterly-release-notes [request]  About quarterly-release-notes."], &[]);
        let at = |about: &str| out.lines().find_map(|l| l.find(about)).unwrap();
        assert_eq!(at("About code-review."), at("About quarterly-release-notes."));
        assert_eq!(commands::parse("/code-review the last commit"), Parsed::Message);
        assert_eq!(skills::named("/code-review the last commit"), Some("code-review"));
    }

    /// Long instructions scroll by the page and the wheel, and no key that
    /// leaves them loses them at once.
    #[test]
    fn a_long_skill_is_scrolled_and_not_lost() {
        let (mut a, _rx) = app_with(settings(Field::Skills));
        let folder = std::env::temp_dir().join(format!("cube-tui-long-skill-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        a.library = Library::at(folder.clone());
        let lines: Vec<String> = (0..200).map(|i| format!("line {i}.")).collect();
        a.library.save(None, "long", "d", &lines.join("\n")).unwrap();
        press_keys(&mut a, [KeyCode::Enter, KeyCode::Enter]);
        shows(&render(&a), &["line 0."], &["line 40."]);
        let mut seen = 0;
        while !render(&a).contains("line 199.") {
            press(&mut a, KeyCode::PageDown);
            seen += 1;
            assert!(seen < 100, "it gets to the end");
        }
        assert!(seen > 3, "a page at a time");
        (0..seen + 1).for_each(|_| press(&mut a, KeyCode::PageUp));
        shows(&render(&a), &["line 0."], &["line 199."]);
        let at = Position { x: 40, y: a.opt_list.borrow().area.y };
        for down in [true, false] {
            (0..20).for_each(|_| a.wheel(at, down));
            assert_eq!(render(&a).contains("line 0."), !down);
        }
        // Nothing to lose yet.
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert!(!a.key(ctrl_c));
        press(&mut a, KeyCode::Char('x'));
        assert!(a.key(ctrl_c));
        shows(&render(&a), &["Ctrl+C again to quit without saving", "xline 0."], &[]);
        // Another key takes that back, and the one for Esc is its own.
        press(&mut a, KeyCode::Char('y'));
        assert!(a.key(ctrl_c));
        press(&mut a, KeyCode::Esc);
        assert!(a.panel.as_ref().unwrap().form.is_some() && a.key(ctrl_c) && !a.key(ctrl_c));
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// All four answers to a server's call can be read in a small window, and
    /// the one for the tool gets through.
    #[test]
    fn a_servers_tool_can_be_allowed_alone() {
        let (mut a, rx) = app_with(Screen::Home);
        a.shared.lock().pending = Some(Approval { id: 7, scope: ambient::ApprovalScope::McpCall, question: "Let clay run look?\nmax_size: 512".into(), agent: None });
        for (width, height) in [(110, 30), (60, 16)] {
            shows(&sized(&a, width, height), &["Let clay run look?", "Allow once", "This tool for this session", "All tools on this server for this session", "Decline"], &[]);
        }
        settle(&a);
        press(&mut a, KeyCode::Char('t'));
        assert!(matches!(rx.try_recv(), Ok(Cmd::Answer(7, 't'))));
    }

    /// One key turns it on and off, and it shows on every screen while
    /// commands or MCP servers can run. While they can't, the row says what to
    /// turn on first.
    #[test]
    fn yolo_mode_is_a_setting_and_shows() {
        let (mut a, rx) = app_with(settings(Field::Yolo));
        let no_shell = |a: &mut App| {
            given(a, |c| c.set_tool(cube_core::tools::NAME, false));
            let was = a.cfg.clone();
            let out = render(a);
            shows(&out, &[], &[" YOLO  ", "‹", "←→ Enter"]);
            // The row itself says what to enable.
            shows(out.lines().find(|l| l.contains("▸ YOLO mode")).unwrap(), &["Enable shell or mcp in Tools"], &[]);
            press_keys(a, [KeyCode::Left, KeyCode::Right, KeyCode::Enter]);
            assert!(a.cfg == was && rx.try_recv().is_err());
        };
        no_shell(&mut a);
        given(&mut a, |c| c.set_tool(cube_core::tools::NAME, true));
        shows(&render(&a), &["▸ YOLO mode", "All set to", "‹ Off ›", "←→ Enter"], &[" YOLO  "]);
        press(&mut a, KeyCode::Right);
        assert!(matches!(rx.try_recv(), Ok(Cmd::Config(c)) if c.yolo));
        shows(&render(&a), &[" YOLO  ", "Not used in YOLO mode"], &["All set to"]);
        a.screen = Screen::Home;
        shows(&render(&a), &[" YOLO  "], &[]);
        given(&mut a, |c| c.set_tool(cube_core::tools::NAME, false));
        shows(&render(&a), &[], &[" YOLO  "]);
        // It is for MCP servers, too: without the shell it shows and turns off.
        given(&mut a, |c| c.set_tool(cube_core::mcp::NAME, true));
        shows(&render(&a), &[" YOLO  "], &[]);
        a.screen = settings(Field::Yolo);
        shows(&render(&a), &["▸ YOLO mode", "‹ On ›"], &[]);
        press(&mut a, KeyCode::Left);
        assert!(matches!(rx.try_recv(), Ok(Cmd::Config(c)) if !c.yolo));
        press(&mut a, KeyCode::Left);
        assert!(matches!(rx.try_recv(), Ok(Cmd::Config(c)) if c.yolo));
        given(&mut a, |c| c.set_tool(cube_core::mcp::NAME, false));
        a.screen = settings(Field::Yolo);
        no_shell(&mut a);
        given(&mut a, |c| c.set_tool(cube_core::tools::NAME, true));
        press(&mut a, KeyCode::Left);
        assert!(matches!(rx.try_recv(), Ok(Cmd::Config(c)) if !c.yolo));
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
    fn deleting_a_security_rule_asks_about_that_one() {
        let mut a = app(settings(Field::Security));
        given(&mut a, |c| c.security_rules = ["One", "Two"].map(|name| Rule { name: name.into(), pattern: name.into(), ..Rule::default() }).into());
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

    /// Press keys, drawing before each and at the end.
    fn go(a: &mut App, (width, height): (u16, u16), codes: &[KeyCode]) {
        for &code in codes {
            sized(a, width, height);
            press(a, code);
        }
        sized(a, width, height);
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
        let added = ["http://a:9000/v1", "http://b:9000/v1"];
        given(&mut a, |c| (c.endpoint, c.added_endpoints) = (PRESETS[0].url.into(), added.map(String::from).to_vec()));
        open_part(&mut a, Role::Cube, Part::Endpoint);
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
    fn api_key_is_typed_hidden_and_shown_by_its_end() {
        let mut a = at_part(Role::Cube, Part::ApiKey);
        press(&mut a, KeyCode::Enter);
        type_text(&mut a, "sk-secret-1234");
        shows(&render(&a), &["••••••••••••••"], &["secret"]);
        press(&mut a, KeyCode::Enter);
        assert_eq!(a.cfg.api_key().0, "sk-secret-1234");
        let shown = render(&a);
        assert!(shown.contains("Saved (••••1234)") && !shown.contains("secret") && a.perms.key == KeySource::Settings, "{shown}");
        assert_eq!(a.flash.as_ref().map(|f| f.0.as_str()), Some("API key saved"), "a new key isn't a new endpoint");
    }

    #[test]
    fn effort_command_sets_the_reasoning_effort_directly() {
        let (mut a, rx) = app_with(Screen::Home);
        // Bare `/effort` opens the level list instead of sending anything.
        run(&mut a, "/effort");
        assert_eq!(a.input.value(), "/effort ");
        shows(&render(&a), &["Reasoning effort (type part of a level)", "/effort default", "/effort high"], &[]);
        // A partial level is completed from the list, then set.
        type_text(&mut a, "h");
        press(&mut a, KeyCode::Enter);
        assert_eq!(a.cfg.options().reasoning.as_deref(), Some("high"));
        assert_eq!(a.flash.as_ref().map(|f| f.0.as_str()), Some("Reasoning effort set to high"));
        assert!(a.input.value().is_empty());
        assert!(matches!(rx.try_recv(), Ok(Cmd::Config(c)) if c.options().reasoning.as_deref() == Some("high")));
        // `default` clears it again, back to the provider's own level.
        run(&mut a, "/effort DEFAULT");
        assert_eq!(a.cfg.options().reasoning, None);
        assert_eq!(a.flash.as_ref().map(|f| f.0.as_str()), Some("Reasoning effort set to provider default"));
        // A level the protocol takes, typed in full, is set as typed.
        run(&mut a, "/effort xhigh");
        assert_eq!(a.cfg.options().reasoning.as_deref(), Some("xhigh"));
        // Clicking a level fills it in, and Enter then sets it.
        a.input = Editor::new("/effort ");
        tap(&mut a, "/effort low");
        assert_eq!(a.input.value(), "/effort low");
        press(&mut a, KeyCode::Enter);
        assert_eq!(a.cfg.options().reasoning.as_deref(), Some("low"));
        // The level in use is marked in the list.
        a.input = Editor::new("/effort ");
        assert!(render(&a).contains(&format!("{} /effort low", cube_core::os::YES)), "current level not marked");
        // Tab fills the selected level in, and Enter sets it.
        press_keys(&mut a, [KeyCode::Down; 4]);
        press(&mut a, KeyCode::Tab);
        assert_eq!(a.input.value(), "/effort medium");
        press(&mut a, KeyCode::Enter);
        assert_eq!(a.cfg.options().reasoning.as_deref(), Some("medium"));
        // Extra words after a level are ignored, as the list filters on the first word.
        run(&mut a, "/effort high extra");
        assert_eq!(a.cfg.options().reasoning.as_deref(), Some("high"));
    }

    #[test]
    fn effort_levels_follow_the_protocol_and_can_be_navigated() {
        let (mut a, _rx) = app_with(Screen::Home);
        // Default endpoint is OpenAI-compatible: all six levels, plus default.
        a.input = Editor::new("/effort ");
        shows(&render(&a), &["/effort default", "/effort none", "/effort minimal", "/effort low", "/effort medium", "/effort high", "/effort xhigh"], &[]);
        // Down to `high` and Enter sets it.
        press_keys(&mut a, [KeyCode::Down; 5]);
        press(&mut a, KeyCode::Enter);
        assert_eq!(a.cfg.options().reasoning.as_deref(), Some("high"));
        // On Anthropic's Messages protocol only its levels are offered.
        given(&mut a, |c| c.endpoint = "https://api.anthropic.com/v1/messages".into());
        a.input = Editor::new("/effort ma");
        shows(&render(&a), &["/effort max"], &["/effort none", "/effort minimal"]);
        press(&mut a, KeyCode::Enter);
        assert_eq!(a.cfg.options().reasoning.as_deref(), Some("max"));
        // A level Anthropic does not take is refused and stays to correct.
        run(&mut a, "/effort none");
        assert_eq!(a.cfg.options().reasoning.as_deref(), Some("max"));
        assert_eq!(a.input.value(), "/effort none");
        assert!(a.flash.as_ref().is_some_and(|f| f.0.contains("Anthropic doesn’t take “none”")), "{:?}", a.flash);
    }
}
