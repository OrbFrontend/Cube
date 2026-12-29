//! `cube rehearse`: plays every state Cube has to a connected app (a desktop
//! pet), with no engine, model or clicks behind it, and says how the app
//! behaved. It is the real app socket, so the app can't tell the difference.

use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use cube_core::ambient::{self, Approval, ApprovalScope, Character, Cmd, Entry, Handle, Kind, Notice, State};
use cube_core::clock;
use cube_core::config::Config;
use cube_core::subagent::{Computer, Doing, Shown};
use cube_host::{Settings, Voice, serve};
use platform::{ax, input};

/// How long a person gets to click something.
const PATIENCE: Duration = Duration::from_secs(60);
/// How often the pointer and the app in front are checked.
const TICK: Duration = Duration::from_millis(100);

enum Verdict {
    Pass,
    Fail(String),
    CantTell(String),
}
use Verdict::{CantTell, Fail, Pass};

struct Rehearsal {
    cube: Handle,
    sent: Receiver<Cmd>,
    /// Where the pointer was on the app's window.
    met: Vec<(f64, f64)>,
    /// What was playing when the app took focus.
    focused: Option<String>,
    playing: String,
}

/// Run it. Err when the app failed a check, or there was none.
pub fn run() -> Result<(), String> {
    let (cube, sent) = ambient::channel();
    let mut r = Rehearsal { cube, sent, met: vec![], focused: None, playing: String::new() };
    let serving = r.open()?;
    println!("Playing Cube at {}. Start your pet, or wait for it to connect.", serve::path().display());
    if !r.connected(PATIENCE) {
        return Err("No app connected".into());
    }
    // Its hello may come a moment after it connects.
    r.wait(Duration::from_secs(1), |_| false);
    let mut checks = vec![("Shows replies, questions and approvals itself", r.shows())];

    r.play(State::Ready("Cube doesn’t have the screen".into()), "without the screen", 2);
    r.play(State::Watching, "watching", 2);
    r.play(State::Looking("the window"), "looking", 2);
    r.play(State::Thinking, "thinking", 2);
    r.play(State::Running("cargo test".into()), "running a shell command", 2);
    r.say("This is a reply from Cube.");
    r.play(State::Watching, "a reply", 4);
    r.faces();

    r.cube.shared.lock().pending = Some(Approval { id: 1, scope: ApprovalScope::ShellCommand, question: "Run this shell command?\ncargo test (a rehearsal: nothing happens)".into(), agent: None });
    r.start(State::Approval, "an approval · answer it on the pet, and leave the pointer there");
    let answer = r.wait(PATIENCE, |c| matches!(c, Cmd::Answer(1, _)));
    r.cube.shared.lock().pending = None;
    checks.push(("Answers an approval", if answer { Pass } else { CantTell("nobody answered it".into()) }));

    r.start(State::Acting, "acting · clicks go through the pet");
    // The app hears of it within a few hundredths of a second.
    r.wait(Duration::from_millis(500), |_| false);
    checks.push(("Lets clicks through while Cube is acting", r.lets_clicks_through()));
    r.wait(Duration::from_secs(3), |_| false);

    let question = "Which app should I use? (a rehearsal)";
    r.start(State::Question(question.into()), "a question · answer or dismiss it on the pet");
    r.say(question);
    // Typing takes focus, as it should.
    let before = r.focused.take();
    let answer = r.wait(PATIENCE, |c| matches!(c, Cmd::Reply(..)));
    r.wait(Duration::from_secs(1), |_| false);
    r.focused = before;
    checks.push(("Answers a question", if answer { Pass } else { CantTell("nobody answered it".into()) }));

    r.agents();

    r.cube.pause.set(true, "the rehearsal");
    r.play(State::Paused("the rehearsal".into()), "paused", 2);
    r.cube.pause.set(false, "");
    r.play(State::Held("The screen is locked".into()), "held", 2);

    println!("  Cube restarts");
    drop(serving);
    r.wait(Duration::from_secs(2), |_| false);
    let _serving = r.open()?;
    r.cube.shared.lock().state = State::Watching;
    let back = r.connected(Duration::from_secs(15));
    checks.push(("Connects again after Cube restarts", if back { Pass } else { Fail("it didn't within 15 seconds".into()) }));
    r.play(State::Watching, "watching", 2);

    checks.push(("Never takes focus, except to type", r.focused.take().map_or(Pass, |when| Fail(format!("it had focus during: {when}")))));
    report(&checks)
}

fn report(checks: &[(&str, Verdict)]) -> Result<(), String> {
    println!();
    for (what, verdict) in checks {
        match verdict {
            Pass => println!("  pass        {what}"),
            Fail(why) => println!("  FAIL        {what}: {why}"),
            CantTell(why) => println!("  can't tell  {what}: {why}"),
        }
    }
    let failed = checks.iter().filter(|(_, v)| matches!(v, Fail(_))).count();
    if failed > 0 { Err(format!("\n{failed} of {} checks failed", checks.len())) } else { Ok(()) }
}

impl Rehearsal {
    /// Open the app socket. Tried for two seconds: the one before may still
    /// be closing.
    fn open(&self) -> Result<serve::Serving, String> {
        let until = Instant::now() + Duration::from_secs(2);
        loop {
            let voice = Voice::idle(self.cube.clone());
            let settings = Settings::in_memory(self.cube.clone(), voice.clone(), &Config::default());
            let opened = serve::open(self.cube.clone(), voice, settings);
            if opened.is_ok() || Instant::now() > until {
                return opened;
            }
            std::thread::sleep(TICK);
        }
    }

    fn connected(&mut self, patience: Duration) -> bool {
        let until = Instant::now() + patience;
        while self.cube.frontends.lock().unwrap().is_empty() && Instant::now() < until {
            std::thread::sleep(TICK);
        }
        !self.cube.frontends.lock().unwrap().is_empty()
    }

    fn shows(&self) -> Verdict {
        let apps = self.cube.frontends.lock().unwrap();
        let Some(app) = apps.first() else { return Fail("it left".into()) };
        let missing: Vec<&str> = [(Notice::Reply, "reply"), (Notice::Question, "question"), (Notice::Approval, "approval")]
            .into_iter()
            .filter(|(n, _)| !app.shows.contains(n))
            .map(|(_, name)| name)
            .collect();
        if missing.is_empty() { Pass } else { Fail(format!("its hello leaves out {} in \"shows\", so Cube sends notifications too", missing.join(", "))) }
    }

    fn say(&self, text: &str) {
        self.cube.shared.lock().push_log(Entry::new(ambient::clock(), Kind::Tell, text));
    }

    /// Say who the app is, and a reply with each of its expressions: what a
    /// model would pick from.
    fn faces(&mut self) {
        let found = self.cube.frontends.lock().unwrap().iter().rev().find_map(|f| f.character.clone().map(|c| (c, f.speaks)));
        let Some((Character { name, persona, expressions }, speaks)) = found else {
            println!("  no character in its hello: Cube talks as itself");
            return;
        };
        let voice = if speaks { "speaks for itself" } else { "leaves speaking to Cube" };
        println!("  its character: {name} · {} characters of persona · {} expressions · {voice}", persona.chars().count(), expressions.len());
        self.cube.shared.lock().character = Some(name);
        for face in expressions {
            let reply = Entry::new(ambient::clock(), Kind::Tell, format!("This is my {face} face."));
            self.cube.shared.lock().push_log(Entry { expression: Some(face.clone()), ..reply });
            self.play(State::Watching, &format!("a reply, {face}"), 3);
        }
    }

    /// Two background agents: one acts while the other waits for the
    /// computer, then both end.
    fn agents(&mut self) {
        let agent = |name: &str, task: &str, doing| Shown { name: name.into(), task: task.into(), doing, since: clock::now_ms(), turns: 4, cost: 0.02, context: Some((12_400, 128_000)) };
        {
            let mut s = self.cube.shared.lock();
            s.agents = vec![agent("mail-search", "Find the invoices in Mail", Doing::Acting), agent("price-check", "Compare three prices", Doing::Waiting("the computer".into()))];
            s.computer = Some(Computer { agent: Some("mail-search".into()), why: "reading the invoice list".into(), since: ambient::clock(), waiting: vec!["price-check".into()] });
            s.push_log(Entry { agent: Some("mail-search".into()), ..Entry::new(ambient::clock(), Kind::Info, "has the computer: reading the invoice list") });
        }
        // Clicks go through the app while an agent acts too.
        self.play(State::Acting, "two background agents, one on the computer", 3);
        {
            let mut s = self.cube.shared.lock();
            for a in &mut s.agents {
                a.doing = Doing::Ended(cube_core::subagent::Status::Finished);
            }
            s.computer = None;
            s.push_log(Entry { agent: Some("mail-search".into()), ..Entry::new(ambient::clock(), Kind::Agent, "mail-search finished: found 3 invoices") });
        }
        self.play(State::Watching, "both finished", 2);
        self.cube.shared.lock().agents.clear();
    }

    fn start(&mut self, state: State, what: &str) {
        println!("  {what}");
        self.playing = what.into();
        self.cube.shared.lock().state = state;
    }

    fn play(&mut self, state: State, what: &str, secs: u64) {
        self.start(state, what);
        self.wait(Duration::from_secs(secs), |_| false);
    }

    /// Watch the app for this long, or until it sends what is waited for
    /// (true then).
    fn wait(&mut self, time: Duration, done: impl Fn(&Cmd) -> bool) -> bool {
        let until = Instant::now() + time;
        while Instant::now() < until {
            let came = self.sent.recv_timeout(TICK);
            self.look();
            if came.is_ok_and(|c| done(&c)) {
                return true;
            }
        }
        false
    }

    /// Note whether the app has focus, and whether the pointer is on it.
    fn look(&mut self) {
        let pids = self.pids();
        if ax::frontmost_pid().is_ok_and(|p| pids.contains(&p)) {
            self.focused.get_or_insert_with(|| self.playing.clone());
        }
        let (x, y) = input::cursor_location();
        if self.met.last() != Some(&(x, y)) && ax::app_at(x, y).is_some_and(|p| pids.contains(&p)) {
            self.met.push((x, y));
        }
    }

    fn pids(&self) -> Vec<i32> {
        self.cube.frontends.lock().unwrap().iter().filter_map(|f| f.pid).collect()
    }

    /// Whether a click where the app took them before now reaches another.
    fn lets_clicks_through(&self) -> Verdict {
        let pids = self.pids();
        if self.met.is_empty() {
            return CantTell("the pointer was never seen on the pet".into());
        }
        // The last ones: the pet may have been dragged since the others.
        match self.met.iter().rev().take(20).find(|&&(x, y)| ax::app_at(x, y).is_some_and(|p| pids.contains(&p))) {
            Some((x, y)) => Fail(format!("a click at {x:.0},{y:.0} would still land on it")),
            None => Pass,
        }
    }
}
