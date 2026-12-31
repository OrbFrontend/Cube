//! Cube’s terminal UI, ambient and task modes, and desktop diagnostics.

use std::io::{IsTerminal, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

mod commands;
mod diffs;
mod markdown;
#[cfg(windows)]
mod paste;
mod select;
mod rehearse;
mod tui;
mod update;
mod voice;

use cube_core::config::Role;
use cube_core::access::{self, Privilege};
use cube_core::{agent, ambient, clock, config, sessions, skills, tools};
#[cfg(not(target_os = "macos"))]
use cube_core::os;
use platform::ax::{self, Node, WalkOptions};
use platform::screen::WindowInfo;

const USAGE: &str = r#"Cube operates desktop apps through screenshots, accessibility, and input.

Getting started
{START}
  2. Run cube, press Tab for Settings, and choose an endpoint, API key and model
     under Model.
  3. Type what you want done, or run one task: cube agent "rename the files on my Desktop by date"

Usage
  cube                       Open the terminal UI in a new session (also cube --new)
  cube --resume [ID]         Continue the session ID, or choose one
  cube sessions              List the saved sessions
  cube mcp                   List servers and access settings
  cube mcp SERVER            Connect and list tools
  cube mcp SERVER TOOL       Show the tool's input schema
  cube mcp SERVER TOOL JSON  Run the tool. Pass '{}' for no arguments.
                             SERVER accepts a name, URL or quoted command.
                             Direct MCP commands skip approval prompts.
  cube --version             Print Cube's version
  cube update [--check]      Update Cube, or only check for an update
  cube ambient [--app] [--paused] [--new | --resume ID] [MESSAGE...]
                             Run the watcher with activity on stderr.
                             It continues the last session, or the one you choose.
                             Send messages on stdin, one per line.
                             While a question or approval is open, stdin answers it.
                             --paused starts paused when saved messages exist.
                             --app is for an app that starts Cube and talks to it at
                             cube.sock: Cube quits when its stdin closes.
  cube agent [OPTIONS] GOAL...
                             Run a task in the top app window outside Cube’s terminal.
                             Cube can switch apps.

Task options
  --screen                   Capture one full display at a time
  --allow-cursor             Let Cube borrow your pointer
  --human-cursor             The same, moving it the way a hand would
  --model ID                 Set the model ID
  --code                     Enable shell commands
  --mcp                      Enable MCP tools for this task
  --allow LIST               Grant shell permissions for this task, e.g. --allow read,network
                             Choose from write, read, network, desktop and env.
  --workdir DIR              Start shell commands in DIR, not the current directory
  --steps N                  Limit model turns (default 15)
  --save DIR                 Save task screenshots
  A goal that starts with -- goes in quotes.

Model requests go to the endpoint, key and model in Settings (Tab in the TUI).
Unset there, they use CUBE_LLM_URL (else llama.cpp on this machine), the
endpoint's usual key variable (OPENROUTER_API_KEY, ANTHROPIC_API_KEY,
OPENAI_API_KEY, GEMINI_API_KEY) or CUBE_API_KEY, and CUBE_MODEL. cube agent
uses only Settings, never these variables; --model overrides the model for one task. Background agents can
have an endpoint and model of their own.{SETUP}

Voice
  cube hear [FILE.wav]       Print what TinyASR hears: what you say now (until you
                             pause), or a 16-bit WAV. The first use downloads it (about 40 MB).
  cube speak TEXT...         Say TEXT in the voice set in Settings
  In the TUI, Ctrl+T talks to Cube instead of typing; Speak replies says its replies aloud.

Apps (a desktop pet, a voice loop, a script)
  cube rehearse              Play every state to a connected app and check how it behaves.
                             Needs no model; nothing is clicked. A pet to start from: examples/pet
  They connect to a running cube or cube ambient at cube.sock: in Cube's settings
  folder on macOS, and on Linux in $XDG_RUNTIME_DIR/cube (else the settings folder).
  On Windows it is the named pipe \\.\pipe\cube-USERNAME. Protocol: examples/README.md.

Debug mode
  CUBE_DEBUG=1 keeps the last 50 looks: each screenshot sent to the model, with the
  conversation and its reply, in the looks folder in Cube's settings folder. Builds
  from source do so unless CUBE_DEBUG=0; releases don't, to spare your disk.

Desktop inspection
  cube shot [TARGET] [--window ID|TITLE] [--zoom x,y,x2,y2] FILE.jpg
                             Save a window screenshot
  cube shot --display N [--zoom x,y,x2,y2] FILE.jpg
                             Save a display screenshot
  --zoom x,y,x2,y2           Use top-left and bottom-right corners in screenshot pixels
  cube displays              List display numbers for --display
  cube windows               List window IDs, process IDs, and bounds
  cube at X Y                Identify apps at a desktop coordinate
  cube ax trust              Check accessibility access
  cube ax dump [TARGET] [--tree | --json] [--menus] [--web] [--depth N]
                             List visible interactive controls. --tree and --json show the snapshot.
                             --web requests a browser accessibility tree.
  cube ax info [TARGET] PATH
                             Show an accessibility element
  cube ax press [TARGET] PATH [--action AXPress]
                             Run an accessibility action
  cube type [TARGET] TEXT    Send text to the target app
  cube key [TARGET] COMBO [--hold SECS]
                             Send a shortcut to the target app, held down SECS (0–30)

Target options
  --app NAME                 Select a running app by name
  --pid PID                  Select a process by ID
  --delay SECS               Wait before choosing the active app
  With no target option, Cube uses the active app.
  PATH is a dotted child path from ax dump, or '#identifier' when the app provides one."#;

#[cfg(target_os = "linux")]
const START: &str = "  1. Run cube setup to switch on what Cube needs and check this desktop.";
#[cfg(target_os = "linux")]
const PLATFORM_USAGE: &str = r#"

Linux setup
  cube setup                 Enable accessibility and check desktop access
  cube grant-capture         Register this executable for KWin window capture
  cube pause                 Toggle pause in the running Cube"#;

#[cfg(windows)]
const START: &str = "  1. Run cube setup to check what Cube can reach.";
#[cfg(windows)]
const PLATFORM_USAGE: &str = r#"

Windows setup
  cube setup                 Check accessibility, capture, input, and the shell
  cube permissions           List the files and folders whose permissions have entries
                             of Cube's, which open them to its shell commands only
  cube permissions --remove [PATH...]
                             Take the entries off, off all of them or off PATH.
                             Do this before you delete Cube."#;

#[cfg(target_os = "macos")]
const START: &str = "  1. Allow your terminal app in System Settings › Privacy & Security under\n     Accessibility, Screen Recording and Input Monitoring.";
#[cfg(target_os = "macos")]
const PLATFORM_USAGE: &str = "";

fn usage() -> String {
    USAGE.replace("{START}", START).replace("{SETUP}", PLATFORM_USAGE)
}

struct Args {
    rest: Vec<String>,
}

impl Args {
    fn flag(&mut self, name: &str) -> bool {
        let at = self.rest.iter().position(|a| a == name);
        at.map(|i| self.rest.remove(i)).is_some()
    }
    /// An option's value. One left without a value is an error, never the
    /// default: `--pid` with nothing after it must not act on the app in front.
    fn opt(&mut self, name: &str) -> Result<Option<String>, String> {
        let Some(i) = self.rest.iter().position(|a| a == name) else { return Ok(None) };
        self.rest.remove(i);
        if i < self.rest.len() { Ok(Some(self.rest.remove(i))) } else { Err(format!("{name} needs a value")) }
    }
    /// A number option: one that isn't a number is an error, never the default.
    fn num<T: std::str::FromStr>(&mut self, name: &str) -> Result<Option<T>, String> {
        self.opt(name)?.map(|v| v.parse().map_err(|_| format!("{name} expects a number, not '{v}'"))).transpose()
    }
    /// Refuse an option left over once the known ones are taken: a typo
    /// must not become part of a goal or a message.
    fn no_options(&self) -> Result<(), String> {
        match self.rest.iter().find(|a| a.starts_with("--")) {
            Some(o) => Err(format!("Unknown option {o}. Run cube --help for the options.")),
            None => Ok(()),
        }
    }
    /// Refuse anything left over, for commands that take nothing more.
    fn done(&self) -> Result<(), String> {
        match self.rest.first() {
            Some(a) => Err(format!("Unexpected argument '{a}'. Run cube --help for usage.")),
            None => Ok(()),
        }
    }
}

/// The trailing X Y (0–1000 grid on the front window).
fn grid_point(a: &mut Args) -> Result<(f64, f64), String> {
    let y = a.rest.pop().and_then(|v| v.parse().ok()).ok_or("missing Y")?;
    let x = a.rest.pop().and_then(|v| v.parse().ok()).ok_or("missing X")?;
    Ok((x, y))
}

fn target_pid(a: &mut Args) -> Result<i32, String> {
    if let Some(p) = a.opt("--pid")? {
        return p.parse().map_err(|_| format!("Expected a process ID for --pid, got {p:?}"));
    }
    if let Some(name) = a.opt("--app")? {
        return ax::pid_for_app(&name).ok_or(format!("No running app named {name:?}"));
    }
    if let Some(d) = a.opt("--delay")? {
        let delay = d.parse().ok().and_then(|secs| Duration::try_from_secs_f64(secs).ok())
            .ok_or_else(|| format!("Expected a nonnegative number of seconds for --delay, got {d:?}"))?;
        eprintln!("Switch to the target app. Cube will select it in {} s.", delay.as_secs_f64());
        std::thread::sleep(delay);
    }
    ax::frontmost_pid().map_err(|e| e.to_string())
}

/// The trailing X Y, on the target app's front window: the app, the window,
/// and the point in global coordinates.
fn window_point(a: &mut Args) -> Result<(i32, WindowInfo, (f64, f64)), String> {
    let (x, y) = grid_point(a)?;
    let pid = target_pid(a)?;
    let win = platform::screen::front_window(pid).ok_or("no on-screen window")?;
    let at = platform::screen::to_global(win.bounds, x, y);
    Ok((pid, win, at))
}

fn line(n: &Node) -> String {
    let mut s = format!("[{}] {}", n.path, n.role);
    if let Some(sr) = &n.subrole {
        s += &format!("/{sr}");
    }
    if let Some(l) = n.label() {
        s += &format!(" {l:?}");
    }
    if let Some(id) = &n.identifier {
        s += &format!(" #{id}");
    }
    if let Some(f) = n.frame {
        s += &format!(" @{:.0},{:.0} {:.0}x{:.0}", f.x, f.y, f.w, f.h);
    }
    if n.enabled == Some(false) {
        s += " (disabled)";
    }
    if !n.actions.is_empty() {
        let acts: Vec<&str> = n.actions.iter().map(|a| a.trim_start_matches("AX")).collect();
        s += &format!(" {{{}}}", acts.join(","));
    }
    s
}

fn print_tree(n: &Node, depth: usize) {
    println!("{}{}", "  ".repeat(depth), line(n));
    n.children.iter().for_each(|c| print_tree(c, depth + 1));
}

fn in_terminal() -> bool {
    std::io::stdout().is_terminal() && std::io::stdin().is_terminal()
}

fn run() -> Result<(), String> {
    let mut a = Args { rest: std::env::args().skip(1).collect() };
    if a.rest.is_empty() {
        if !in_terminal() {
            return Err(usage());
        }
        // On disk only once you say something (`sessions::Store`).
        return tui::run(ambient::Session::New, false);
    }
    if matches!(a.rest[0].as_str(), "--new" | "--resume") {
        let new = a.flag("--new");
        let choose = a.rest == ["--resume"];
        let session = if choose { ambient::Session::Last } else { session(new, &mut a)? };
        if !choose {
            a.no_options().and_then(|_| a.done())?;
        }
        if !in_terminal() {
            return Err("Cube's terminal UI needs a terminal. Use cube ambient without one.".into());
        }
        return tui::run(session, choose);
    }
    let sub = a.rest.remove(0);
    if matches!(sub.as_str(), "--version" | "-V" | "version") {
        // Release builds get the release's tag (.github/workflows/release.yml).
        println!("cube {}", update::version());
        return Ok(());
    }
    if matches!(sub.as_str(), "--help" | "-h" | "help") || a.rest.len() == 1 && matches!(a.rest[0].as_str(), "--help" | "-h") {
        println!("{}", usage());
        return Ok(());
    }
    match sub.as_str() {
        // Run by the watcher once a Cube has ended (`platform::left`).
        #[cfg(target_os = "macos")]
        platform::left::STOP if a.rest.len() == 1 => {
            platform::left::stop(&a.rest[0]);
        }
        "ambient" => ambient_cmd(a)?,
        "sessions" => a.done().map(|_| list_sessions())?,
        "agent" => agent_cmd(a)?,
        "mcp" => mcp_cmd(a)?,
        "click" => click(a)?,
        "menu" => menu(a)?,
        "hover" => hover(a)?,
        "scroll" => scroll(a)?,
        "type" | "key" => type_or_key(&sub, a)?,
        "watch" => watch(a)?,
        "ghost" => ghost()?,
        "ocr" => ocr(a)?,
        "hear" => voice::hear_cmd(a.rest.first().map(String::as_str))?,
        "speak" => voice::speak_cmd(&a.rest.join(" "))?,
        "rehearse" => a.done().and_then(|_| rehearse::run())?,
        "update" => {
            let check = a.flag("--check");
            a.no_options().and_then(|_| a.done()).and_then(|_| update::command(check))?
        }
        #[cfg(not(target_os = "macos"))]
        "setup" => a.done().and_then(|_| setup())?,
        #[cfg(windows)]
        "permissions" => permissions(a)?,
        #[cfg(target_os = "linux")]
        "grant-capture" => a.done().and_then(|_| grant_capture())?,
        #[cfg(target_os = "linux")]
        "pause" => {
            a.done()?;
            // Presses the pause shortcut of the running Cube: bind a key to this.
            if platform::shortcuts::send_pause() == 0 {
                return Err("No running Cube session found".into());
            }
        }
        "front" => {
            // Bring the app's window to the front (debug).
            let pid = target_pid(&mut a)?;
            eprintln!("pid {pid} in front: {}", ax::bring_to_front(pid));
        }
        "windows" => {
            for w in platform::screen::windows() {
                println!("{:>6} pid {:>6} @{:.0},{:.0} {:.0}x{:.0}", w.id, w.pid, w.bounds.x, w.bounds.y, w.bounds.w, w.bounds.h);
            }
        }
        "at" => {
            // Global points: which app a click there reaches (debug).
            let (x, y) = grid_point(&mut a)?;
            let pid = ax::app_at(x, y);
            let top = platform::screen::topmost_at(x, y).map(|w| w.pid);
            println!("accessibility: {:?} {:?} · window list: {:?} {:?}", pid, pid.and_then(ax::app_name), top, top.and_then(ax::app_name));
        }
        "displays" => {
            for (i, d) in platform::screen::displays().iter().enumerate() {
                println!("{} · id {} · {} · @{:.0},{:.0}", i + 1, d.id, d.describe(), d.bounds.x, d.bounds.y);
            }
        }
        "shot" => shot(a)?,
        "ax" => ax_cmd(a)?,
        _ => return Err(format!("Unknown command '{sub}'. Run cube --help for the commands.")),
    }
    Ok(())
}

/// The session `--new` or `--resume ID` names; one that can't be opened is an
/// error here, before anything starts.
fn session(new: bool, a: &mut Args) -> Result<ambient::Session, String> {
    let id = a.opt("--resume")?;
    match id {
        Some(_) if new => Err("Use --new or --resume, not both".into()),
        Some(id) if !sessions::root().join(&id).is_dir() => Err(format!("There is no session {id}. Run cube sessions to list them.")),
        Some(id) => Ok(ambient::Session::Id(id)),
        None if new => Ok(ambient::Session::New),
        None => Ok(ambient::Session::Last),
    }
}

/// `cube sessions`: the last used first.
fn list_sessions() {
    let all = sessions::list(&sessions::root());
    if all.is_empty() {
        println!("No saved sessions.");
    }
    for s in all {
        let open = if s.held { "(open) " } else { "" };
        println!("{:<24} {}  {:>8}  {open}{}", s.id, clock::stamp(s.used), sessions::size(s.bytes), s.title);
    }
}

/// `cube mcp [SERVER [TOOL [JSON]]]`: which servers there are, or a call by hand.
fn mcp_cmd(a: Args) -> Result<(), String> {
    use cube_core::mcp;
    let cfg = config::Config::load();
    let words: Vec<&str> = a.rest.iter().map(String::as_str).collect();
    let (server, tool, args) = match words[..] {
        [] => {
            let (all, notes) = mcp::find();
            for s in &all {
                let from = if let mcp::Place::Project(_) = s.place { "This project".into() } else { s.from() };
                println!("{:<18} {:<6} {from:<15} {}", s.name, cfg.mcp_level(s).label(), s.shown().0);
            }
            if all.is_empty() {
                println!("No MCP servers found.");
            }
            println!("\nServer settings: {}", mcp::own_file().display());
            if !cfg.tool_on(mcp::NAME) {
                println!("To let Cube use MCP, turn on mcp in Settings › Tools.");
            }
            notes.iter().for_each(|n| eprintln!("{n}"));
            return Ok(());
        }
        [server] => (server, None, None),
        [server, tool] => (server, Some(tool), None),
        [server, tool, args] => (server, Some(tool), Some(args)),
        _ => return Err("Usage: cube mcp [SERVER [TOOL [JSON]]]. Quote the JSON object as one argument.".into()),
    };
    println!("{}", mcp::by_hand(&cfg, server, tool, args)?);
    Ok(())
}

/// `cube ambient [--app] [--paused] [--new | --resume ID] [MESSAGE...]`:
/// always-on mode without the TUI.
fn ambient_cmd(mut a: Args) -> Result<(), String> {
    let app = a.flag("--app");
    let paused = a.flag("--paused");
    let new = a.flag("--new");
    let session = session(new, &mut a)?;
    a.no_options()?;
    let mut cfg = config::Config::load();
    skills::start(&mut cfg);
    if app {
        return for_an_app(cfg, &a.rest.join(" "), ambient::Start { paused, session, app: platform::session::parent_pid(), ..Default::default() });
    }
    if let Some(e) = cfg.not_ready() {
        return Err(e);
    }
    let (host, link) = cube_host::start(&cfg);
    let release = update::check();
    std::thread::spawn(move || release.iter().for_each(|r| eprintln!("{}", r.available())));
    let cube = host.cube.clone();
    cube.say(&a.rest.join(" "))?;
    // What Cube shows goes to stderr, from what it writes in `shared`.
    let done = Arc::new(AtomicBool::new(false));
    let printed = Arc::new(AtomicU64::default());
    let printer = {
        let (shared, done, printed) = (cube.shared.clone(), done.clone(), printed.clone());
        std::thread::spawn(move || {
            let mut echo = Echo { printed, ..Echo::default() };
            let mut version = 0;
            loop {
                let last = done.load(Ordering::SeqCst);
                if shared.version() != version {
                    let s = shared.lock();
                    version = shared.version();
                    eprint!("{}", echo.news(&s));
                }
                if last {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        })
    };
    // Each line on stdin is a message to Cube, the answer to its question,
    // or, while an approval is open, the answer to that.
    std::thread::spawn(move || {
        for line in std::io::stdin().lines().map_while(Result::ok) {
            let pending = cube.shared.lock().pending.as_ref().map(|a| a.id);
            let sent = match pending {
                // The one you read may have gone, and another come up.
                Some(id) if !cube.question_open() && printed.load(Ordering::SeqCst) != id => Err("Another request just came up. Read it, then answer.".into()),
                Some(id) if !cube.question_open() => cube.answer(id, approval_key(&line)),
                _ => cube.input(&line),
            };
            if let Err(e) = sent {
                eprintln!("{e}");
            }
        }
        cube.shared.lock().input_closed = true;
    });
    // stdin may close: `host` keeps the engine's commands open, so approvals
    // then wait out their two minutes.
    // A connected app may change the settings to some it can't run with: it
    // waits for the next ones.
    ambient::run_until_quit(cfg, &link, &ambient::Start { paused, session, ..Default::default() });
    done.store(true, Ordering::SeqCst);
    let _ = printer.join();
    drop(host);
    Ok(())
}

/// How long quitting waits for the engine to stop on its own.
const QUIT_GRACE: Duration = Duration::from_secs(5);

/// `cube ambient --app`: Cube as a part of an app that starts it, and talks to
/// it over the socket alone. It runs without a key too, so the app can set one,
/// and quits once its stdin closes: with the app, however that ends.
fn for_an_app(cfg: config::Config, message: &str, start: ambient::Start) -> Result<(), String> {
    let (host, link) = cube_host::start(&cfg);
    // The app would talk to the other Cube, and nobody to this one.
    if let Some(why) = host.refused() {
        return Err(why.into());
    }
    let (cube, voice) = (host.cube.clone(), host.voice.clone());
    cube.say(message)?;
    std::thread::spawn(move || {
        let _ = std::io::copy(&mut std::io::stdin(), &mut std::io::sink());
        // The app that read stderr is gone as well: writing there would end Cube at once.
        tui::redirect_stderr();
        cube.quit();
        std::thread::sleep(QUIT_GRACE);
        voice.end();
        eprintln!("The engine didn't stop within {} s of quitting; exiting anyway.", QUIT_GRACE.as_secs());
        exit(1)
    });
    ambient::run_until_quit(cfg, &link, &start);
    drop(host);
    Ok(())
}

/// The key a line typed at an approval stands for: the line is the key
/// (an empty line declines). Anything longer is no key at all, so "stop"
/// can't pass for `s`, allowing shell commands for the session.
fn approval_key(line: &str) -> char {
    match line.trim() {
        "" => 'n',
        key => key.parse().unwrap_or('\0'),
    }
}

/// What `cube ambient` has printed so far.
#[derive(Default)]
struct Echo {
    /// Log entries before this number are printed.
    seen: u64,
    asked: Option<ambient::Approval>,
    /// The number of the approval printed last.
    printed: Arc<AtomicU64>,
    question: bool,
}

impl Echo {
    /// What's new since the last call: log lines, then how to answer an
    /// approval or a question that just opened.
    fn news(&mut self, s: &ambient::Shared) -> String {
        let mut out = String::new();
        for (_, e) in s.entries_from(self.seen).filter(|(_, e)| !e.restored && e.kind != ambient::Kind::Thought) {
            let agent = e.agent.as_ref().filter(|_| e.kind != ambient::Kind::Agent).map(|a| format!("{a}: ")).unwrap_or_default();
            out += &format!("{} {:<7} {agent}{}\n", e.clock, e.kind.label(), e.text);
        }
        self.seen = s.log_end();
        if s.pending != self.asked {
            if let Some(a) = &s.pending {
                self.printed.store(a.id, Ordering::SeqCst);
                let mins = ambient::APPROVAL_TIMEOUT.as_secs() / 60;
                out += &format!("\n{}\n{}\nRequest expires after {mins} min\n", a.question, a.scope.choices().iter().map(|(key, label)| format!("[{key}] {label}")).collect::<Vec<_>>().join("  "));
            }
            self.asked = s.pending.clone();
        }
        let question = matches!(s.state, ambient::State::Question(_));
        if question && !self.question {
            out += "Type your answer or press Enter to dismiss.\n";
        }
        self.question = question;
        out
    }
}

/// `cube agent [OPTIONS] GOAL...`: works in the window in front, re-chosen every turn.
fn agent_cmd(mut a: Args) -> Result<(), String> {
    let human_cursor = a.flag("--human-cursor");
    let allow_cursor = a.flag("--allow-cursor") || human_cursor;
    let screen = a.flag("--screen");
    let save_dir = a.opt("--save")?.map(std::path::PathBuf::from);
    let code_on = a.flag("--code");
    let mcp = a.flag("--mcp");
    let allow = a.opt("--allow")?;
    let workdir = a.opt("--workdir")?.map(std::path::PathBuf::from);
    let model = a.opt("--model")?;
    let max_turns = a.num("--steps")?.unwrap_or(15);
    a.no_options()?;
    let goal = a.rest.join(" ");
    if goal.trim().is_empty() {
        return Err("Enter a goal after cube agent. Run cube --help for task options.".into());
    }
    // Tasks use what Settings shows, not the environment.
    let mut cfg = config::Config { settings_only: true, ..config::Config::load() };
    skills::start(&mut cfg);
    if let Some(m) = model {
        cfg.set_model(Role::Cube, &m);
    }
    if let Some(e) = cfg.not_ready() {
        return Err(e);
    }
    let mut access = cfg.access(Arc::default());
    if let Some(list) = &allow {
        if !code_on {
            return Err("Use --code to enable shell commands before using --allow.".into());
        }
        for name in list.split(',').map(str::trim) {
            let Some(p) = Privilege::ALL.into_iter().find(|p| access::name(*p) == name) else {
                return Err(format!("--allow {name}: expected {}", Privilege::ALL.map(access::name).join(", ")));
            };
            access.levels.set(p, access::Level::Allow);
        }
    }
    for note in cfg.shell_access.notes.iter().chain(&cfg.shell_also.notes).filter(|_| code_on) {
        eprintln!("Shell access · {note}");
    }
    let console = Arc::new(agent::Terminal { home: agent::home_pid() });
    let code = if code_on {
        let start = match workdir {
            Some(d) => Some(std::fs::create_dir_all(&d).and_then(|()| std::path::absolute(&d)).map_err(|e| format!("--workdir {}: {e}", d.display()))?),
            None => tools::launched(),
        };
        let asks = console.clone();
        let ask_host: access::AskHost = Arc::new(move |q, over| asks.choose_until(q, &ambient::CHOICES, over));
        let access = access::Access { works_in: start.clone(), ask_host: Some(ask_host), ..access };
        Some(tools::Tools::new(config::scratch(&config::dir()), false)?.with(access).starting_in(start))
    } else {
        None
    };
    cube_core::secrets::use_rules(&cfg.rules());
    let guard = cube_core::security::Guard::new(&cfg.rules());
    for e in &guard.errors {
        eprintln!("Security rule not in use · {e}");
    }
    let mcp = mcp.then(|| cube_core::mcp::ForTask::new(cfg.clone()));
    let on: Vec<&str> = [("computer", true), (tools::NAME, code.is_some()), (cube_core::mcp::NAME, mcp.is_some())].iter().filter(|t| t.1).map(|t| t.0).collect();
    let always = skills::always(&skills::Library::own().read().0, &cfg, &on, &guard);
    let opts = agent::Options { allow_cursor, human_cursor, code, mcp, always, scope: if screen { agent::Scope::Displays } else { agent::Scope::Window }, guard: Arc::new(guard) };
    let ended = agent::run(&goal, max_turns, save_dir, opts, cfg.client(), console.clone());
    let left = platform::session::left_running();
    if !left.is_empty() {
        use agent::Console;
        let q = format!("Commands left these running:\n  {}\nStop them?", left.join("\n  "));
        // No answer stops them, as does ending any other way.
        if console.choose(&q, &[('s', "Stop them"), ('l', "Leave them running")]) == 'l' {
            platform::session::leave_running();
        }
    }
    ended
}

/// Avoid reopening a failed input portal just to restore an unmoved cursor.
fn restore_if_moved(bx: f64, by: f64) {
    let (x, y) = platform::input::cursor_location();
    if bx.is_finite() && by.is_finite() && x.is_finite() && y.is_finite() && (x, y) != (bx, by) {
        platform::input::warp(bx, by);
    }
}

/// `cube click [TARGET] X Y [--global] [--no-window] [--borrow-focus]`
/// (0–1000 grid on the front window; debug).
fn click(mut a: Args) -> Result<(), String> {
    let global = a.flag("--global");
    let no_window = a.flag("--no-window");
    let borrow_focus = a.flag("--borrow-focus");
    let (pid, win, (gx, gy)) = window_point(&mut a)?;
    if !no_window {
        platform::input::set_target_window(win.id);
    }
    if let Some((_, n)) = ax::pressable_at(pid, gx, gy) {
        eprintln!("AX control at point: {} {:?}", n.role, n.label());
    }
    let route = if global { platform::input::Route::Global } else { platform::input::Route::Pid(pid) };
    let t = Instant::now();
    let prev = if borrow_focus { ax::frontmost_pid().ok() } else { None };
    let focus_wait = Duration::from_millis(std::env::var("CUBE_FOCUS_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(60));
    if borrow_focus {
        ax::set_frontmost(pid, true).map_err(|e| e.to_string())?;
        std::thread::sleep(focus_wait);
        eprintln!("frontmost before click: {:?} (target {pid})", ax::frontmost_pid());
    }
    let (bx, by) = platform::input::cursor_location();
    let result = ax::keep_focus(|| {
        let result = platform::input::click(route, gx, gy, platform::input::Button::Left, 1);
        if global {
            restore_if_moved(bx, by);
        }
        result
    });
    let (ax_, ay_) = platform::input::cursor_location();
    eprintln!("cursor before {bx:.0},{by:.0} after {ax_:.0},{ay_:.0}");
    if borrow_focus {
        std::thread::sleep(focus_wait);
        if let Some(p) = prev.filter(|p| *p != pid) {
            let _ = ax::set_frontmost(p, true);
        }
        eprintln!("Temporary focus lasted {} ms", t.elapsed().as_millis());
    }
    result?;
    eprintln!("clicked {route:?} at global {gx:.0},{gy:.0} (window {})", win.id);
    Ok(())
}

/// `cube menu [TARGET] "Edit > Select All" [--focus]` · `cube menu [TARGET] --list` (debug).
fn menu(mut a: Args) -> Result<(), String> {
    let list = a.flag("--list");
    let focus = a.flag("--focus");
    let want = if list { String::new() } else { a.rest.pop().ok_or("missing menu path")? };
    let pid = target_pid(&mut a)?;
    let t = Instant::now();
    let items = ax::menu_items(pid);
    eprintln!("{} menu commands in {} ms", items.len(), t.elapsed().as_millis());
    if list {
        for i in &items {
            let key = i.cmd_char.as_deref().map(|c| format!("  [mods {} key {c:?}]", i.cmd_mods)).unwrap_or_default();
            println!("{}{}{key}", i.path, if i.enabled { "" } else { " (disabled)" });
        }
        return Ok(());
    }
    let pressed = if focus {
        let (path, waited) = ax::press_menu_active(pid, &want)?;
        eprintln!("app ready after {waited} ms");
        path
    } else {
        let item = ax::find_menu(&items, &want).ok_or(format!("no menu command {want:?}"))?;
        item.press().map_err(|e| e.to_string())?;
        item.path.clone()
    };
    eprintln!("pressed {pressed:?}");
    Ok(())
}

/// `cube hover [TARGET] X Y [--human]` (0–1000 grid on the front window; holds
/// 1 s, then puts the cursor back; debug).
fn hover(mut a: Args) -> Result<(), String> {
    let human = a.flag("--human");
    let (_, win, (gx, gy)) = window_point(&mut a)?;
    let before = platform::input::cursor_location();
    if human {
        platform::watch::start();
        let (t, since) = (Instant::now(), platform::watch::now());
        let went = platform::input::glide(gx, gy);
        eprintln!("glided for {} ms · your input meanwhile: {}", t.elapsed().as_millis(), platform::watch::user_input_since(since));
        went?;
    }
    let was = platform::input::hover(gx, gy)?;
    let was = if human { before } else { was };
    std::thread::sleep(Duration::from_secs(1));
    if human {
        platform::input::glide_back(was.0, was.1)?;
    } else {
        platform::input::warp(was.0, was.1);
    }
    eprintln!("hovered global {gx:.0},{gy:.0} (window {}), cursor back at {:.0},{:.0}", win.id, was.0, was.1);
    Ok(())
}

/// `cube scroll [TARGET] X Y DY` (0–1000 grid on the front window; DY
/// pixels, positive scrolls content down).
fn scroll(mut a: Args) -> Result<(), String> {
    let dy: i32 = a.rest.pop().ok_or("missing DY")?.parse().map_err(|_| "DY must be an integer")?;
    let (_, win, (gx, gy)) = window_point(&mut a)?;
    let (bx, by) = platform::input::cursor_location();
    let result = platform::input::scroll(platform::input::Route::Global, gx, gy, dy);
    restore_if_moved(bx, by);
    result?;
    eprintln!("scrolled dy={dy} at global {gx:.0},{gy:.0} (window {})", win.id);
    Ok(())
}

/// `cube type [TARGET] TEXT` · `cube key [TARGET] COMBO [--hold SECS]`.
fn type_or_key(sub: &str, mut a: Args) -> Result<(), String> {
    let hold = if sub == "key" { a.num::<f64>("--hold")?.unwrap_or(0.0) } else { 0.0 };
    if !(0.0..=30.0).contains(&hold) {
        return Err("--hold takes seconds from 0 to 30".into());
    }
    let text = a.rest.pop().ok_or("missing TEXT/COMBO")?;
    let pid = target_pid(&mut a)?;
    let t = Instant::now();
    if sub == "type" {
        platform::input::type_text(pid, &text)?;
        eprintln!("Text input requested for process {pid} · {} characters · {} ms", text.chars().count(), t.elapsed().as_millis());
    } else {
        platform::input::key_combo(pid, &text, Duration::from_secs_f64(hold))?;
        eprintln!("Shortcut {text:?} requested for process {pid} · {} ms", t.elapsed().as_millis());
    }
    Ok(())
}

/// `cube watch [SECS]`: report what the event tap sees (debug).
fn watch(a: Args) -> Result<(), String> {
    let secs: u64 = a.rest.first().and_then(|v| v.parse().ok()).unwrap_or(5);
    let ok = platform::watch::start();
    let t0 = platform::watch::now();
    eprintln!("tap started: {ok}");
    std::thread::sleep(Duration::from_secs(secs));
    eprintln!("click: {:?} · key: {} · any input: {} · esc: {}", platform::watch::user_click_since(t0),
        platform::watch::user_key_since(t0), platform::watch::user_input_since(t0), platform::watch::cancelled());
    Ok(())
}

/// `cube ghost`: glide the ghost between a few points on the main display (demo).
fn ghost() -> Result<(), String> {
    let mut o = platform::overlay::Overlay::new().ok_or("overlay needs the main thread")?;
    for (i, (x, y)) in [(700.0, 400.0), (1100.0, 500.0), (900.0, 700.0)].into_iter().enumerate() {
        o.show(x, y, if i == 2 { "Cube · using your cursor" } else { "Cube · pressing a control" }, i == 2);
        o.pulse();
        platform::overlay::pump(0.5);
    }
    o.hide();
    Ok(())
}

/// `cube ocr FILE`: the text marks the model would get.
fn ocr(a: Args) -> Result<(), String> {
    let file = a.rest.first().ok_or("missing FILE")?;
    let bytes = std::fs::read(file).map_err(|e| e.to_string())?;
    let t = Instant::now();
    let marks = platform::ocr::recognize(&bytes)?;
    for (i, m) in marks.iter().enumerate() {
        let (cx, cy) = m.center();
        println!("t{} {:?} at ({cx:.0},{cy:.0}) conf {:.2}", i + 1, m.text, m.confidence);
    }
    eprintln!("{} marks in {} ms", marks.len(), t.elapsed().as_millis());
    Ok(())
}

/// What Cube added to the permissions of files and folders, listed or taken off.
#[cfg(windows)]
fn permissions(mut a: Args) -> Result<(), String> {
    let remove = a.flag("--remove");
    a.no_options()?;
    let own = config::dir();
    if !remove {
        a.done()?;
        let all = access::opened(&own);
        all.iter().for_each(|p| println!("{}", p.display()));
        if all.is_empty() {
            println!("Cube has not changed the permissions of any files or folders.");
        }
        return Ok(());
    }
    let named = a.rest.iter().map(|p| platform::sandbox::canonical(p.as_ref()).or_else(|_| std::path::absolute(p)).map_err(|e| format!("{p}: {e}")));
    let named = named.collect::<Result<Vec<_>, _>>()?;
    let done = access::restore(&own, &if named.is_empty() { access::opened(&own) } else { named }, &|| false);
    let mut failed = 0;
    for (p, result) in &done {
        match result {
            Ok(true) => println!("{} {}", os::YES, p.display()),
            Ok(false) => println!("- {} isn't there any more. If you moved it, name its new place after --remove", p.display()),
            Err(e) => {
                failed += 1;
                println!("{} {e}", os::NO);
            }
        }
    }
    if failed > 0 { Err(format!("{failed} of {} could not be done", done.len())) } else { Ok(()) }
}

/// `cube setup`: switch on what Cube needs (KDE may show dialogs).
#[cfg(not(target_os = "macos"))]
fn setup() -> Result<(), String> {
    eprintln!("Checking accessibility, screen capture, input control, and the pause shortcut.");
    let mut all = true;
    for (ok, what, fix) in platform::session::setup() {
        all &= ok;
        println!("{} {what}", if ok { os::YES } else { os::NO });
        if !ok && !fix.is_empty() {
            println!("    {fix}");
        }
    }
    let cfg = config::Config::load();
    let source = cfg.api_key().1;
    let key = source != config::KeySource::Missing;
    let model = cfg.model();
    println!("{} Endpoint {}", os::YES, cfg.endpoint());
    println!("{} {}", if key { os::YES } else { os::NO }, source.describe());
    if source == config::KeySource::Missing
        && let Some(p) = cube_llm::route::preset(&cfg.endpoint())
    {
        println!("    or set {}. Make one at {}", p.key_var, p.keys_page);
    }
    // Tasks never read the environment: a key found only there isn't theirs.
    if matches!(source, config::KeySource::Env(_)) {
        println!("    cube agent needs the key saved in Settings › Model (Tab in cube)");
    }
    match cfg.missing_model(Role::Cube) {
        None => println!("{} Model {model}", os::YES),
        Some(e) => println!("{} No model\n    {e}", os::NO),
    }
    // Cube works without it: said, but not counted as missing.
    let role = Role::Agents;
    if cfg.tool_on(cube_core::subagent::TOOL) && !cfg.agents_follow() {
        match cfg.not_ready_of(role) {
            None => println!("{} {} {} at {}", os::YES, role.label(), cfg.model_of(role), cfg.endpoint_of(role)),
            Some(e) => println!("{} {}\n    {e}", os::NO, role.label()),
        }
    }
    println!("Settings and logs: {}", config::dir().display());
    let ready = key && !model.is_empty();
    if all {
        println!("Next: run cube and {}.", if ready { "tell it what to do" } else { "press Tab to finish Settings" });
    }
    if all && ready { Ok(()) } else { Err(format!("Setup checks flagged the items marked {}", os::NO)) }
}

/// `cube grant-capture` (the user's opt-in: Cube only prints this command).
#[cfg(target_os = "linux")]
fn grant_capture() -> Result<(), String> {
    println!("{}", platform::session::grant_capture()?);
    // KWin may need a moment to see the refreshed service cache.
    for _ in 0..10 {
        if platform::screen::kwin_capture_allowed() {
            println!("✓ KWin granted window capture. Running sessions check again within a minute.");
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    Err("Sign out and back in to refresh KWin’s desktop entries, then run cube setup to check window capture.".into())
}

/// Save a window or display, optionally zoomed as the model would see it.
fn shot(mut a: Args) -> Result<(), String> {
    let file = a.rest.pop().ok_or("missing FILE")?;
    let corners = a.opt("--zoom")?.map(|s| {
        let error = "expected --zoom x,y,x2,y2 in screenshot pixels";
        let values = s.split(',').map(|n| n.trim().parse::<f64>()).collect::<Result<Vec<_>, _>>().map_err(|_| error)?;
        <[f64; 4]>::try_from(values).map_err(|_| error)
    }).transpose()?;
    let zoom = |bounds| corners.map(|c| platform::screen::Zoom::from_whole(bounds, agent::MAX_SIDE, c)).transpose();
    let save = |f: &platform::screen::Frame| -> Result<usize, String> {
        let jpeg = platform::screen::jpeg(f)?;
        std::fs::write(&file, &jpeg).map_err(|e| e.to_string())?;
        Ok(jpeg.len() / 1024)
    };
    if let Some(n) = a.opt("--display")? {
        let ds = platform::screen::displays();
        let d = n.parse::<usize>().ok().and_then(|n| ds.get(n.checked_sub(1)?)).ok_or(format!("Run cube displays to find a display number. Got {n:?}."))?;
        let t = Instant::now();
        let hidden = agent::own_pids(agent::home_pid());
        let f = match zoom(d.bounds)? {
            Some(z) => z.crop(&platform::screen::display_source(d, &hidden)?, agent::MAX_SIDE)?,
            None => platform::screen::capture_display(d, &hidden, agent::MAX_SIDE)?,
        };
        let kb = save(&f)?;
        eprintln!("display {n} ({}) → {}x{} px, {kb} KB, {} ms", d.describe(), f.width, f.height, t.elapsed().as_millis());
        return Ok(());
    }
    let window = a.opt("--window")?;
    let pid = target_pid(&mut a)?;
    // Same choice as the agent: the AX main window, not just any window of the pid.
    let win = platform::screen::pick_window(pid, window.as_deref(), ax::main_window_frame(pid)).ok_or("no on-screen window")?;
    let t = Instant::now();
    let f = match zoom(win.bounds)? {
        Some(z) => z.crop(&platform::screen::capture_source(&win)?, agent::MAX_SIDE)?,
        None => platform::screen::capture(&win, agent::MAX_SIDE)?,
    };
    let kb = save(&f)?;
    eprintln!("window {} {:?} @{:.0},{:.0} {:.0}x{:.0} pt → {}x{} px, {kb} KB, {} ms",
        win.id, win.title.unwrap_or_default(), win.bounds.x, win.bounds.y, win.bounds.w, win.bounds.h,
        f.width, f.height, t.elapsed().as_millis());
    Ok(())
}

/// `cube ax trust|dump|info|press …`
fn ax_cmd(mut a: Args) -> Result<(), String> {
    let cmd = if a.rest.is_empty() { String::new() } else { a.rest.remove(0) };
    match cmd.as_str() {
        "trust" => println!("Accessibility access · {}", if ax::is_trusted() { "available" } else { "required" }),
        "dump" => {
            let tree = a.flag("--tree");
            let json = a.flag("--json");
            let web = a.flag("--web");
            let mut opts = WalkOptions { include_menus: a.flag("--menus"), ..Default::default() };
            if let Some(d) = a.opt("--depth")? {
                opts.max_depth = d.parse().map_err(|_| "Expected a nonnegative depth for --depth")?;
            }
            let pid = target_pid(&mut a)?;
            if web {
                let (electron, chromium) = ax::wake_web_accessibility(pid);
                eprintln!("web AX: AXManualAccessibility={electron} AXEnhancedUserInterface={chromium}");
                std::thread::sleep(Duration::from_millis(500));
            }
            let snap = ax::snapshot(pid, &opts).map_err(|e| e.to_string())?;
            if json {
                println!("{}", serde_json::to_string_pretty(&snap).unwrap());
            } else if tree {
                print_tree(&snap.root, 0);
            } else {
                for n in snap.root.interactive() {
                    println!("{}", line(n));
                }
            }
            eprintln!(
                "pid {} · {} nodes · {} visible interactive elements · {} ms{}",
                snap.pid,
                snap.nodes_visited,
                snap.root.interactive().len(),
                snap.elapsed_ms,
                if snap.truncated { " · snapshot truncated" } else { "" }
            );
        }
        "info" | "press" => {
            let action = a.opt("--action")?.unwrap_or_else(|| "AXPress".into());
            let path = a.rest.pop().ok_or("missing PATH")?;
            let pid = target_pid(&mut a)?;
            let node = ax::describe(pid, &path).map_err(|e| e.to_string())?;
            println!("{}", line(&node));
            if cmd == "press" {
                ax::perform(pid, &path, &action).map_err(|e| e.to_string())?;
                println!("performed {action}");
            }
        }
        _ => return Err(format!("Unknown command 'cube ax {cmd}'. Run cube --help for the ax commands.")),
    }
    Ok(())
}

/// End Cube now. On macOS and Linux a usual exit first runs the destructors of
/// ONNX Runtime's C++ globals, under a thread that may still be loading a model
/// (`platform::ocr::prepare` at start): quitting then crashed. Windows ends the
/// other threads first.
fn exit(code: i32) -> ! {
    #[cfg(unix)]
    unsafe { libc::_exit(code) };
    #[cfg(not(unix))]
    std::process::exit(code)
}

fn main() {
    // Die quietly on a closed pipe (`cube ax dump | head`) instead of panicking.
    #[cfg(unix)]
    unsafe { libc::signal(libc::SIGPIPE, libc::SIG_DFL) };
    // Before an update by another Cube can replace the file.
    let _ = cube_dirs::exe();
    platform::init();
    let code = match run() {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("{e}");
            1
        }
    };
    let _ = std::io::stdout().flush();
    exit(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Ending Cube runs nothing registered for exit, which is where C++ globals
    /// are destroyed. The test starts itself as the Cube that ends.
    #[cfg(unix)]
    #[test]
    fn exits_without_exit_handlers() {
        const ENDS: &str = "CUBE_TEST_EXIT";
        extern "C" fn handler() {
            unsafe { libc::_exit(99) }
        }
        if std::env::var_os(ENDS).is_some() {
            assert_eq!(unsafe { libc::atexit(handler) }, 0);
            exit(7);
        }
        let ended = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tests::exits_without_exit_handlers"])
            .env(ENDS, "1")
            .output()
            .unwrap();
        assert_eq!(ended.status.code(), Some(7), "{ended:?}");
    }

    #[test]
    fn an_approval_answer_is_the_whole_line() {
        assert_eq!(approval_key(" Y "), 'Y');
        assert_eq!(approval_key(""), 'n');
        assert_eq!(approval_key("stop"), '\0', "never s");
        assert_eq!(approval_key("sure"), '\0');
    }
}
