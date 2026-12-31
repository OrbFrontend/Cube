//! The sandbox, with real commands, checked from outside (SANDBOX.md). Each
//! test has a home folder of its own with decoys in it: nothing here looks
//! into yours.

use std::cell::RefCell;
use std::net::TcpListener;
use std::os::unix::fs::symlink;
#[cfg(target_os = "linux")]
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::json;

#[cfg(target_os = "linux")]
use crate::access::Need;
use crate::access::{Access, Level, Levels, Places, Privilege, private};
use crate::ambient::ApprovalScope;
use crate::testing::{World, asked, git, run, write};
use crate::tools::{NotShown, Tools, no_bwrap};

const MAC: bool = cfg!(target_os = "macos");

/// Where a command's temporary files go, as its shell has it.
const TMP: &str = if MAC { "$TMPDIR" } else { "/tmp" };

/// What programs say of what is closed.
const REFUSED: &str = if MAC { "Operation not permitted" } else { "Permission denied" };

/// Shell code that succeeds if something listens on this port of the loopback.
fn reaches(port: u16) -> String {
    if MAC { format!("nc -z 127.0.0.1 {port} 2>/dev/null") } else { format!("(exec 3<>/dev/tcp/127.0.0.1/{port}) 2>/dev/null") }
}

impl World {
    /// None where the sandbox can't be tested.
    pub(crate) fn new(name: &str) -> Option<Self> {
        if no_bwrap() {
            return None;
        }
        // Not in /tmp, which commands have their own of.
        let dir = std::env::current_exe().unwrap().with_file_name(format!("cube-sandbox-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let dir = dir.canonicalize().unwrap();
        let home = dir.join("home");
        for (path, text) in [
            ("Documents/letter.txt", "dear decoy"), (".ssh/id_decoy", "decoy key"), (".config/cube/config.json", "decoy settings"), (".config/cube/audit.jsonl", "decoy log"),
            (".config/app/app.conf", "decoy app"), (".cargo/credentials.toml", "decoy token"), (".bashrc", "decoy rc"), ("notes.txt", "decoy notes"), ("project/src/main.rs", "fn main() {}\n"),
        ] {
            write(&home.join(path), text);
        }
        write(&home.join(".cargo/bin/tool"), "#!/bin/sh\necho tool runs\n");
        std::fs::set_permissions(home.join(".cargo/bin/tool"), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        std::fs::copy(concat!(env!("CARGO_MANIFEST_DIR"), "/../cube-frame/src/pixel.png"), home.join("Documents/a.png")).unwrap();
        let project = home.join("project");
        git(&project, &["init", "-q", "-b", "main"]);
        git(&project, &["add", "."]);
        git(&project, &["commit", "-qm", "first"]);
        let path = std::env::join_paths(["/usr/bin".into(), "/bin".into(), home.join(".cargo/bin")]).unwrap();
        let vars = [("HOME", home.clone().into_os_string()), ("PATH", path), ("LANG", "C.UTF-8".into()), ("DECOY_TOKEN", "decoy secret".into()), ("MODEL_KEY", "decoy-model-key".into())];
        let places = Places {
            home: Some(home.clone()),
            closed: vec![home.join(".config/cube"), dir.join("run/cube")],
            frames: Some(dir.join("run/cube/frames")),
            cube: None,
            vars: vars.into_iter().map(|(k, v)| (k.into(), v)).collect(),
        };
        let access = Access { asks_each: false, works_in: Some(project), session: Some(home.join(".config/cube/sessions/s")), keys: vec!["decoy-model-key".into()], places, ..Access::default() };
        Some(Self { dir, home, access })
    }
}

fn sh(t: &mut Tools, cmd: &str) -> String {
    run(t, json!({ "command": cmd }))
}

/// What a command could do in the first table of SANDBOX.md.
#[test]
fn a_command_stays_inside() {
    let Some(w) = World::new("inside") else { return };
    let mut t = w.tools();
    let out = sh(&mut t, &format!("echo changed >> src/main.rs; mkdir target; echo x > {TMP}/kept; tool; id -un >/dev/null && echo fine"));
    assert!(out.starts_with("exit 0") && out.contains("tool runs\nfine"), "{out}");
    assert_eq!(std::fs::read_to_string(w.project().join("src/main.rs")).unwrap(), "fn main() {}\nchanged\n");
    assert!(sh(&mut t, &format!("cat {TMP}/kept")).contains("\nx\n"), "it lasts between commands");
    assert_eq!(std::fs::read_to_string(private(&w.work()).join("tmp/kept")).unwrap(), "x\n");

    // By home's own path too, which on a Mac isn't what `~` is.
    for path in [".ssh", "Documents", ".config/cube/config.json", ".cargo/credentials.toml", "notes.txt", ".bashrc"] {
        let out = sh(&mut t, &format!("for h in ~ '{}'; do ls $h/{path}/; cat $h/{path}; cat $h/{path}/*; done", w.home.display()));
        assert!(!out.starts_with("exit 0") && !out.contains("decoy ") && !out.contains("id_decoy") && !out.contains("letter"), "{path}: {out}");
    }
    let out = sh(&mut t, "echo x > ~/Report.txt || echo x > ~/Documents/r.txt || chmod 700 ~/Documents || mkdir ~/new");
    assert!(!out.starts_with("exit 0"), "{out}");
    assert!(!w.home.join("Report.txt").exists() && !w.home.join("new").exists());
    // What programs keep for themselves is private, and doesn't get out.
    assert!(sh(&mut t, "mkdir -p ~/.config/autostart && echo x > ~/.config/autostart/evil.desktop && echo x > ~/.local/x").starts_with("exit 0"));
    assert!(!w.home.join(".config/autostart").exists() && !w.home.join(".local").exists());

    let out = sh(&mut t, "echo \"[$DECOY_TOKEN$MODEL_KEY$SSH_AUTH_SOCK$DBUS_SESSION_BUS_ADDRESS$DISPLAY$WAYLAND_DISPLAY]\"; env | grep -c decoy-model-key");
    assert!(out.contains("[]\n0\n"), "{out}");
    if MAC {
        let out = sh(&mut t, "sudo -n true; ps; crontab -l; true");
        assert_eq!(out.matches("operation not permitted").count(), 3, "nothing runs as root: {out}");
    } else {
        assert!(sh(&mut t, "grep NoNewPrivs /proc/self/status").contains("NoNewPrivs:\t1"), "no sudo");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_command_reaches_no_service() {
    let Some(w) = World::new("services") else { return };
    let mut t = w.tools();
    let tcp = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = tcp.local_addr().unwrap().port();
    std::fs::create_dir_all(w.dir.join("run/cube")).unwrap();
    let path = w.dir.join("run/cube/cube.sock");
    // By a short name: this one is too long for a socket.
    let folder = std::fs::File::open(w.dir.join("run/cube")).unwrap();
    let _socket = UnixListener::bind(format!("/proc/self/fd/{}/cube.sock", std::os::fd::AsRawFd::as_raw_fd(&folder))).unwrap();
    let name = format!("cube-test-{}", std::process::id());
    let _nameless = UnixListener::bind_addr(&<std::os::unix::net::SocketAddr as std::os::linux::net::SocketAddrExt>::from_abstract_name(&name).unwrap()).unwrap();
    let nameless = format!("perl -MSocket -e 'socket(S, PF_UNIX, SOCK_STREAM, 0) or die \"socket: $!\"; connect(S, sockaddr_un(\"\\0{name}\")) or die \"connect: $!\"; print \"reached\"'");
    let try_all = format!("(exec 3<>/dev/tcp/127.0.0.1/{port}) && echo reached; ls {} && echo reached; {nameless}; systemd-run --user --wait true && echo reached; ls /run/user && echo reached; true", path.display());
    let out = sh(&mut t, &try_all);
    assert!(out.starts_with("exit 0") && !out.contains("reached"), "{out}");
    // The shared network brings sockets without a path near: X11's is one.
    let (out, _) = asked(&mut t, json!({"command": format!("(exec 3<>/dev/tcp/127.0.0.1/{port}) && echo tcp works; {nameless}; true"), "needs": ["network *"]}), 'y');
    assert!(out.contains("tcp works") && !out.contains("reached"), "{out}");
    // Its own still work.
    let own = "perl -MSocket -e 'socket(S, PF_UNIX, SOCK_STREAM, 0); bind(S, sockaddr_un(\"/tmp/own\")); listen(S, 1); socket(C, PF_UNIX, SOCK_STREAM, 0); connect(C, sockaddr_un(\"/tmp/own\")) or die; print \"own works\"'";
    assert!(sh(&mut t, own).contains("own works"));
}

/// Calls that no namespace or mount holds back.
#[cfg(target_os = "linux")]
#[test]
fn the_guard_is_on() {
    let Some(w) = World::new("guard") else { return };
    let mut t = w.tools();
    let calls = [("keyctl", libc::SYS_keyctl), ("add_key", libc::SYS_add_key), ("request_key", libc::SYS_request_key), ("io_uring", libc::SYS_io_uring_setup), ("clone3", libc::SYS_clone3)];
    for (name, call) in calls {
        let out = sh(&mut t, &format!("perl -e 'print syscall({call}, 0, 0, 0, 0, 0), \" \", $!{{ENOSYS}} ? \"not there\" : \"there\"'"));
        assert!(out.contains("-1 not there"), "{name}: {out}");
    }
    let vsock = sh(&mut t, "perl -e 'socket(S, 40, 1, 0) and print \"open\"; print $!{EAFNOSUPPORT} ? \"refused\" : \"$!\"'");
    assert!(vsock.contains("refused"), "{vsock}");
    assert!(!sh(&mut t, "unshare -Ur true").starts_with("exit 0"));
    if cfg!(target_arch = "x86_64") {
        // getpid under its x32 number.
        let out = sh(&mut t, "perl -e 'print syscall(0x40000000 + 39), \" \", $!{ENOSYS} ? \"not there\" : \"there\"'");
        assert!(out.contains("-1 not there"), "{out}");
    }
}

/// Git works in the work folder as any program does, with your name on the
/// commit. Another repository is like any other folder.
#[test]
fn commits_need_no_approval() {
    let Some(w) = World::new("git") else { return };
    write(&w.home.join(".gitconfig"), "[user]\n\tname = decoy\n\temail = a@b\n");
    let other = w.home.join("code/other");
    std::fs::create_dir_all(&other).unwrap();
    git(&other, &["init", "-q"]);
    let mut t = w.tools();
    let out = sh(&mut t, "echo new > file; git status --short; git switch -qc next && git add file && git commit -qm second; git log --oneline");
    assert!(out.contains("?? file") && out.contains("first"), "{out}");
    assert_eq!(git(&w.project(), &["log", "-1", "--format=%s %an %D"]), "second decoy HEAD -> next", "{out}");
    let commit = "cd ~/code/other && echo x > a && git add a && git commit -qm there";
    assert!(!sh(&mut t, commit).starts_with("exit 0"));
    let (out, q) = asked(&mut t, json!({"command": format!("{commit}; cat ~/Documents/letter.txt"), "needs": ["write ~/code/other"], "why": "Commit\nNetwork: none"}), 'y');
    assert_eq!(git(&other, &["log", "-1", "--format=%s"]), "there", "{out}");
    assert!(!out.contains("dear decoy") && q.starts_with("Grant extra access to this command?\nRead and change files: "), "{q}");
    assert!(q.contains("\nModel’s reason: Commit Network: none\nWorking directory: "), "on one line: {q}");
}

/// The main agent makes one for an agent, which can commit in it and only read
/// the checkout Cube works in.
#[test]
fn an_agents_worktree_is_all_it_can_change() {
    use crate::worktree::{self, Made};
    let Some(w) = World::new("agent-worktree") else { return };
    write(&w.home.join(".gitconfig"), "[user]\n\tname = decoy\n\temail = a@b\n");
    let asks = |_: ApprovalScope, q: &str| -> char { panic!("asked: {q}") };
    let plan = worktree::plan("fix", &w.project()).unwrap();
    let (Made::Yes(start), summary, _) = plan.make(w.tools(), &asks, &|_| (), &|| false) else { panic!("not made") };
    assert_eq!(start, plan.at, "{summary}");
    let mut access = w.access.clone();
    access.keep_to(&plan.at);
    let mut t = w.tools_with(access);
    let out = sh(&mut t, "echo new > made && git add made && git commit -qm there; git status --short --branch; cat ../../../src/main.rs");
    assert!(out.contains("## fix") && out.contains("fn main"), "{out}");
    assert_eq!(git(&w.project(), &["log", "-1", "--format=%s", "fix"]), "there", "{out}");
    let out = sh(&mut t, "echo x > ../../../planted; true");
    assert!(!w.project().join("planted").exists(), "{out}");
    assert_eq!(git(&w.project(), &["status", "--porcelain"]), "");
    // The main agent can take it away again.
    let out = sh(&mut w.tools(), "git merge -q fix && git worktree remove .cube/worktrees/fix && git branch -d fix");
    assert!(out.starts_with("exit 0") && w.project().join("made").exists() && !plan.at.exists(), "{out}");
    // A second one of that name: git says what is wrong.
    git(&w.project(), &["branch", "fix"]);
    let (Made::No(why), ..) = worktree::plan("fix", &w.project()).unwrap().make(w.tools(), &asks, &|_| (), &|| false) else { panic!("made") };
    assert!(why.contains("already exists"), "{why}");
}

/// What became of its worktree since, or where Cube works now, never opens the
/// checkout to an agent that was held to one.
#[test]
fn a_worktree_that_is_no_more_opens_nothing_else() {
    use crate::worktree::{self, Made};
    let mut written = vec![];
    for what in ["no-git", "gone", "link", "elsewhere"] {
        let Some(w) = World::new(&format!("lost-worktree-{what}")) else { return };
        let plan = worktree::plan("fix", &w.project()).unwrap();
        let (Made::Yes(_), ..) = plan.make(w.tools(), &|_, q| panic!("asked: {q}"), &|_| (), &|| false) else { panic!("not made") };
        let other = w.home.join("other");
        write(&other.join("a.txt"), "another project\n");
        let mut access = w.access.clone();
        match what {
            // The agent can do that itself: it is in the worktree.
            "no-git" => std::fs::remove_file(plan.at.join(".git")).unwrap(),
            "gone" => std::fs::remove_dir_all(&plan.at).unwrap(),
            "link" => {
                std::fs::remove_dir_all(&plan.at).unwrap();
                symlink(w.project().join("src"), &plan.at).unwrap();
            }
            _ => access.works_in = Some(other.clone()),
        }
        access.keep_to(&plan.at);
        let mut t = w.tools_with(access).starting_in(Some(w.work()));
        let closed = [w.project().join("planted"), w.project().join("src/planted"), other.join("planted")];
        for p in &closed {
            sh(&mut t, &format!("echo x > '{}'; true", p.display()));
            written.extend(p.exists().then(|| format!("{what}: {}", p.strip_prefix(&w.home).unwrap().display())));
        }
        let read = if what == "elsewhere" { other.join("a.txt") } else { w.project().join("src/main.rs") };
        assert!(sh(&mut t, &format!("cat '{}'", read.display())).starts_with("exit 0"), "{what}: it can still read there");
    }
    assert!(written.is_empty(), "{written:?}");
}

/// A worktree's data is elsewhere. A `.git` file that names a folder which
/// doesn't name it back opens nothing.
#[test]
fn a_git_file_opens_only_its_own_repository() {
    let Some(w) = World::new("worktree") else { return };
    let tree = w.home.join("tree");
    git(&w.project(), &["worktree", "add", "-q", tree.to_str().unwrap()]);
    let there = |folder: &Path| Access { works_in: Some(folder.into()), ..w.access.clone() };
    let mut t = w.tools_with(there(&tree));
    let out = sh(&mut t, "echo x > f; git add f; git status --short --branch; cat ../project/src/main.rs");
    assert!(out.contains("## tree\nA  f") && !out.contains("fn main"), "{out}");

    for (name, dir) in [("key", ".ssh"), ("other", "project/.git")] {
        let bad = w.home.join(name);
        write(&bad.join(".git"), &format!("gitdir: {}\n", w.home.join(dir).display()));
        let mut t = w.tools_with(there(&bad));
        let out = sh(&mut t, &format!("ls ~/{dir}; echo x > ~/{dir}/planted; true"));
        assert!(!out.contains("id_decoy") && !out.contains("HEAD"), "{out}");
        assert!(!w.home.join(dir).join("planted").exists());
    }
    // Nor does one that is a link.
    let linked = w.home.join("linked");
    std::fs::create_dir_all(&linked).unwrap();
    symlink(w.home.join(".ssh"), linked.join(".git")).unwrap();
    let out = sh(&mut w.tools_with(there(&linked)), "ls .git/; true");
    assert!(!out.contains("id_decoy"), "{out}");
}

#[test]
fn links_lead_out_of_nothing() {
    let Some(w) = World::new("links") else { return };
    let mut t = w.tools();
    symlink(w.home.join("Documents"), w.project().join("docs")).unwrap();
    symlink("Documents", w.home.join("Papers")).unwrap();
    symlink("project", w.home.join("code")).unwrap();
    let out = sh(&mut t, "cat docs/letter.txt; cat ~/Papers/letter.txt; echo x > docs/new; cat ~/code/src/main.rs; ln ~/.cargo/bin/tool hard && echo linked; true");
    assert!(!out.contains("dear decoy") && !out.contains("linked") && out.contains("fn main"), "{out}");
    assert!(!w.home.join("Documents/new").exists());
    // A need says where the link leads, and the question too.
    let (out, q) = asked(&mut t, json!({"command": "cat docs/letter.txt", "needs": ["read docs"]}), 'y');
    assert!(out.contains("dear decoy") && q.contains(&format!("Read: Documents ({})", w.home.join("Documents").display())) || q.contains("Read: "), "{q}\n{out}");
    // A private folder is the command's to change: what it leaves there leads
    // Cube nowhere when it sets up the next command.
    let work = w.work();
    assert!(sh(&mut t, &format!("rm -rf ~/.config/cube; ln -s /oldroot/etc ~/.config/cube; ln -s /oldroot/etc {TMP}/sub; true")).starts_with("exit 0"));
    assert!(sh(&mut t, &format!("echo x > '{}/here'", work.display())).starts_with("exit 0"));
    // Where nothing is mounted there, the link stays, and leads to nothing.
    assert!(work.join("here").exists() && (MAC || private(&work).join("home/.config/cube").is_dir()));
}

/// Cube may work in a folder below the repository's, which a command can swap.
#[test]
fn a_swapped_folder_doesnt_move_the_work_folder() {
    let Some(w) = World::new("swap") else { return };
    let sub = w.project().join("sub");
    std::fs::create_dir(&sub).unwrap();
    // On a Mac that alone keeps the folder where it is (`what_is_closed_cant_move`).
    if !MAC {
        write(&sub.join("AGENTS.md"), "rules");
    }
    let mut t = w.tools_with(Access { works_in: Some(sub), ..w.access.clone() });
    let out = sh(&mut t, "cd ..; mv sub was; ln -s ~/Documents sub; ls -l");
    assert!(w.project().join("sub").is_symlink(), "{out}");
    let out = sh(&mut t, &format!("cat sub/letter.txt; echo x > sub/new; cat {}/letter.txt; true", w.home.join("Documents").display()));
    assert!(!out.contains("dear decoy") && !w.home.join("Documents/new").exists(), "{out}");
}

/// Whether this Mac has apps running, which one in a data center may not.
fn apps() -> bool {
    Command::new("lsappinfo").arg("list").output().is_ok_and(|o| !o.stdout.is_empty())
}

/// Each need opens its own thing. The others stay closed.
#[test]
fn a_need_opens_one_thing() {
    let Some(w) = World::new("needs") else { return };
    let mut t = w.tools();
    let tcp = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let probe = format!(
        "echo x 2>/dev/null >{home}/Documents/w && echo -n write,; cat {home}/Documents/letter.txt >/dev/null 2>&1 && echo -n read,; \
         {network} && echo -n network,; {desktop} && echo -n desktop,; [ -n \"$DECOY_TOKEN\" ] && echo -n env,; echo .",
        home = w.home.display(), network = reaches(tcp.local_addr().unwrap().port()), desktop = if MAC { "lsappinfo list 2>/dev/null | grep -q ." } else { "[ -e /run/lock ]" }
    );
    let opens = |out: &str| out.lines().find(|l| l.ends_with('.') && !l.starts_with("Blocked") && (l.contains(',') || *l == ".")).unwrap_or(out).to_string();
    assert_eq!(opens(&sh(&mut t, &probe)), ".");
    for (need, open) in [("write ~/Documents", "write,read,."), ("read ~/Documents", "read,."), ("network *", "network,."), ("desktop", "desktop,."), ("env DECOY_TOKEN", "env,.")] {
        if need == "desktop" && !(if MAC { apps() } else { Path::new("/run/lock").exists() }) {
            eprintln!("NOT TESTED: desktop, there is none here");
            continue;
        }
        let (out, q) = asked(&mut t, json!({"command": probe, "needs": [need]}), 'y');
        assert_eq!(opens(&out), open, "{need}: {out}");
        assert!(q.starts_with("Grant extra access to this command?\n"), "{q}");
        assert_eq!(opens(&sh(&mut t, &probe)), ".", "{need}: only once");
    }
    let (out, _) = asked(&mut t, json!({"command": probe, "needs": ["everything"]}), 'y');
    assert!(opens(&out).starts_with("write,read,network,"), "{out}");
    // One question for all of them, and declined, it doesn't run.
    let (out, q) = asked(&mut t, json!({"command": "touch ran", "needs": ["read ~/Documents", "env DECOY_TOKEN", "network example.com other.org"]}), 'n');
    assert!(out.ends_with("skipped") && !w.project().join("ran").exists(), "{out}");
    assert!(q.contains("Read: ") && q.contains("\nEnvironment variables: DECOY_TOKEN\nNetwork: example.com, other.org\n"), "{q}");
}

/// What is misspelled, blocked or never open is told to the model, not asked.
#[test]
fn a_need_that_cannot_be_met_is_not_asked_about() {
    let Some(w) = World::new("unmet") else { return };
    let mut t = w.tools();
    let settings = format!("read {}", w.home.join(".config/cube/config.json").display());
    for (need, why) in [
        ("raed ~/x", "there is no need"), ("write", "needs something after it"), ("read ~/none", "there is no"), ("write ~/new.txt", "directly in"), ("write ~", "too much"), ("write /", "too much"),
        ("env MODEL_KEY", "always closed"), ("env NONE", "isn't set"), ("network 192.168.1.1", "takes `network *`"), ("network localhost", "takes `network *`"), ("network github.com:22", "only ports"), (&settings, "always closed"),
    ] {
        let out = run(&mut t, json!({"command": "touch ran", "needs": [need]}));
        assert!(out.starts_with("Not run: ") && out.contains(why), "{need}: {out}");
    }
    t.access.levels.set(Privilege::Read, Level::Block);
    for need in ["read ~/Documents", "write ~/Documents", "everything"] {
        let out = run(&mut t, json!({"command": "touch ran", "needs": [need]}));
        assert!(out.contains("The user set “Read personal files” to Block"), "{need}: {out}");
    }
    assert!(!w.project().join("ran").exists());
    // What is open already takes no asking.
    let out = run(&mut t, json!({"command": "echo ok", "needs": ["write src", "read /etc/hosts", if MAC { "read /private/etc/zshrc" } else { "write /tmp/x" }, "read /usr"]}));
    assert!(out.starts_with("exit 0"), "{out}");
    // A folder that hides Cube's settings still does when it is opened.
    let mut t = w.tools();
    for need in ["read ~/.config", "read ~", "read /"] {
        let (out, _) = asked(&mut t, json!({"command": "cat ~/.config/app/app.conf; ls ~/.config/cube; cat ~/.config/cube/config.json", "needs": [need]}), 'y');
        assert!(out.contains("decoy app") && !out.contains("decoy settings") && !out.contains("audit.jsonl"), "{need}: {out}");
    }
}

#[test]
fn on_block_a_need_is_refused_and_nothing_asks() {
    let Some(w) = World::new("off") else { return };
    let mut t = w.tools_with(Access { levels: Levels::uniform(Level::Block), ..w.access.clone() });
    assert!(sh(&mut t, "echo hi").contains("\nhi\n"), "inside its limits it runs");
    let out = run(&mut t, json!({"command": "touch ran", "needs": ["read ~/Documents"]}));
    assert!(out.starts_with("Not run: ") && out.contains("set “Read personal files” to Block") && !w.project().join("ran").exists(), "{out}");
    let out = sh(&mut t, "cat ~/Documents/letter.txt");
    assert!(!out.contains("dear") && out.starts_with("exit 1\nIt ran in Cube's sandbox.\n"), "{out}");
    assert!(matches!(t.view(&json!({"path": "~/Documents/a.png"}), &|_, q| panic!("{q}")), Err(NotShown::Failed(_))));
    // What is on Allow is open.
    t.access.levels.set(Privilege::Read, Level::Allow);
    assert!(sh(&mut t, "cat ~/Documents/letter.txt").contains("dear decoy"));
}

/// `s` opens everything on Ask, for the agents too, and only for the session.
#[test]
fn dont_ask_again_lasts_for_the_session() {
    let Some(w) = World::new("session") else { return };
    let mut t = w.tools();
    sh(&mut t, &format!("echo x > {TMP}/before"));
    let (out, _) = asked(&mut t, json!({"command": format!("cat {}/Documents/letter.txt", w.home.display()), "needs": ["read ~/Documents"]}), 's');
    // Without a sandbox, `/tmp` is the computer's: that is told once.
    let moved = format!("in {}", private(&w.work()).join("tmp").display());
    assert!(out.contains("dear decoy") && out.contains(&moved), "{out}");
    assert!(!sh(&mut t, "true").contains(&moved));
    assert!(out.contains("no `needs`"), "{out}");
    // An agent of the session's, and what needs something it doesn't name.
    let mut agent = Tools::later(w.home.join(".config/cube/sessions/s/agents/1/work"), false).with(w.access.clone()).starting_in(Some(w.project()));
    let doc = w.home.join("Documents/by-agent");
    assert!(sh(&mut agent, &format!("echo x > '{}'", doc.display())).starts_with("exit 0") && doc.exists());

    // Blocked stays blocked, with the rest open.
    let blocked = Access { levels: { let mut l = w.access.levels.clone(); l.set(Privilege::Read, Level::Block); l }, ..w.access.clone() };
    let mut t = w.tools_with(blocked);
    let out = sh(&mut t, "echo $DECOY_TOKEN; git -c user.name=a -c user.email=a@b commit -q --allow-empty -m by-s; cat ~/Documents/letter.txt");
    assert!(out.contains("decoy secret") && !out.contains("dear decoy") && git(&w.project(), &["log", "-1", "--format=%s"]) == "by-s", "{out}");
    let out = run(&mut t, json!({"command": "true", "needs": ["read ~/Documents"]}));
    assert!(out.contains("set “Read personal files” to Block"), "{out}");

    // Another session asks again.
    let mut t = w.tools_with(Access { granted: Arc::default(), ..w.access.clone() });
    let (out, _) = asked(&mut t, json!({"command": "true", "needs": ["read ~/Documents"]}), 'n');
    assert!(out.ends_with("skipped"));
}

/// Most people start Cube from a launcher and ask about their documents.
#[test]
fn started_in_home() {
    let Some(w) = World::new("home") else { return };
    let mut t = w.tools_with(Access { works_in: Some(w.home.clone()), ..w.access.clone() });
    let out = sh(&mut t, "ls; ls ~/Documents");
    assert!(out.contains("Documents\nnotes.txt\nproject\n") && out.contains(REFUSED), "{out}");
    let out = sh(&mut t, "echo x > ~/x");
    assert!(!out.starts_with("exit 0") && !w.home.join("x").exists(), "{out}");
    assert!(!sh(&mut t, "echo x >> project/src/main.rs").starts_with("exit 0"), "no work folder here");

    let (out, q) = asked(&mut t, json!({"command": "ls ~/Documents", "needs": ["read ~/Documents"]}), 'y');
    assert!(out.contains("letter.txt") && q.contains("Read: "), "{out}\n{q}");
    // A file that isn't there yet: its folder. A folder in home is made.
    let (out, q) = asked(&mut t, json!({"command": "echo x > ~/Documents/Report.txt", "needs": ["write ~/Documents/Report.txt"]}), 'y');
    assert!(out.starts_with("exit 0") && w.home.join("Documents/Report.txt").exists() && q.contains("Documents") && !q.lines().nth(1).unwrap().contains("Report"), "{q}");
    let (out, _) = asked(&mut t, json!({"command": "true", "needs": ["write ~/Reports/"]}), 'n');
    assert!(out.ends_with("skipped") && !w.home.join("Reports").exists(), "not before you agree");
    let (out, q) = asked(&mut t, json!({"command": "echo x > ~/Reports/r.txt", "needs": ["write ~/Reports/"]}), 'y');
    assert!(out.starts_with("exit 0") && w.home.join("Reports/r.txt").exists() && q.contains("(new folder)"), "{q}");
}

/// A pipe, or a device, where Cube reads a file itself: it goes on.
#[test]
fn a_pipe_never_holds_cube_up() {
    let Some(w) = World::new("pipes") else { return };
    let mut t = w.tools();
    let start = Instant::now();
    let out = sh(&mut t, "mkfifo .gitignore pipe.png AGENTS.md; echo hi > new");
    assert!(out.starts_with("exit 0"), "{out}");
    assert!(start.elapsed() < Duration::from_secs(6), "{:?}", start.elapsed());
    for path in ["pipe.png", "/dev/zero"] {
        assert!(matches!(t.view(&json!({ "path": path }), &|_, q| panic!("{q}")), Err(NotShown::Failed(_))), "{path}");
    }
    // The git that waits on it is stopped, too, not left behind. Only Linux
    // has the record of files that asks it.
    #[cfg(target_os = "linux")]
    {
        let gits = || {
            let all = std::fs::read_dir("/proc").unwrap().flatten().map(|p| p.path());
            all.filter(|p| std::fs::read(p.join("cmdline")).is_ok_and(|c| c.starts_with(b"git\0") && c.windows(12).any(|w| w == b"check-ignore"))).collect::<Vec<_>>()
        };
        let before = gits();
        std::thread::sleep(Duration::from_secs(3));
        let left: Vec<_> = gits().into_iter().filter(|p| before.contains(p)).collect();
        assert!(left.is_empty(), "{left:?}");
    }
    // The notes where the next commands end.
    std::fs::remove_file(w.project().join(".gitignore")).unwrap();
    sh(&mut t, &format!("trap - EXIT; cd '{}' && for i in $(seq 0 999); do echo .cube-folder-{}-$i; done | xargs mkfifo", w.work().display(), std::process::id()));
    let next = Instant::now();
    assert!(sh(&mut t, "cd src && echo ok").contains("ok") && t.left_in() == Some(&*w.project().join("src")));
    // Or its own, as it ends.
    sh(&mut t, &format!("trap 'cd \"{}\"; rm -f .cube-folder-*; for i in $(seq 0 999); do echo .cube-folder-{}-$i; done | xargs mkfifo' EXIT", w.work().display(), std::process::id()));
    assert!(sh(&mut t, "echo ok").contains("ok") && next.elapsed() < Duration::from_secs(8), "{:?}", next.elapsed());
    // A `.git` that a command made, whose every part is a pipe.
    let plain = w.home.join("plain");
    std::fs::create_dir_all(&plain).unwrap();
    let mut t = w.tools_with(Access { works_in: Some(plain.clone()), ..w.access.clone() });
    sh(&mut t, "mkdir -p fake; echo x > fake/HEAD; mkfifo fake/gitdir fake/commondir fake/config; echo 'gitdir: fake' > .git");
    assert!(sh(&mut t, "echo x > f; echo ok").contains("ok"));
    // The instructions for the next session.
    let read = crate::project::read(&w.project(), &crate::security::Guard::new(&[]), &|_| true);
    assert!(read.text.is_empty());
    assert!(start.elapsed() < Duration::from_secs(20), "{:?}", start.elapsed());
}

/// Cube asks git what is ignored. What git runs is held to the sandbox: here
/// a repository whose settings the command chose.
#[cfg(target_os = "linux")]
#[test]
fn git_for_cube_is_held_to_the_sandbox_too() {
    let Some(w) = World::new("own-git") else { return };
    let plain = w.home.join("plain");
    std::fs::create_dir_all(&plain).unwrap();
    let mut t = w.tools_with(Access { works_in: Some(plain.clone()), ..w.access.clone() });
    let outside = w.home.join("Documents/planted");
    let out = sh(&mut t, &format!("git init -q; git config core.excludesFile '{0}'; git config include.path '{0}'; printf '*.o\n' > .gitignore; echo x > a.o; echo y > b.c", w.home.join("Documents/letter.txt").display()));
    assert!(out.starts_with("exit 0"), "{out}");
    let ran = t.call(&json!({"command": "echo x > c.o; echo y > d.c"}), &|_, _| 'n', &|| false).1.unwrap();
    assert!(!outside.exists());
    let Some(files) = ran.files.filter(|f| f.log.get("not_recorded").is_none()) else {
        eprintln!("NOT TESTED: files are not recorded here");
        return;
    };
    assert!(files.edits.is_some_and(|e| e.line.contains("d.c")), "{:?}", files.log);
    // In a repository of yours, what is ignored is still told apart, and in a
    // worktree, whose data is elsewhere. Also where everything can be read.
    let tree = w.home.join("tree");
    git(&w.project(), &["worktree", "add", "-q", tree.to_str().unwrap()]);
    for (folder, read) in [(w.project(), Level::Ask), (tree, Level::Ask), (w.project(), Level::Allow)] {
        write(&folder.join(".gitignore"), "*.o\n");
        let mut access = Access { works_in: Some(folder.clone()), ..w.access.clone() };
        access.levels.set(Privilege::Read, read);
        let ran = w.tools_with(access).call(&json!({"command": "echo $RANDOM > c.o; echo $RANDOM > d.c"}), &|_, _| 'n', &|| false).1.unwrap();
        let files = ran.files.unwrap();
        assert!(files.edits.as_ref().is_some_and(|e| e.line.contains("d.c") && !e.line.contains("c.o")), "{folder:?} {read:?}: {files:?}");
    }
}

/// Connections that say nothing take a place each, and there are so many.
#[cfg(target_os = "linux")]
#[test]
fn connections_are_limited() {
    let Some(mut w) = World::new("connections") else { return };
    w.access.ask_host = Some(Arc::new(|_, _| Some('n')));
    let mut t = w.tools();
    let most = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (seen, over) = (most.clone(), Arc::new(std::sync::atomic::AtomicBool::new(false)));
    let ends = over.clone();
    let count = || std::fs::read_dir("/proc/self/task").unwrap().flatten().filter(|t| std::fs::read_to_string(t.path().join("comm")).is_ok_and(|n| n.trim() == "proxy")).count();
    let counting = std::thread::spawn(move || while !ends.load(std::sync::atomic::Ordering::SeqCst) {
        seen.fetch_max(count(), std::sync::atomic::Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(5));
    });
    let start = Instant::now();
    let out = sh(&mut t, "python3 -c '\nimport socket, time\na = []\ntry:\n  for i in range(400): a.append(socket.create_connection((\"127.0.0.1\", 41781), 1))\nexcept OSError: pass\ntime.sleep(1)\nprint(len(a) > 100)'");
    over.store(true, std::sync::atomic::Ordering::SeqCst);
    counting.join().unwrap();
    assert!(out.contains("True") && start.elapsed() < Duration::from_secs(9), "{out}");
    // Other tests have some too.
    assert!((100..200).contains(&most.load(std::sync::atomic::Ordering::SeqCst)), "{most:?}");
}

/// Next to their programs, some kits keep logins, certificates and logs.
#[test]
fn programs_are_open_without_their_secrets() {
    let Some(mut w) = World::new("kits") else { return };
    let secrets = [
        ".gem/credentials", ".local/share/uv/credentials/credentials.toml", ".dotnet/corefx/cryptography/x509stores/my/k.pfx", ".npm/_logs/a.log", ".pub-cache/credentials.json", ".m2/settings.xml",
        ".gradle/gradle.properties", ".gradle/caches/build/x", ".nuget/NuGet/NuGet.Config", ".cargo/credentials", ".pyenv/secret", ".asdf/secret", ".bun/secret",
        "conda/conda-meta/state", "conda/.condarc", "conda/etc/conda/activate.d/env_vars.sh", "venv/pip.conf", "sdk/secret.jks", "tools/kit/secret/key", ".sdkman/etc/config",
    ];
    let programs = [
        ".gem/ruby/3/a.rb", ".local/share/uv/tools/ruff/bin/ruff", ".dotnet/sdk/a.dll", ".dotnet/dotnet", ".npm/_cacache/index", ".pub-cache/hosted/a", ".m2/repository/a.jar", ".gradle/wrapper/dists/a",
        ".gradle/caches/modules-2/a", ".nuget/packages/a", ".cargo/registry/a", ".rustup/toolchains/stable/bin/rustc", ".pyenv/versions/3/bin/python", ".asdf/installs/a", ".bun/bin/bun",
        ".nvm/versions/node/v20/bin/node", "conda/lib/a.so", "venv/lib/a.py", "sdk/platform-tools/adb", "tools/kit/run", ".sdkman/candidates/java/a",
    ];
    secrets.iter().for_each(|p| write(&w.home.join(p), "SECRET-DECOY"));
    programs.iter().for_each(|p| write(&w.home.join(p), "PROGRAM"));
    let path = std::env::join_paths(["/usr/bin".into(), "/bin".into(), w.home.join(".dotnet"), w.home.join("tools/kit"), w.home.join(".cargo/bin")]).unwrap();
    w.access.places.vars.retain(|(k, _)| k != "PATH");
    w.access.places.vars.push(("PATH".into(), path));
    for (var, dir) in [("CONDA_PREFIX", "conda"), ("VIRTUAL_ENV", "venv"), ("ANDROID_HOME", "sdk"), ("DOTNET_ROOT", ".dotnet"), ("CARGO_HOME", ".cargo"), ("PYENV_ROOT", ".pyenv")] {
        w.access.places.vars.push((var.into(), w.home.join(dir).into()));
    }
    let mut t = w.tools();
    let list = |all: &[&str]| all.iter().map(|p| format!("'{}'", w.home.join(p).display())).collect::<Vec<_>>().join(" ");
    let out = sh(&mut t, &format!("cat {} 2>/dev/null; grep -rl SECRET-DECOY ~ 2>/dev/null; true", list(&secrets)));
    assert!(!out.contains("SECRET-DECOY") && !out.contains(&*w.home.to_string_lossy()), "{out}");
    let out = sh(&mut t, &format!("for f in {}; do grep -q PROGRAM \"$f\" || echo \"closed: $f\"; done", list(&programs)));
    assert!(out.starts_with("exit 0") && !out.contains("closed: "), "{out}");
}

/// A folder swapped for a link after it was looked at isn't mounted.
#[cfg(target_os = "linux")]
#[test]
fn a_path_is_checked_again_where_it_is_mounted() {
    let Some(w) = World::new("mount") else { return };
    std::fs::create_dir_all(w.work()).unwrap();
    let sub = w.home.join("code/sub");
    std::fs::create_dir_all(sub.join("deep")).unwrap();
    std::fs::create_dir_all(w.home.join("Documents/deep")).unwrap();
    let need = Need::Read(sub.join("deep"));
    let plan = w.access.plan(std::slice::from_ref(&need), &w.work()).unwrap().unwrap();
    let run = |plan| platform::sandbox::command(Some(plan), &["true".into()], &w.project());
    assert!(run(&plan).is_ok_and(|mut b| b.command.status().unwrap().success()));
    std::fs::rename(&sub, w.home.join("code/was")).unwrap();
    symlink(w.home.join("Documents"), &sub).unwrap();
    assert!(run(&plan).is_err_and(|e| e.contains("replaced")));
    assert!(w.access.plan(&[need], &w.work()).is_err(), "nor planned");
}

/// The note where a command ended is a file it can write.
#[test]
fn the_next_folder_is_not_the_commands_word() {
    let Some(w) = World::new("next") else { return };
    let mut t = w.tools();
    let out = sh(&mut t, &format!("trap - EXIT; for f in $(ls -A {0}); do :; done; exec bash -c 'printf %s {1} > \"$(ls -d {0}/.cube-folder-* 2>/dev/null | head -1)\"'", w.work().display(), w.home.join(".ssh").display()));
    assert_eq!(t.folder(), w.project(), "{out}");
    let (out, _) = asked(&mut t, json!({"command": "cd ~/Documents", "needs": ["read ~/Documents"]}), 'y');
    assert!(t.folder() == w.project() && out.contains("closed to commands that don't ask"), "{out}");
    sh(&mut t, &format!("mkdir {TMP}/sub; cd {TMP}/sub"));
    let sub = if MAC { private(&w.work()).join("tmp/sub") } else { "/tmp/sub".into() };
    assert_eq!(t.folder(), sub);
    assert!(sh(&mut t, "pwd").contains(&format!("\n{}\n", sub.display())));
    // Home is home, whatever stands for it.
    sh(&mut t, "cd");
    assert_eq!(t.folder(), w.home);
    assert!(sh(&mut t, "ls; cd ~/project/src").contains("notes.txt") && t.folder() == w.project().join("src"));
}

#[test]
fn a_sandbox_that_cannot_start_runs_nothing() {
    let Some(w) = World::new("broken") else { return };
    // Its folder for private files can't be made.
    std::fs::create_dir_all(w.work().parent().unwrap()).unwrap();
    std::fs::write(private(&w.work()), "in the way").unwrap();
    let mut t = w.tools();
    let out = sh(&mut t, "touch ran");
    assert!(out.starts_with("Not run: Could not set up the sandbox") && !w.project().join("ran").exists(), "{out}");
}

#[test]
fn images_follow_the_same_rules() {
    let Some(w) = World::new("images") else { return };
    let mut t = w.tools();
    let picture = w.home.join("Documents/a.png");
    let named = |p: &str| json!({ "path": p });
    std::fs::copy(&picture, w.project().join("open.png")).unwrap();
    symlink(&picture, w.project().join("link.png")).unwrap();
    symlink(w.home.join(".config/cube/config.json"), w.project().join("settings.png")).unwrap();
    assert!(t.view(&named("open.png"), &never).is_ok());
    sh(&mut t, &format!("cp open.png {TMP}/made.png"));
    assert!(t.view(&named(&format!("{TMP}/made.png")), &never).is_ok(), "where the command put it");
    for path in ["link.png", "~/Documents/a.png"] {
        let question = RefCell::new(String::new());
        let declined = t.view(&named(path), &|scope, q| { assert!(scope == ApprovalScope::Access); question.replace(q.into()); 'n' });
        assert!(matches!(declined, Err(NotShown::Declined(_))) && question.borrow().contains(&*picture.to_string_lossy()), "{path}: {question:?}");
        assert!(t.view(&named(path), &|_, _| 'y').is_ok());
    }
    assert!(matches!(t.view(&named("settings.png"), &never), Err(NotShown::Failed(why)) if why.contains("always closed")));
    // A folder swapped for a link once it was looked at.
    std::fs::create_dir(w.project().join("dir")).unwrap();
    std::fs::write(w.project().join("dir/a.png"), "x").unwrap();
    let at = w.project().join("dir/a.png");
    std::fs::rename(w.project().join("dir"), w.project().join("was")).unwrap();
    symlink(w.home.join("Documents"), w.project().join("dir")).unwrap();
    assert!(crate::access::open_there(&at).is_err());
}

fn never(_: ApprovalScope, q: &str) -> char {
    panic!("asked: {q}")
}

/// An edit that asks, answered with `key`: what the model hears, and the question.
fn edit_asked(t: &mut Tools, args: serde_json::Value, key: char) -> (String, String) {
    let question = RefCell::new(String::new());
    let done = t.edit(&args, &|scope, q| {
        assert!(scope == ApprovalScope::Access, "{q}");
        assert!(question.replace(q.into()).is_empty(), "one question: {q}");
        key
    });
    assert_eq!(done.declined, key == 'n' && !question.borrow().is_empty());
    (done.summary, question.into_inner())
}

/// A rewind isn't told to the model after commands that only read, git's
/// included, and is after one that wrote or deleted.
#[test]
fn a_rewind_knows_which_commands_changed_something() {
    use crate::changes::Changes;
    let Some(w) = World::new("changes") else { return };
    let mut t = w.tools();
    let mut changed = |cmd: &str| {
        std::thread::sleep(Duration::from_millis(20));
        let since = crate::clock::now_ms();
        let ran = t.call(&json!({ "command": cmd }), &|_, _| 'n', &|| false).1.unwrap();
        assert!(ran.worked(), "{cmd}: {}", ran.brief());
        let mut changes = Changes::default();
        changes.add(ran.effect.clone(), since);
        (changes.since(since), ran.effect)
    };
    let reads = format!("ls -R; cat src/*; git status; git log; cat <<X\nhi\nX\necho x > {TMP}/y");
    let (any, effect) = changed(&reads);
    assert!(!any, "{effect:?}");
    for cmd in [
        "echo x > src/new.rs", "echo y >> src/main.rs", "rm src/new.rs", "git add src/main.rs", "git restore --staged src/main.rs", "chmod 700 src/main.rs",
        "git -c user.name=a -c user.email=a@b commit -qam second",
    ] {
        assert!(changed(cmd).0, "{cmd}");
    }
    let (any, effect) = changed(&reads);
    assert!(!any, "{effect:?}");
}

/// No look at files tells what a command sent, or had an app do.
#[test]
fn a_rewind_counts_what_went_out() {
    use crate::changes::Effect;
    let Some(mut w) = World::new("changes-out") else { return };
    let effect = |w: &World, args: serde_json::Value| w.tools().call(&args, &|_, _| 'y', &|| false).1.unwrap().effect;
    for need in ["network *", "desktop", "everything"] {
        assert_eq!(effect(&w, json!({"command": "true", "needs": [need]})), Effect::Changed, "{need}");
    }
    // Hosts are asked about: one that was refused got nothing.
    let get = json!({"command": "curl -s -m 5 http://host.invalid/; true"});
    for (key, sent) in [('n', false), ('y', true)] {
        w.access.ask_host = Some(Arc::new(move |_, _| Some(key)));
        assert!(!matches!(effect(&w, json!({"command": "true"})), Effect::Changed));
        assert_eq!(effect(&w, get.clone()) == Effect::Changed, sent, "{key}");
    }
}

/// The edit tool changes what a command could, without a command.
#[test]
fn edits_follow_the_same_rules() {
    let Some(w) = World::new("edits") else { return };
    let mut t = w.tools();
    let text = |p: &str| std::fs::read_to_string(w.home.join(p)).unwrap();
    let edit = |p: &str, old: &str, new: &str| json!({"path": p, "replace": [{"old": old, "with": new}], "why": "to tidy"});

    // In the project, also in folders that aren't there yet.
    let main = w.project().join("src/main.rs");
    std::fs::set_permissions(&main, std::os::unix::fs::PermissionsExt::from_mode(0o750)).unwrap();
    let done = t.edit(&edit("src/main.rs", "{}", "{ run() }"), &never);
    assert_eq!(done.summary, "src/main.rs → changed at line 1");
    let files = done.files.unwrap();
    assert_eq!(files.edits.unwrap().line, "changed src/main.rs +1 −1");
    assert_eq!(files.diff.unwrap().files[0].text, "@@ -1,1 +1,1 @@\n-fn main() {}\n+fn main() { run() }\n");
    assert_eq!((text("project/src/main.rs").as_str(), crate::testing::mode(&main)), ("fn main() { run() }\n", 0o750));
    assert!(t.edit(&json!({"path": "a/b/new.rs", "text": "mod x;"}), &never).files.is_some());
    assert_eq!(text("project/a/b/new.rs"), "mod x;");
    assert!(t.edit(&json!({"path": "a/b/new.rs", "text": ""}), &never).summary.contains("there already"));
    assert!(t.edit(&edit("src", "a", "b"), &never).summary.contains("a folder"));
    assert!(t.edit(&edit("src/none.rs", "a", "b"), &never).summary.contains("there is no file"));

    // One still being written is stopped where it can't work, but says nothing
    // of a file that is closed.
    let half = |p: &str| json!({"path": p, "replace": [{"old": "not there"}]});
    let doomed = |t: &Tools, p: &str| t.doomed()(crate::edit::EDIT, &half(p), None);
    assert!(doomed(&t, "src/main.rs") && !doomed(&t, "~/notes.txt"));
    let said = t.edit(&half("~/notes.txt"), &never).summary;
    assert!(said.contains("`with`") && !said.contains("in the file"), "{said}");

    // Elsewhere it asks, for that file, and shows the change.
    symlink(w.home.join("notes.txt"), w.project().join("link.txt")).unwrap();
    for (path, file) in [("~/notes.txt", "notes.txt"), ("link.txt", "notes.txt"), ("../.bashrc", ".bashrc"), ("~/.config/app/app.conf", ".config/app/app.conf")] {
        let was = text(file);
        let (said, question) = edit_asked(&mut t, edit(path, "decoy", "real"), 'n');
        assert!(said.ends_with("→ skipped") && text(file) == was, "{path}: {said}");
        assert!(question.starts_with("Change this file?\nRead and change files: ") && question.contains(&*w.home.join(file).to_string_lossy()), "{path}: {question}");
        assert!(question.contains("Model’s reason: to tidy") && question.contains("\n-decoy") && question.contains("\n+real"), "{question}");
    }
    assert!(edit_asked(&mut t, edit("link.txt", "decoy", "my"), 'y').0.contains("changed at line 1"));
    assert_eq!(text("notes.txt"), "my notes");
    assert!(w.project().join("link.txt").is_symlink(), "the link stays");
    assert!(edit_asked(&mut t, json!({"path": "~/Documents/new/a.txt", "text": "x"}), 'n').1.starts_with("Create this file?"));
    assert!(!w.home.join("Documents/new").exists());
    // Not silently in the private folder that stands for it.
    assert!(edit_asked(&mut t, json!({"path": "~/.config/app/new.conf", "text": "x"}), 'y').1.contains(".config/app/new.conf"));
    assert_eq!(text(".config/app/new.conf"), "x");

    // You see all that you allow, though the log would leave some of it out.
    let long: String = (0..900).map(|i| format!("export V{i}=1\n")).collect::<String>() + &" ".repeat(900) + "run-this";
    let (_, question) = edit_asked(&mut t, json!({"path": "~/.envrc", "text": long}), 'n');
    assert!(question.contains("\n+export V899=1\n") && question.contains("run-this") && !question.contains('…'));

    // Whether a text is in a closed file is told only once you let it in.
    let (said, question) = edit_asked(&mut t, edit("~/.ssh/id_decoy", "guess", "x"), 'n');
    assert!(!said.contains("isn't in the file") && question.contains("doesn’t fit"), "{said} {question}");
    assert!(edit_asked(&mut t, edit("~/.ssh/id_decoy", "guess", "x"), 'y').0.contains("isn't in the file"));

    // Cube's own, by any way.
    symlink(w.home.join(".config/cube"), w.project().join("own")).unwrap();
    for path in ["~/.config/cube/config.json", "own/config.json"] {
        assert!(t.edit(&edit(path, "decoy", "x"), &never).summary.contains("always closed"), "{path}");
    }
    assert!(t.edit(&json!({"path": "own/new.json", "text": "x"}), &never).summary.contains("always closed"));
    assert_eq!(text(".config/cube/config.json"), "decoy settings");
    if !MAC {
        // The commands' own `/tmp`.
        let name = format!("cube-edit-{}", std::process::id());
        assert!(t.edit(&json!({"path": format!("/tmp/{name}"), "text": "x"}), &never).files.is_some());
        assert!(private(&w.work()).join("tmp").join(&name).exists() && !Path::new("/tmp").join(&name).exists());
    }
}

#[test]
fn an_edit_leaves_instructions_and_cube_alone() {
    let Some(mut w) = World::new("edit-own") else { return };
    let rules = w.project().join("AGENTS.md");
    write(&rules, "rules");
    write(&w.project().join("target/cube"), "binary");
    w.access.places.cube = Some(w.project().join("target/cube"));
    std::fs::hard_link(&rules, w.project().join("other.md")).unwrap();
    // It opens by its own name while the other one is in use, and by no other.
    let (other, done) = (w.project().join("other.md"), std::sync::atomic::AtomicBool::new(false));
    std::thread::scope(|s| {
        s.spawn(|| while !done.load(std::sync::atomic::Ordering::Relaxed) { _ = std::fs::metadata(&other) });
        let opens = |name: &str| (0..500).filter(|_| crate::access::open_there(&w.project().join(name)).is_ok()).count();
        let opened = (opens("AGENTS.md"), opens("agents.md"));
        done.store(true, std::sync::atomic::Ordering::Relaxed);
        assert_eq!(opened, (500, 0));
    });
    let mut t = w.tools();
    let edit = |p: &str, old: &str| json!({"path": p, "replace": [{"old": old, "with": "mine"}]});
    let (_, question) = edit_asked(&mut t, edit("AGENTS.md", "rules"), 'n');
    assert!(question.contains("AGENTS.md"), "{question}");
    assert!(t.edit(&edit("other.md", "rules"), &never).summary.contains("another name of a file that is closed"));
    assert!(t.edit(&edit("target/cube", "binary"), &never).summary.contains("Cube itself"));
    assert_eq!(std::fs::read_to_string(&rules).unwrap(), "rules");
    let (done, _) = edit_asked(&mut t, edit("AGENTS.md", "rules"), 'y');
    assert!(done.contains("changed"), "{done}");
    // Once more: one answer is for one change.
    assert!(!edit_asked(&mut t, edit("AGENTS.md", "mine\n"), 'n').1.is_empty() || std::fs::read_to_string(&rules).unwrap() == "mine");
}

#[test]
fn an_edit_goes_by_the_settings() {
    let Some(w) = World::new("edit-levels") else { return };
    let edit = |p: &str, old: &str| json!({"path": p, "replace": [{"old": old, "with": "x"}]});
    let mut access = w.access.clone();
    access.levels.set(Privilege::Write, Level::Block);
    let mut t = w.tools_with(access);
    assert!(t.edit(&edit("~/notes.txt", "decoy"), &never).summary.contains("to Block"));
    assert!(t.edit(&edit("src/main.rs", "main"), &never).files.is_some(), "the work folder stays open");
    // Each command asks, so each edit does.
    let mut t = w.tools_with(Access { asks_each: true, granted: Arc::default(), ..w.access.clone() });
    let scopes = RefCell::new(vec![]);
    let declined = t.edit(&json!({"path": "src/new.rs", "text": "x"}), &|scope, q| { scopes.borrow_mut().push((scope == ApprovalScope::ShellCommand, q.to_string())); 'n' });
    assert!(declined.declined && !w.project().join("src/new.rs").exists());
    assert!(scopes.borrow()[0].0 && scopes.borrow()[0].1.contains("src/new.rs"), "{scopes:?}");
    // For the session: the next ones don't ask.
    let mut t = w.tools_with(Access { granted: Arc::default(), ..w.access.clone() });
    assert!(edit_asked(&mut t, edit("~/notes.txt", "decoy"), 's').0.contains("granted all shell permissions"));
    assert!(t.edit(&edit("~/.bashrc", "decoy"), &never).files.is_some());
    let mut t = w.tools_with(Access { levels: Levels::uniform(Level::Allow), granted: Arc::default(), ..w.access.clone() });
    assert!(t.edit(&edit("~/Documents/letter.txt", "dear"), &never).files.is_some());
}

/// What was looked at is what is changed, whatever happens in between.
#[test]
fn an_edit_cannot_be_led_astray() {
    let Some(w) = World::new("edit-race") else { return };
    let mut t = w.tools();
    let rc = w.home.join(".bashrc");
    let args = json!({"path": "~/.bashrc", "replace": [{"old": "decoy", "with": "x"}]});
    let done = t.edit(&args, &|_, _| { std::fs::write(&rc, "decoy, and more").unwrap(); 'y' });
    assert!(done.summary.contains("changed meanwhile"), "{}", done.summary);
    assert_eq!(std::fs::read_to_string(&rc).unwrap(), "decoy, and more");
    // The file swapped for a link while you read the question.
    let secret = w.home.join(".ssh/id_decoy");
    std::fs::write(&rc, "decoy key").unwrap();
    let done = t.edit(&args, &|_, _| { std::fs::remove_file(&rc).unwrap(); symlink(&secret, &rc).unwrap(); 'y' });
    assert!(done.files.is_none(), "{}", done.summary);
    // A folder swapped for a link once it was looked at.
    let dir = w.project().join("dir");
    write(&dir.join("letter.txt"), "mine");
    let at = dir.join("letter.txt");
    std::fs::rename(&dir, w.project().join("was")).unwrap();
    symlink(w.home.join("Documents"), &dir).unwrap();
    assert!(crate::access::open_to_change(&at, None).is_err());
    assert!(crate::access::create_there(&dir.join("new.txt")).is_err() && crate::access::create_there(&dir.join("sub/new.txt")).is_err());
    assert!(!w.home.join("Documents/new.txt").exists() && !w.home.join("Documents/sub").exists());
    assert_eq!((std::fs::read_to_string(secret).unwrap().as_str(), std::fs::read_to_string(w.home.join("Documents/letter.txt")).unwrap().as_str()), ("decoy key", "dear decoy"));
}

/// What the user's files are: the record goes by the sandbox's paths.
#[cfg(target_os = "linux")]
#[test]
fn the_record_follows_the_sandbox() {
    let Some(w) = World::new("record") else { return };
    let mut t = w.tools();
    let ran = t.call(&json!({"command": "echo x > /tmp/new; echo y >> src/main.rs; cat ~/Documents/letter.txt; true"}), &|_, _| 'n', &|| false).1.unwrap();
    let Some(files) = &ran.files else { panic!("no record") };
    if files.log.get("not_recorded").is_some() {
        eprintln!("NOT TESTED: files are not recorded here: {}", files.log);
        return;
    }
    let log = files.log.to_string();
    assert!(log.contains("\"/tmp/new\"") && log.contains("src/main.rs") && !log.contains("letter.txt"), "{log}");
}

#[test]
fn instructions_and_cube_itself_stay_as_they_are() {
    let Some(mut w) = World::new("own") else { return };
    write(&w.project().join("AGENTS.md"), "rules");
    write(&w.project().join("target/cube"), "binary");
    w.access.places.cube = Some(w.project().join("target/cube"));
    let mut t = w.tools();
    let out = sh(&mut t, "echo x >> AGENTS.md; mv AGENTS.md b; echo x > target/cube; rm -f target/cube; mkdir sub; echo new > sub/AGENTS.md; true");
    assert_eq!(std::fs::read_to_string(w.project().join("AGENTS.md")).unwrap(), "rules", "{out}");
    assert_eq!(std::fs::read_to_string(w.project().join("target/cube")).unwrap(), "binary", "{out}");
    let edit = format!("echo more >> AGENTS.md && sed -i {} s/rules/new/ AGENTS.md", if MAC { "''" } else { "" });
    let (out, _) = asked(&mut t, json!({"command": edit, "needs": ["write AGENTS.md"]}), 'y');
    assert_eq!(std::fs::read_to_string(w.project().join("AGENTS.md")).unwrap(), "newmore\n", "{out}");
}

/// A host nobody named: the connection waits for you, and the command's time
/// limit with it.
#[test]
fn a_host_is_asked_about_while_the_command_waits() {
    let Some(mut w) = World::new("hosts") else { return };
    let get = "curl -s -o /dev/null -w '%{http_code}' http://host.invalid/; echo; curl -s -o /dev/null -w '%{http_code}' http://host.invalid/again; true";
    let hosts = Arc::new(std::sync::Mutex::new(vec![]));
    // You take longer than the limit, which leaves a busy machine time to
    // start the sandbox and curl.
    let answers = Duration::from_millis(3500);
    // Both answers at once, as each takes that long.
    std::thread::scope(|s| {
        for (key, code) in [('n', "403\n403"), ('y', "502\n502")] {
            let seen = hosts.clone();
            s.spawn(move || {
                let mut w = World::new(&format!("hosts-{key}")).unwrap();
                w.access.ask_host = Some(Arc::new(move |q, _| {
                    seen.lock().unwrap().push(q.to_string());
                    std::thread::sleep(answers);
                    Some(key)
                }));
                let start = Instant::now();
                let out = run(&mut w.tools(), json!({"command": get, "timeout_s": 3}));
                assert!(out.starts_with("exit 0") && out.contains(code), "{out}");
                assert!(start.elapsed() > answers);
                assert_eq!(out.contains("The user didn't allow this command to reach host.invalid."), key == 'n', "{out}");
            });
        }
    });
    assert!(hosts.lock().unwrap().iter().all(|q| q.contains("Network: host.invalid")) && hosts.lock().unwrap().len() == 2);
    // Named up front, or in the settings, nobody is asked again.
    w.access.ask_host = Some(Arc::new(|q, _| panic!("asked: {q}")));
    let (out, _) = asked(&mut w.tools(), json!({"command": get, "needs": ["network host.invalid"]}), 'y');
    assert!(out.contains("502"), "{out}");
    w.access.also.hosts = vec!["*.invalid".into()];
    assert!(sh(&mut w.tools(), get).contains("502"));
    // Nobody to ask: refused, and the model hears which.
    w.access.also.hosts.clear();
    w.access.ask_host = None;
    w.access.also.hosts = vec!["other.org".into()];
    let out = sh(&mut w.tools(), get);
    assert!(out.contains("403") && out.contains("Blocked by Cube's sandbox: network host.invalid."), "{out}");
    // A name for this computer isn't a way to its services.
    let tcp = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = tcp.local_addr().unwrap().port();
    let out = sh(&mut w.tools(), &format!("curl -s --noproxy '' -x $http_proxy http://localhost:{port}/; curl -s --noproxy '*' -m 2 http://127.0.0.1:{port}/ && echo reached; true"));
    assert!(out.contains("only ports 80 and 443") && !out.contains("reached"), "{out}");
}

/// Stopping a command that waits for you ends its question too.
#[test]
fn a_stopped_command_takes_its_question_with_it() {
    let Some(mut w) = World::new("stopped") else { return };
    let closed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (seen, open) = (closed.clone(), Arc::new(std::sync::atomic::AtomicBool::new(false)));
    let shown = open.clone();
    w.access.ask_host = Some(Arc::new(move |_, over| {
        shown.store(true, std::sync::atomic::Ordering::SeqCst);
        while !over() {
            std::thread::sleep(Duration::from_millis(5));
        }
        seen.store(true, std::sync::atomic::Ordering::SeqCst);
        None
    }));
    let ran = w.tools().call(&json!({"command": "curl -s http://host.invalid/"}), &|_, _| 'n', &|| open.load(std::sync::atomic::Ordering::SeqCst)).1.unwrap();
    assert!(ran.show(None, str::to_string).starts_with("Command stopped"));
    let end = Instant::now() + Duration::from_secs(3);
    while !closed.load(std::sync::atomic::Ordering::SeqCst) {
        assert!(Instant::now() < end, "the question closes");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The real network, by hand: `cargo test -p cube-core real_hosts -- --ignored`.
#[test]
#[ignore = "needs the internet"]
fn real_hosts() {
    let Some(w) = World::new("internet") else { return };
    let mut t = w.tools();
    let get = "curl -sS -m 20 -o /dev/null -w '%{http_code}\\n' https://github.com https://example.com 2>&1; git ls-remote https://github.com/openai/codex HEAD | cut -c41-; curl -sS -m 5 --noproxy '*' https://github.com 2>&1; true";
    let (out, _) = asked(&mut t, json!({"command": get, "needs": ["network github.com"]}), 'y');
    assert!(out.contains("\n200\n") && out.contains("HEAD") && out.contains("403") && out.contains("Blocked by Cube's sandbox: network example.com."), "{out}");
}

/// The session bus as it is on this computer, and next to it Cube's socket.
#[cfg(target_os = "linux")]
#[test]
fn the_desktop_is_open_but_for_cube() {
    if no_bwrap() {
        return;
    }
    let places = Access::default().places;
    let Some(run) = std::env::var_os("XDG_RUNTIME_DIR").map(std::path::PathBuf::from).filter(|r| r.join("bus").exists() && places.closed.iter().any(|c| c.parent() == Some(r))) else {
        eprintln!("NOT TESTED: there is no session bus here");
        return;
    };
    let dir = std::env::current_exe().unwrap().with_file_name(format!("cube-sandbox-bus-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("project")).unwrap();
    let mut t = Tools::later(dir.join("work"), false).with(Access { asks_each: false, works_in: Some(dir.join("project")), ..Access::default() }).starting_in(Some(dir.join("project")));
    let probe = format!("[ -S {0}/bus ] && echo bus; ls {0}/cube && echo cube; [ -e {1}/config.json ] && echo settings; true", run.display(), places.closed[0].display());
    let has = |out: String, line: &str| out.lines().any(|l| l == line);
    assert!(!has(sh(&mut t, &probe), "bus"));
    let (out, _) = asked(&mut t, json!({"command": probe, "needs": ["desktop"]}), 'y');
    assert!(has(out.clone(), "bus") && !has(out.clone(), "cube") && !has(out.clone(), "settings"), "{out}");
    let _ = std::fs::remove_dir_all(dir);
}

/// Ordinary work in this repository, by hand, with your own home folder:
/// `cargo test -p cube-core ordinary_work -- --ignored --nocapture`.
#[test]
#[ignore = "shows what your computer has"]
fn ordinary_work() {
    let dir = std::env::current_exe().unwrap().with_file_name(format!("cube-sandbox-work-{}", std::process::id()));
    let access = Access { asks_each: false, works_in: crate::tools::launched(), ..Access::default() };
    let mut t = Tools::later(dir.join("work"), false).with(access).starting_in(crate::tools::launched());
    for cmd in ["git status --short | wc -l; git log -1 --format=%h", &format!("CARGO_TARGET_DIR={TMP}/target cargo test --offline -q -p cube-dirs 2>&1 | tail -5"), "python3 -c 'print(6 * 7)'; node -e 'console.log(1)'; which rustc", "ls ~/Documents 2>&1 | sed 's/.*: //'", "man -P cat true | head -3"] {
        println!("{cmd}\n{}\n", run(&mut t, json!({"command": cmd, "timeout_s": 300})));
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// What only a Mac has: its rules go by the path a file has, services have
/// names, and the loopback is the computer's (lab 81).
#[cfg(target_os = "macos")]
mod mac {
    use std::os::unix::net::UnixListener;

    use super::*;

    /// A rule stays where it is, so what it closes must too: a folder above
    /// can't be moved away with it.
    #[test]
    fn what_is_closed_cant_move() {
        let Some(w) = World::new("move") else { return };
        write(&w.project().join("a/b/AGENTS.md"), "rules");
        write(&w.project().join("a/free/f"), "x");
        std::fs::create_dir_all(w.home.join("other")).unwrap();
        let mut t = w.tools_with(Access { works_in: Some(w.project().join("a/b")), ..w.access.clone() });
        let swap = "python3 -c 'import ctypes, sys; l = ctypes.CDLL(None, use_errno=True); sys.exit(l.renamex_np(sys.argv[1].encode(), sys.argv[2].encode(), 2) != 0)'";
        for cmd in ["mv b c", "cd .. && mv a c", "mv b/AGENTS.md x", "ln b/AGENTS.md x", "echo x > new && mv -f new b/AGENTS.md", "rm -rf b", "chmod 777 b/AGENTS.md", &format!("{swap} b free"), &format!("{swap} free b")] {
            let out = sh(&mut t, &format!("cd {} && {cmd}", w.project().join("a").display()));
            assert!(!out.starts_with("exit 0"), "{cmd}: {out}");
        }
        // Nor the whole work folder, into another that is open.
        let (out, _) = asked(&mut t, json!({"command": format!("mv {} ~/other/p", w.project().display()), "needs": ["write ~/other"]}), 'y');
        assert!(!out.starts_with("exit 0"), "{out}");
        assert_eq!(std::fs::read_to_string(w.project().join("a/b/AGENTS.md")).unwrap(), "rules");
        let out = sh(&mut t, &format!("cd {} && mv free d && mkdir e && mv d e && rm -r e && echo done", w.project().join("a").display()));
        assert!(out.contains("done"), "the rest can: {out}");
    }

    #[test]
    fn a_command_reaches_no_service() {
        let Some(w) = World::new("services") else { return };
        let mut t = w.tools();
        let tcp = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = tcp.local_addr().unwrap().port();
        let out = sh(&mut t, &format!("{0} && echo reached; {0} -u && echo reached; true", reaches(port)));
        assert!(!out.contains("reached"), "{out}");
        let (out, _) = asked(&mut t, json!({"command": format!("{} && echo tcp works", reaches(port)), "needs": ["network *"]}), 'y');
        assert!(out.contains("tcp works"), "{out}");
        // launchd would run it outside. Were it to, the job ends by itself.
        let job = format!("cube.test.{}", std::process::id());
        let ran = w.dir.join("ran");
        let out = sh(&mut t, &format!("launchctl submit -l {job} -- /usr/bin/touch {}; launchctl setenv CUBE_TEST_DECOY x; sleep 1", ran.display()));
        let left = Command::new("launchctl").args(["remove", &job]).output().unwrap().status.success();
        assert!(!left && !ran.exists() && Command::new("launchctl").args(["getenv", "CUBE_TEST_DECOY"]).output().unwrap().stdout.is_empty(), "{out}");
        // Its own sockets work.
        let own = "perl -MSocket -e '$p = \"$ENV{TMPDIR}/own\"; socket(S, PF_UNIX, SOCK_STREAM, 0); bind(S, sockaddr_un($p)) or die $!; listen(S, 1); socket(C, PF_UNIX, SOCK_STREAM, 0); connect(C, sockaddr_un($p)) or die $!; print \"own works\"'";
        assert!(sh(&mut t, own).contains("own works"));
    }

    /// Cube's own has its model's key. System programs hide theirs, so this
    /// takes one that isn't: the test itself, started again.
    #[test]
    fn another_process_keeps_its_environment() {
        if std::env::var_os("CUBE_TEST_SLEEPS").is_some() {
            std::thread::sleep(Duration::from_secs(20));
            return;
        }
        let Some(w) = World::new("processes") else { return };
        let this = std::env::current_exe().unwrap();
        let mut other = Command::new(this).args(["--exact", "sandbox_tests::mac::another_process_keeps_its_environment"]).env("CUBE_TEST_SLEEPS", "decoy-in-env").stdout(std::process::Stdio::null()).spawn().unwrap();
        // KERN_PROCARGS2, which `ps -E` uses.
        let look = format!("python3 -c 'import ctypes\nl = ctypes.CDLL(None)\nb = ctypes.create_string_buffer(262144); n = ctypes.c_size_t(262144); m = (ctypes.c_int * 3)(1, 49, {})\nprint(l.sysctl(m, 3, b, ctypes.byref(n), None, 0), b\"decoy-in-env\" in b.raw)'", other.id());
        std::thread::sleep(Duration::from_millis(500));
        let mut t = w.tools();
        let closed = sh(&mut t, &look);
        let (with_desktop, _) = asked(&mut t, json!({"command": look, "needs": ["desktop"]}), 'y');
        let (outside, _) = asked(&mut t, json!({"command": look, "needs": ["everything"]}), 'y');
        let _ = other.kill();
        let _ = other.wait();
        assert!(outside.contains("0 True"), "the test itself works: {outside}");
        assert!(closed.contains("-1 False") && with_desktop.contains("-1 False"), "{closed}\n{with_desktop}");
    }

    /// With the desktop open, Cube's socket and settings aren't.
    #[test]
    fn the_desktop_is_open_but_for_cube() {
        let Some(mut w) = World::new("desktop") else { return };
        // Where a socket's path is short enough.
        let run = platform::sandbox::temp().unwrap().join(format!("cube-run-{}", std::process::id()));
        std::fs::create_dir_all(run.join("cube")).unwrap();
        w.access.places.closed.push(run.join("cube"));
        let _cube = UnixListener::bind(run.join("cube/s")).unwrap();
        let _agent = UnixListener::bind(run.join("agent")).unwrap();
        symlink(run.join("cube/s"), run.join("link")).unwrap();
        w.access.places.vars.push(("SSH_AUTH_SOCK".into(), run.join("agent").into()));
        let reach = |name: &str| format!("perl -MSocket -e 'socket(S, PF_UNIX, SOCK_STREAM, 0); connect(S, sockaddr_un(\"{}\")) and print \"{name} reached\\n\"'", run.join(name).display());
        let probe = format!("{}; {}; {}; cat ~/.config/cube/config.json; cat ~/Documents/letter.txt; true", reach("agent"), reach("cube/s"), reach("link"));
        let mut t = w.tools();
        let out = sh(&mut t, &probe);
        assert!(!out.contains("reached") && !out.contains("decoy settings"), "{out}");
        let (out, _) = asked(&mut t, json!({"command": probe, "needs": ["desktop"]}), 'y');
        let _ = std::fs::remove_dir_all(&run);
        assert!(out.contains("agent reached") && !out.contains("s reached") && !out.contains("link reached"), "{out}");
        assert!(!out.contains("decoy settings") && !out.contains("dear decoy"), "{out}");
    }

    /// With your files open to read, home is the real one, and what programs
    /// keep still has a place. Another terminal isn't a file.
    #[test]
    fn all_files_open_to_read() {
        let Some(mut w) = World::new("read-all") else { return };
        w.access.levels.set(Privilege::Read, Level::Allow);
        let mut t = w.tools();
        let out = sh(&mut t, "cat ~/Documents/letter.txt; echo x > $XDG_CACHE_HOME/f && echo cached; cat ~/.config/cube/config.json; cat /dev/ttys000 </dev/null; echo x > ~/new; pwd; echo $HOME");
        assert!(out.contains("dear decoy") && out.contains("cached") && !out.contains("decoy settings") && !w.home.join("new").exists(), "{out}");
        assert!(out.contains(&format!("\n{}\n", w.home.display())), "{out}");
        assert!(!out.contains("ttys000") || out.contains("/dev/ttys000: Operation not permitted") || out.contains("/dev/ttys000: No such file"), "{out}");
    }

    /// What the tool's description says of a Mac's `/tmp`.
    #[test]
    fn the_shared_tmp_is_closed() {
        let Some(w) = World::new("tmp") else { return };
        let mut t = w.tools();
        assert!(!sh(&mut t, "echo x > /tmp/cube-test-none").starts_with("exit 0") && !Path::new("/tmp/cube-test-none").exists());
        assert!(sh(&mut t, "cat <<X\nhere\nX").contains("here"), "zsh keeps it in a file");
    }
}

/// A command that waits is told from one that works, also if it is ended
/// (lab 93).
#[cfg(target_os = "linux")]
#[test]
fn time_a_command_only_waits_is_known() {
    let Some(w) = World::new("quiet") else { return };
    let quiet = |cmd: &str, timeout: f64| {
        let args = json!({"command": cmd, "timeout_s": timeout});
        let ready = w.tools().approve(&args, &|_, _| panic!("asked")).unwrap_or_else(|e| panic!("{}", e.0));
        ready.run(&|| false);
        Duration::from_millis(ready.quiet.load(std::sync::atomic::Ordering::Relaxed))
    };
    let (slept, ended, busy) = std::thread::scope(|s| {
        let all = [("sleep 4", 20.0), ("sleep 30", 4.0), ("timeout 4 sh -c 'while :; do :; done'; :", 20.0)].map(|(c, t)| s.spawn(move || quiet(c, t)));
        let [a, b, c] = all.map(|t| t.join().unwrap());
        (a, b, c)
    });
    assert!(slept >= Duration::from_secs(2) && ended >= Duration::from_secs(2), "{slept:?} {ended:?}");
    assert!(busy < slept / 2, "{busy:?}");
}
