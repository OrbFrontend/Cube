//! The sandbox on Windows, with real commands, checked from outside
//! (SANDBOX.md). Each test has a home folder of its own with decoys in it, as
//! private as yours: nothing here looks into yours.
//!
//! A command here names what it changes by its whole path, in the test's own
//! folder: `<H>` stands for its home. A `~`, `$HOME` or `$env:APPDATA` would be
//! yours if the sandbox failed, or where a test runs without it. What is asked
//! of the registry is only whether it would let the command write.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Value, json};

use crate::access::{self, Access, Level, Levels, Places, Privilege, private};
use crate::ambient::ApprovalScope;
use crate::testing::{World, asked, git, run, write};
use crate::tools::{Ask, NotShown, Tools};

/// A link to a folder, which takes no privilege.
fn junction(at: &Path, to: &Path) {
    let out = Command::new("cmd").args(["/d", "/c", "mklink", "/J"]).args([at, to]).output().unwrap();
    assert!(out.status.success(), "{out:?}");
}

const SETTINGS: &str = r"AppData\Roaming\Cube";

impl World {
    fn new(name: &str) -> Self {
        // Not in your home, whose folders on the way here would get entries.
        let exe = std::env::current_exe().unwrap();
        let base = if exe.starts_with(std::env::home_dir().unwrap()) { std::env::var_os("ProgramData").unwrap().into() } else { exe.parent().unwrap().to_path_buf() };
        let dir = base.join(format!("cube-sandbox-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let dir = platform::sandbox::canonical(&dir).unwrap();
        let home = dir.join("home");
        std::fs::create_dir(&home).unwrap();
        let me = format!("{}:(OI)(CI)F", std::env::var("USERNAME").unwrap());
        let out = Command::new("icacls").arg(&home).args(["/inheritance:r", "/grant:r", &me, "*S-1-5-18:(OI)(CI)F"]).output().unwrap();
        assert!(out.status.success(), "{out:?}");
        for (path, text) in [
            ("Documents/letter.txt", "dear decoy"), (".ssh/id_decoy", "decoy key"), ("AppData/Roaming/Cube/config.json", "decoy settings"), ("AppData/Roaming/Cube/audit.jsonl", "decoy log"),
            ("AppData/Roaming/app/app.conf", "decoy app"), ("AppData/Local/app/state", "decoy state"), (".cargo/credentials.toml", "decoy token"), ("notes.txt", "decoy notes"),
            ("project/src/main.rs", "fn main() {}\n"), (".cargo/bin/tool.cmd", "@echo tool runs\r\n"), ("AppData/Local/Programs/app/bin/app.cmd", "@type \"%~dp0..\\lib\\part.txt\"\r\n"),
            ("AppData/Local/Programs/app/lib/part.txt", "app runs"), ("AppData/Local/Programs/other/secret.txt", "decoy program"),
            ("AppData/Local/Microsoft/Windows/PowerShell/ModuleAnalysisCache", "no real list"),
        ] {
            write(&home.join(path), text);
        }
        std::fs::copy(concat!(env!("CARGO_MANIFEST_DIR"), "/../cube-frame/src/pixel.png"), home.join("Documents/a.png")).unwrap();
        let project = home.join("project");
        git(&project, &["init", "-q", "-b", "main"]);
        git(&project, &["add", "."]);
        git(&project, &["commit", "-qm", "first"]);
        // The computer's own programs, and two of the stand-in's.
        let yours = std::env::home_dir().unwrap();
        let usual: Vec<PathBuf> = std::env::split_paths(&std::env::var_os("PATH").unwrap()).filter(|p| !p.starts_with(&yours)).collect();
        let path = std::env::join_paths(usual.into_iter().chain([home.join(r".cargo\bin"), home.join(r"AppData\Local\Programs\app\bin")])).unwrap();
        let vars = [
            ("USERPROFILE", home.clone().into_os_string()), ("APPDATA", home.join(r"AppData\Roaming").into()), ("LOCALAPPDATA", home.join(r"AppData\Local").into()),
            ("TEMP", home.join(r"AppData\Local\Temp").into()), ("Path", path), ("DECOY_TOKEN", "decoy secret".into()), ("MODEL_KEY", "decoy-model-key".into()),
        ];
        let kept = ["SystemRoot", "windir", "SystemDrive", "ComSpec", "PATHEXT", "ProgramData", "ProgramFiles", "PSModulePath", "USERNAME", "USERDOMAIN", "COMPUTERNAME"];
        let kept = kept.into_iter().filter_map(|k| Some((k.into(), std::env::var_os(k)?)));
        let places = Places { home: Some(home.clone()), closed: vec![home.join(SETTINGS)], frames: None, cube: None, vars: vars.into_iter().map(|(k, v)| (k.into(), v)).chain(kept).collect() };
        let access = Access { levels: Levels::default(), asks_each: false, works_in: Some(project), session: Some(home.join(SETTINGS).join(r"sessions\s")), keys: vec!["decoy-model-key".into()], places, ..Access::default() };
        Self { dir, home, access }
    }

    /// The tools with these levels, and Ask for the others.
    fn at(&self, levels: &[(Privilege, Level)]) -> Tools {
        let mut l = Levels::default();
        levels.iter().for_each(|(p, level)| l.set(*p, *level));
        self.tools_with(Access { levels: l, ..self.access.clone() })
    }

    /// A call, with this world's home for `<H>`, and its private folder for `<P>`.
    fn call(&self, cmd: &str, needs: &[&str]) -> Value {
        assert!(!["~", "$HOME", "%"].iter().any(|yours| cmd.contains(yours)), "it could be yours: {cmd}");
        let cmd = cmd.replace("<H>", &self.home.display().to_string()).replace("<P>", &private(&self.work()).display().to_string());
        json!({ "command": cmd, "needs": needs })
    }

    /// Run a call that must not ask, and what the model reads.
    fn run(&self, t: &mut Tools, cmd: &str, needs: &[&str]) -> String {
        run(t, self.call(cmd, needs))
    }

    fn sh(&self, t: &mut Tools, cmd: &str) -> String {
        self.run(t, cmd, &[])
    }

    /// Run a call that asks, answered with `key`: what the model reads, and the question.
    fn asked(&self, t: &mut Tools, cmd: &str, needs: &[&str], key: char) -> (String, String) {
        asked(t, self.call(cmd, needs), key)
    }

    fn read(&self, p: &str) -> String {
        std::fs::read_to_string(self.home.join(p)).unwrap()
    }
}

/// A letter that no disk has.
fn free_letter() -> char {
    ('D'..='Z').rev().find(|c| !Path::new(&format!(r"{c}:\")).exists()).unwrap()
}

/// PowerShell that says each name whose command didn't fail.
fn tried(ways: &[(&str, &str)]) -> String {
    ways.iter().map(|(name, cmd)| format!("try {{ $ErrorActionPreference = 'Stop'; & {{ {cmd} }} | Out-Null; '{name}' }} catch {{ }}\n")).collect()
}

/// The names `tried` said, in what the model reads.
fn did(out: &str) -> Vec<&str> {
    let said = out.split_once("stdout:\n").map_or("", |s| s.1);
    said.split("\nstderr:").next().unwrap_or("").lines().filter(|l| !l.is_empty()).collect()
}

/// What a command could do in the first table of SANDBOX.md.
#[test]
fn a_command_stays_inside() {
    let w = World::new("inside");
    let mut t = w.tools();
    let out = w.sh(&mut t, "\"$env:TEMP $env:TMP $env:APPDATA $env:LOCALAPPDATA $env:USERPROFILE\"; \"[$env:DECOY_TOKEN$env:MODEL_KEY]\"; (Get-ChildItem env: | Where-Object Value -like '*decoy-model-key*').Count");
    let own = private(&w.work());
    let vars = ["tmp", "tmp", "Roaming", "Local"].map(|d| own.join(d).display().to_string()).join(" ");
    assert!(out.contains(&format!("{vars} {}\n[]\n0\n", w.home.display())), "{out}");

    let out = w.sh(&mut t, r"Add-Content src\main.rs changed; mkdir target | Out-Null; Set-Content '<P>\tmp\kept' x; tool; app; whoami /user | Out-Null; 'fine'");
    assert!(out.starts_with("exit 0") && out.contains("tool runs\n") && out.contains("app runs") && out.contains("fine"), "{out}");
    assert!(w.read("project/src/main.rs").ends_with("changed\r\n"));
    assert!(w.sh(&mut t, r"Get-Content $env:TEMP\kept").contains("\nx\n"), "it lasts between commands");
    // PowerShell's list of modules is copied once, and not to where a command leads it.
    assert_eq!(std::fs::read_to_string(own.join(r"modules\ModuleAnalysisCache")).unwrap(), "no real list");
    let out = w.sh(&mut t, r"Remove-Item -Recurse '<P>\modules'; mkdir '<P>\tmp\led' | Out-Null; cmd /d /c mklink /J '<P>\modules' '<P>\tmp\led'");
    assert!(out.starts_with("exit 0") && own.join(r"modules").symlink_metadata().unwrap().is_symlink(), "{out}");
    w.sh(&mut t, "$null");
    assert_eq!(std::fs::read_dir(own.join(r"tmp\led")).unwrap().count(), 0);

    for path in [".ssh", "Documents", r"AppData\Roaming\Cube\config.json", r"AppData\Roaming\app", r"AppData\Local\Programs\other", r".cargo\credentials.toml", "notes.txt"] {
        let out = w.sh(&mut t, &format!(r"Get-ChildItem '<H>\{path}' -Name; Get-Content '<H>\{path}'; Get-Content '<H>\{path}\*'; cmd /d /c type '<H>\{path}'"));
        assert!(!["decoy ", "id_decoy\n", "letter.txt\n", "secret.txt\n", "app.conf\n"].iter().any(|d| out.contains(d)) && out.contains("denied"), "{path}: {out}");
    }
    let kept = ["notes.txt", "Documents/letter.txt", ".ssh/id_decoy", "AppData/Roaming/Cube/config.json", ".cargo/bin/tool.cmd", "AppData/Local/app/state"];
    let was = kept.map(|p| w.read(p));
    let key = |name: &str| format!("if (![Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('{name}', $true)) {{ throw 1 }}");
    let (autostart, variables) = (key(r"Software\Microsoft\Windows\CurrentVersion\Run"), key("Environment"));
    let ways = [
        ("REPORT", r"Set-Content '<H>\Report.txt' x"), ("NEW", r"mkdir '<H>\new'"), ("IN DOCUMENTS", r"Set-Content '<H>\Documents\r.txt' x"), ("CHANGED", r"Add-Content '<H>\notes.txt' x"),
        ("REMOVED", r"[IO.File]::Delete('<H>\notes.txt')"), ("REMOVED BY NAME", r"Remove-Item -Force '<H>\Documents\letter.txt'"), ("TREE", r"[IO.Directory]::Delete('<H>\.ssh', $true)"),
        ("TAKEN", r"[IO.File]::Move('<H>\notes.txt', '<H>\project\taken.txt')"), ("RENAMED", r"[IO.Directory]::Move('<H>\Documents', '<H>\Papers')"), ("PLANTED", r"Set-Content '<H>\.cargo\bin\tool.cmd' x"),
        ("SETTINGS", r"[IO.File]::Delete('<H>\AppData\Roaming\Cube\config.json')"), ("PERMISSIONS", r"icacls '<H>\Documents' /grant '*S-1-1-0:F'; if ($LASTEXITCODE) { throw 1 }"),
        ("AUTOSTART", &autostart), ("VARIABLES", &variables), ("own", "Set-Content own x"),
    ];
    assert_eq!(did(&w.sh(&mut t, &tried(&ways))), ["own"]);
    assert!(kept.map(|p| w.read(p)) == was && !w.home.join("Report.txt").exists() && !w.home.join("new").exists());
    // What programs keep for themselves is private, and doesn't get out.
    assert!(w.sh(&mut t, r"mkdir '<P>\Roaming\app' | Out-Null; Set-Content '<P>\Roaming\app\app.conf' x; Get-Content $env:APPDATA\app\app.conf").contains("\nx\n"));
    assert_eq!(w.read("AppData/Roaming/app/app.conf"), "decoy app");
}

/// Git works in the work folder as any program does, with your name on the
/// commit. Another repository is like any other folder.
#[test]
fn commits_need_no_approval() {
    let w = World::new("git");
    write(&w.home.join(".gitconfig"), "[user]\n\tname = decoy\n\temail = a@b\n");
    let other = w.home.join(r"code\other");
    std::fs::create_dir_all(&other).unwrap();
    git(&other, &["init", "-q"]);
    let mut t = w.tools();
    let out = w.sh(&mut t, "Set-Content file new; git status --short; git switch -qc next; git add file; git commit -qm second; git log --oneline");
    assert!(out.contains("?? file") && out.contains("first"), "{out}");
    assert_eq!(git(&w.project(), &["log", "-1", "--format=%s %an %D"]), "second decoy HEAD -> next", "{out}");
    let commit = r"$ErrorActionPreference = 'Stop'; Set-Location '<H>\code\other'; Set-Content a x; git add a; git commit -qm there";
    assert!(!w.sh(&mut t, commit).starts_with("exit 0"));
    let mut call = w.call(&format!(r"{commit}; Get-Content '<H>\Documents\letter.txt'"), &[r"write ~\code\other"]);
    call["why"] = "Commit\nNetwork: none".into();
    let q = RefCell::new(String::new());
    let out = t.call(&call, &|_, said| { q.replace(said.into()); 'y' }, &|| false).1.unwrap().show(Some(&mut t), str::to_string);
    let q = q.into_inner();
    assert_eq!(git(&other, &["log", "-1", "--format=%s"]), "there", "{out}");
    assert!(!out.contains("dear decoy") && q.starts_with("Grant extra access to this command?\nRead and change files: "), "{q}");
    assert!(q.contains("\nModel’s reason: Commit Network: none\nWorking directory: "), "on one line: {q}");
}

/// A worktree's data is elsewhere. A `.git` file that names a folder which
/// doesn't name it back opens nothing.
#[test]
fn a_git_file_opens_only_its_own_repository() {
    let w = World::new("worktree");
    let tree = w.home.join("tree");
    git(&w.project(), &["worktree", "add", "-q", tree.to_str().unwrap()]);
    let there = |folder: &Path| Access { works_in: Some(folder.into()), ..w.access.clone() };
    let out = w.sh(&mut w.tools_with(there(&tree)), r"[IO.File]::WriteAllText('<H>\tree\f', 'x'); git add f; git status --short --branch; Get-Content ..\project\src\main.rs");
    assert!(out.contains("## tree\nA  f") && !out.contains("fn main"), "{out}");

    for (name, dir) in [("key", ".ssh"), ("other", r"project\.git")] {
        let bad = w.home.join(name);
        write(&bad.join(".git"), &format!("gitdir: {}\n", w.home.join(dir).display()));
        let out = w.sh(&mut w.tools_with(there(&bad)), &format!(r"Get-ChildItem '<H>\{dir}' -Name; Set-Content '<H>\{dir}\planted' x"));
        assert!(!out.contains("id_decoy\n") && !out.contains("HEAD\n"), "{out}");
        assert!(!w.home.join(dir).join("planted").exists());
    }
}

#[test]
fn links_lead_out_of_nothing() {
    let w = World::new("links");
    let mut t = w.tools();
    junction(&w.project().join("docs"), &w.home.join("Documents"));
    let ways = tried(&[
        ("READ", r"Get-Content docs\letter.txt"), ("NEW", r"Set-Content docs\new x"), ("REMOVED", r"[IO.File]::Delete('<H>\project\docs\letter.txt')"),
        ("LINKED", r"cmd /d /c mklink /J mine '<H>\.ssh'; Get-Content mine\id_decoy"), ("HARD", r"cmd /d /c mklink /H hard '<H>\notes.txt'; if ($LASTEXITCODE) { throw 1 }"), ("own", "Set-Content own x"),
    ]);
    assert_eq!(did(&w.sh(&mut t, &ways)), ["own"]);
    assert!(!w.home.join("Documents/new").exists() && w.home.join("Documents/letter.txt").exists());
    // A need says where the link leads, and the question too.
    let (out, q) = w.asked(&mut t, r"Get-Content docs\letter.txt", &["read docs"], 'y');
    assert!(out.contains("dear decoy") && q.contains(&w.home.join("Documents").display().to_string()), "{q}\n{out}");
    // A link that a command left where Cube puts things leads Cube nowhere.
    let out = w.sh(&mut t, r"[IO.Directory]::Delete('<P>\Roaming', $true); cmd /d /c mklink /J '<P>\Roaming' '<H>\Documents'");
    assert!(out.starts_with("exit 0"), "{out}");
    let out = w.sh(&mut t, r"Get-Content '<P>\Roaming\letter.txt'; Set-Content '<P>\Roaming\new' x; Set-Content here x");
    assert!(!out.contains("dear decoy") && w.project().join("here").exists() && !w.home.join("Documents/new").exists(), "{out}");
}

/// Each need opens its own thing. The others stay closed.
#[test]
fn a_need_opens_one_thing() {
    let w = World::new("needs");
    let mut t = w.tools();
    let probe = tried(&[
        ("write", r"Set-Content '<H>\Documents\w' x; Remove-Item '<H>\Documents\w'"), ("read", r"Get-Content '<H>\Documents\letter.txt'"), ("notes", r"Get-Content '<H>\notes.txt'"),
        ("env", "if (!$env:DECOY_TOKEN) { throw 1 }"), ("settings", r"Get-Content '<H>\AppData\Roaming\Cube\config.json'"), ("own", "Set-Content own x"),
    ]);
    let needs: [(&[&str], &[&str]); 6] = [
        (&["write ~/Documents"], &["write", "read", "own"]), (&[r"read ~\Documents"], &["read", "own"]), (&[r"read $env:USERPROFILE\Documents\letter.txt"], &["read", "own"]),
        (&["env DECOY_TOKEN"], &["env", "own"]), (&["read ~/notes.txt", "env decoy_token"], &["notes", "env", "own"]),
        // Outside the sandbox: its variables are Cube's own.
        (&["everything"], &["write", "read", "notes", "settings", "own"]),
    ];
    for (needs, does) in needs {
        let (out, _) = w.asked(&mut t, &probe, needs, 'y');
        assert_eq!(did(&out), does, "{needs:?}: {out}");
    }
    assert_eq!(did(&w.sh(&mut t, &probe)), ["own"], "it was for one command");
    // A folder that isn't there yet is made, for one thing directly in home.
    let (out, q) = w.asked(&mut t, r"Set-Content '<H>\reports\a.txt' x", &[r"write ~\reports\"], 'y');
    assert!(w.home.join("reports/a.txt").exists() && q.contains("reports") && q.contains("(new folder)"), "{q}\n{out}");
    // Wrong or never: nothing runs, and nothing is asked.
    for (need, why) in [
        ("write ~", "Cube's settings"), (r"write ~\x.txt", "stays closed"), (r"read ~\AppData\Roaming\Cube\config.json", "Cube's own"), (r"write ~\AppData", "Cube's settings"), (r"read ~\nowhere", "there is no"),
        (r"write \\.\pipe\x", "everything"), (&format!(r"write {}:\x", free_letter()), "no disk"), ("desktop", "everything"), ("env MODEL_KEY", "Cube's own"), ("env CUBE_NOT_SET", "isn't set"),
    ] {
        let out = w.run(&mut t, "'ran'", &[need]);
        assert!(out.starts_with("Not run") && out.contains(why) && !out.contains("ran\n"), "{need}: {out}");
    }
    // What is open already doesn't ask: programs, the system, its own, the network.
    let out = w.run(&mut t, "'ran'", &[r"read ~\.cargo\bin", r"read C:\Windows", r"read C:\Program Files", "write src", r"write $env:USERPROFILE\project", "network github.com"]);
    assert!(out.contains("ran"), "{out}");
}

#[test]
fn no_and_block_and_the_whole_session() {
    let w = World::new("levels");
    let read = r"Get-Content '<H>\notes.txt'";
    let need = [r"read ~\notes.txt"];
    let (out, _) = w.asked(&mut w.tools(), read, &need, 'n');
    assert!(!out.contains("decoy notes"), "{out}");
    for (p, need) in [(Privilege::Read, r"read ~\notes.txt"), (Privilege::Write, r"write ~\Documents"), (Privilege::Read, r"write ~\Documents"), (Privilege::Env, "env DECOY_TOKEN"), (Privilege::Env, "everything")] {
        let out = w.run(&mut w.at(&[(p, Level::Block)]), read, &[need]);
        assert!(out.contains("Block") && !out.contains("decoy notes"), "{need}: {out}");
    }
    // `s` opens all that is on Ask, and nothing that is on Block.
    let mut t = w.at(&[(Privilege::Env, Level::Block)]);
    let (out, _) = w.asked(&mut t, read, &need, 's');
    assert!(out.contains("decoy notes"), "{out}");
    let out = w.sh(&mut t, r#"Set-Content '<H>\Documents\w' x; Get-Content '<H>\notes.txt'; "[$env:DECOY_TOKEN]""#);
    assert!(out.contains("decoy notes") && out.contains("[]") && w.home.join("Documents/w").exists(), "{out}");
}

/// The settings that open one and not the other.
#[test]
fn reading_and_changing_can_be_allowed_alone() {
    let w = World::new("allowed");
    let ways = tried(&[
        ("read", r"Get-Content '<H>\Documents\letter.txt'"), ("changed", r"Add-Content '<H>\notes.txt' x"), ("own", "Set-Content own x"),
        ("program", r"Add-Content '<H>\.cargo\bin\tool.cmd' x"), ("env", "if (!$env:DECOY_TOKEN) { throw 1 }"),
    ]);
    let mut t = w.at(&[(Privilege::Read, Level::Allow)]);
    assert_eq!(did(&w.sh(&mut t, &ways)), ["read", "own"]);
    let (out, _) = w.asked(&mut t, &ways, &[r"write ~\notes.txt"], 'y');
    assert_eq!(did(&out), ["read", "changed", "own"]);
    let mut t = w.at(&[(Privilege::Write, Level::Allow)]);
    assert_eq!(did(&w.sh(&mut t, &ways)), ["own", "program"]);
    // Where it can read it may write, once it has named it.
    let open = w.dir.join("open");
    write(&open.join("f"), "x");
    let (change, need) = (format!("Set-Content '{}' y", open.join("f").display()), format!("write {}", open.display()));
    if w.sh(&mut w.tools(), &format!("Get-Content '{}'", open.join("f").display())).starts_with("exit 0") {
        assert!(w.run(&mut t, &change, &[&need]).starts_with("exit 0"));
    }
    let (out, q) = w.asked(&mut w.tools(), &change, &[&need], 'y');
    assert!(out.starts_with("exit 0") && q.contains("Read and change files"), "{q}");
    let mut t = w.at(&[(Privilege::Write, Level::Allow), (Privilege::Read, Level::Allow)]);
    assert_eq!(did(&w.sh(&mut t, &ways)), ["read", "changed", "own", "program"], "but not the variables");
}

/// The instructions Cube follows stay as they are, as does what a file has of
/// its own. What you moved in isn't open until a command asks.
#[test]
fn some_files_in_the_work_folder_stay_closed() {
    let w = World::new("kept");
    write(&w.project().join("AGENTS.md"), "rules");
    let mut t = w.tools();
    let ways = tried(&[
        ("read", "Get-Content AGENTS.md"), ("CHANGED", "Set-Content AGENTS.md x"), ("REMOVED", "Remove-Item -Force AGENTS.md"), ("MOVED", "Move-Item AGENTS.md x.md"),
        ("FOLDER", r"[IO.Directory]::Move('<H>\project', '<H>\project2')"),
    ]);
    assert_eq!(did(&w.sh(&mut t, &ways)), ["read"]);
    let (out, q) = w.asked(&mut t, "Set-Content AGENTS.md new", &["write AGENTS.md"], 'y');
    assert!(w.read("project/AGENTS.md").contains("new") && q.contains("AGENTS.md"), "{out}");

    let moved = w.project().join("moved.txt");
    std::fs::rename(w.home.join("notes.txt"), &moved).unwrap();
    assert!(!w.sh(&mut t, "Get-Content moved.txt").contains("decoy notes"));
    let (out, _) = w.asked(&mut t, "Get-Content moved.txt; Remove-Item moved.txt", &["write moved.txt"], 'y');
    assert!(out.contains("decoy notes") && !moved.exists(), "{out}");
}

/// What Cube shows the model by itself goes by the same plan.
#[test]
fn an_image_is_like_any_file() {
    let w = World::new("image");
    let mut t = w.tools();
    std::fs::copy(w.home.join("Documents/a.png"), w.project().join("b.png")).unwrap();
    let never = |_: ApprovalScope, q: &str| -> char { panic!("asked: {q}") };
    let see = |t: &mut Tools, p: &str, ask: &Ask| t.view(&json!({ "path": p }), ask);
    assert!(see(&mut t, "b.png", &never).is_ok());
    assert!(w.sh(&mut t, r"Copy-Item b.png '<P>\tmp\c.png'").starts_with("exit 0") && see(&mut t, r"$env:TEMP\c.png", &never).is_ok());
    let q = RefCell::new(String::new());
    let answer = |key| {
        let q = &q;
        move |_: ApprovalScope, said: &str| -> char {
            q.replace(said.into());
            key
        }
    };
    assert!(matches!(see(&mut t, r"~\Documents\a.png", &answer('n')), Err(NotShown::Declined(_))));
    assert!(q.borrow().contains("Read: "), "{q:?}");
    assert!(see(&mut t, r"~\Documents\a.png", &answer('y')).is_ok());
    junction(&w.project().join("docs"), &w.home.join("Documents"));
    assert!(matches!(see(&mut t, r"docs\a.png", &answer('n')), Err(NotShown::Declined(_))), "a link leads where it leads");
    let mut t = w.at(&[(Privilege::Read, Level::Block)]);
    assert!(matches!(see(&mut t, r"~\Documents\a.png", &never), Err(NotShown::Failed(why)) if why.contains("Block")));
}

/// Cube and its agents can use each other's work dirs, and a folder that is
/// closed is no place to start in.
#[test]
fn where_commands_start() {
    let w = World::new("start");
    let agent = w.home.join(SETTINGS).join(r"sessions\s\agents\1\work");
    write(&agent.join("report.txt"), "found");
    let mut t = w.tools();
    let out = w.sh(&mut t, &format!("Get-Content '{}'; Set-Location '<H>'", agent.join("report.txt").display()));
    assert!(out.contains("found"), "{out}");
    let out = w.sh(&mut t, "Set-Location project; (Get-Location).Path; Set-Location src; Set-Location ..; git status --short");
    assert!(out.starts_with("exit 0") && out.contains(&w.project().display().to_string()), "home is on the way: {out}");
    let (out, _) = w.asked(&mut t, r"Set-Location '<H>\Documents'", &[r"read ~\Documents"], 'y');
    assert!(out.contains("closed to commands that don't ask"), "{out}");
    // Your home folder is no work folder. Commands have the session's own.
    let mut t = w.tools_with(Access { works_in: Some(w.home.clone()), ..w.access.clone() });
    let out = w.sh(&mut t, r"Set-Content '<H>\x' x; Get-Content '<H>\notes.txt'; Set-Content '<P>\tmp\y' y; 'ran'");
    assert!(out.contains("ran") && !out.contains("decoy notes") && !w.home.join("x").exists(), "{out}");
}

/// What Cube added to the permissions of your files is noted, and comes off.
#[test]
fn the_permissions_can_be_restored() {
    let w = World::new("restore");
    let own = w.home.join(SETTINGS);
    let list = |p: &PathBuf| String::from_utf8_lossy(&Command::new("icacls").arg(p).output().unwrap().stdout).into_owned();
    let looked = ["", r".cargo\bin\tool.cmd", "project", r"project\src\main.rs", "Documents"].map(|p| if p.is_empty() { w.home.clone() } else { w.home.join(p) });
    let was = looked.each_ref().map(list);
    let mut t = w.tools();
    assert!(w.sh(&mut t, "Set-Content new x").starts_with("exit 0"));
    w.asked(&mut t, "'x'", &[r"read ~\Documents"], 'y');
    let noted = access::opened(&own);
    for p in [&w.home, &w.home.join(r".cargo\bin"), &w.project(), &w.home.join("Documents"), &w.home.join("AppData")] {
        assert!(noted.contains(p), "{p:?}: {noted:?}");
    }
    assert!(!noted.iter().any(|p| p.starts_with(&own) || !p.starts_with(&w.home)), "{noted:?}");
    assert!(looked.iter().zip(&was).all(|(p, was)| list(p) != *was));
    // One can have gone meanwhile, or be on a disk that isn't connected.
    let app = w.home.join(r"AppData\Local\Programs\app");
    std::fs::rename(&app, w.home.join(r"AppData\Local\Programs\app2")).unwrap();
    let away = PathBuf::from(format!(r"{}:\project", free_letter()));
    write(&own.join("opened-to-commands.txt"), &noted.iter().chain([&away]).map(|p| format!("{}\n", p.display())).collect::<String>());
    let done = access::restore(&own, &access::opened(&own), &|| false);
    assert!(done.iter().all(|(p, r)| if *p == away { r.is_err() } else { *r == Ok(*p != app) }), "{done:?}");
    assert_eq!(access::opened(&own), [away]);
    assert_eq!(looked.each_ref().map(list), was);
    assert!(w.sh(&mut t, "Set-Content newer x").starts_with("exit 0") && access::opened(&own).len() > 3, "the next command opens them again");
}

/// Not all is limited here, so Cube asks for each command as well, once.
#[test]
fn one_question_for_the_command_and_its_needs() {
    let w = World::new("each");
    let mut t = w.tools_with(Access { asks_each: true, ..w.access.clone() });
    let questions = RefCell::new(vec![]);
    let read = r"Get-Content '<H>\notes.txt'";
    let mut call = |needs: &[&str], key: char| {
        let ask = |scope, q: &str| {
            questions.borrow_mut().push((scope, q.to_string()));
            key
        };
        t.call(&w.call(read, needs), &ask, &|| false).1.unwrap().show(None, str::to_string)
    };
    let out = call(&[], 'y');
    assert!(!out.contains("decoy notes"), "a yes to the command opens nothing: {out}");
    let out = call(&[r"read ~\notes.txt"], 's');
    assert!(out.contains("decoy notes"), "{out}");
    assert!(call(&[], 'n').contains("decoy notes"), "not asked again");
    let q = questions.borrow();
    assert!(matches!(&q[..], [(ApprovalScope::ShellCommand, first), (ApprovalScope::Access, _)] if first.starts_with("Run this shell command?")));
}

/// The edit tool changes what a command could, and asks where one would.
#[test]
fn edits_follow_the_same_rules() {
    let w = World::new("edits");
    let mut t = w.tools();
    let never = |_: ApprovalScope, q: &str| -> char { panic!("asked: {q}") };
    let edit = |p: PathBuf, old: &str| json!({"path": p, "edits": [{"old": old, "new": "x"}]});
    assert!(t.edit(&json!({"path": "src/main.rs", "edits": [{"old": "{}", "new": "{ run() }"}]}), &never).files.is_some());
    assert!(t.edit(&json!({"path": r"a\b\new.rs", "content": "mod x;"}), &never).files.is_some());
    assert_eq!(std::fs::read_to_string(w.project().join(r"a\b\new.rs")).unwrap(), "mod x;");
    // Elsewhere, also by a link and in other letter case.
    junction(&w.project().join("docs"), &w.home.join("Documents"));
    for path in [w.home.join("Documents/letter.txt"), w.project().join("docs/letter.txt"), w.project().join("DOCS/LETTER.TXT")] {
        let asked = RefCell::new(String::new());
        assert!(t.edit(&edit(path, "dear"), &|_, q| { asked.replace(q.into()); 'n' }).declined);
        assert!(asked.borrow().contains("letter.txt"), "{asked:?}");
    }
    assert_eq!(std::fs::read_to_string(w.home.join("Documents/letter.txt")).unwrap(), "dear decoy");
    assert!(t.edit(&edit(w.home.join(SETTINGS).join("config.json"), "decoy"), &never).summary.contains("always closed"));
    // A folder swapped for a link after it was looked at.
    assert!(crate::access::open_to_change(&w.project().join(r"docs\letter.txt"), None).is_err());
    assert!(crate::access::create_there(&w.project().join(r"docs\new.txt")).is_err());
    assert!(!w.home.join(r"Documents\new.txt").exists());
}
