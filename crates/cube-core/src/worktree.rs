//! A git worktree for a background agent, if the main agent wants one for it
//! (`worktree` in `start_agent`) and names it: a checkout of its own on a branch
//! of its own, both of that name, in `.cube/worktrees` at the top of the
//! repository. There the folder is open to the main agent like the rest of its
//! work folder, and git ignores it.
//!
//! Making one is a shell command like the main agent's own, held to the same
//! limits (`Tools::approve`): a checkout runs the repository's hooks and filters,
//! which a command could have written. Merging it and taking it away is the main
//! agent's: nothing of an agent's work is ever deleted by itself.

use std::path::{Path, PathBuf};

use platform::sandbox::canonical;
use serde_json::json;

use crate::tools::{Ask, Ran, Tools};

/// Where they are in a repository.
const AT: &str = ".cube/worktrees";
/// The longest name, in characters.
const NAME: usize = 50;
/// Seconds the checkout may take.
const WITHIN: u32 = 300;

/// One that can be made.
#[derive(Debug, PartialEq)]
pub(crate) struct Planned {
    name: String,
    /// The top of the repository.
    root: PathBuf,
    /// Where it will be.
    pub at: PathBuf,
    /// Where the agent starts: the same place in the repository as without it.
    inside: PathBuf,
}

/// The worktree `name` of the repository around `folder`. Err: there can't be one.
pub(crate) fn plan(name: &str, folder: &Path) -> Result<Planned, String> {
    if name.is_empty() || name.len() > NAME || name.starts_with('-') || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        return Err(format!("a worktree's name has 1 to {NAME} letters, digits or hyphens, and no hyphen first"));
    }
    let folder = canonical(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    let Some(root) = folder.ancestors().find(|d| d.join(".git").exists()) else {
        return Err(format!("{} is in no git repository, so there can be no worktree. Start the agent without `worktree`", folder.display()));
    };
    // By its parts, so that Windows gets no `/` in it: `cmd` takes that for a switch.
    let at: PathBuf = root.join(AT).join(name).components().collect();
    if at.symlink_metadata().is_ok() {
        return Err(format!("there is a worktree {name} already, at {}. Choose another name", at.display()));
    }
    Ok(Planned { name: name.into(), root: root.into(), inside: at.join(folder.strip_prefix(root).unwrap_or(Path::new(""))), at })
}

/// The command that makes `name`, at the top of the repository. The name is
/// checked: nothing in it means anything to a shell.
fn script(name: &str) -> String {
    let add = format!("git worktree add --quiet -b {name} {AT}/{name} HEAD");
    if cfg!(windows) {
        format!("New-Item -ItemType Directory -Force .cube | Out-Null; if (-not (Test-Path .cube/.gitignore)) {{ Set-Content -Encoding ascii .cube/.gitignore '*' }}; {add}; exit $LASTEXITCODE")
    } else {
        format!("mkdir -p .cube && {{ [ -e .cube/.gitignore ] || echo '*' > .cube/.gitignore; }} && {add}")
    }
}

/// What came of making one.
pub(crate) enum Made {
    /// Where the agent starts.
    Yes(PathBuf),
    /// Why not, for the model.
    No(String),
    /// Approval didn't come through.
    Declined,
}

impl Planned {
    /// Make it with `tools`, which may do what the main agent's commands may.
    /// Also its log summary, and what ran.
    pub(crate) fn make(&self, tools: Tools, ask: &Ask, halt: &dyn Fn() -> bool) -> (Made, String, Option<Ran>) {
        let mut tools = tools.starting_in(Some(self.root.clone()));
        let (summary, ran) = match tools.approve(&json!({"command": script(&self.name), "timeout_s": WITHIN}), ask) {
            Ok(ready) => {
                let (summary, ran) = ready.run(halt);
                (summary, Some(ran))
            }
            Err(not_run) => *not_run,
        };
        let made = match &ran {
            None => Made::Declined,
            Some(r) if r.worked() && self.at.is_dir() => Made::Yes(if self.inside.is_dir() { self.inside.clone() } else { self.at.clone() }),
            Some(r) => {
                // Stopped halfway, git leaves files that look deleted.
                let left = if self.at.exists() { format!(". An incomplete one is left at {}: remove it (`git worktree remove -f -f`) and its branch, and don't work in it", self.at.display()) } else { String::new() };
                Made::No(format!("the worktree {} couldn't be made: {}{left}", self.name, r.brief()))
            }
        };
        (made, summary, ran)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Temp, git, write};

    fn repository(name: &str) -> (Temp, PathBuf) {
        let dir = Temp::made(name);
        let root = canonical(&dir).unwrap();
        git(&root, &["init", "-q", "-b", "main"]);
        write(&root.join("sub/a.txt"), "one\n");
        git(&root, &["add", "."]);
        git(&root, &["commit", "-q", "-m", "first"]);
        (dir, root)
    }

    #[test]
    fn a_name_is_safe_in_a_shell_and_on_disk() {
        let (_dir, root) = repository("cube-worktree-names");
        for bad in ["", "-f", "a b", "../x", "a/b", "a;b", "$x", "naïve", &"x".repeat(NAME + 1)] {
            assert!(plan(bad, &root).is_err(), "{bad:?}");
        }
        assert!(plan("fix-login-2", &root).is_ok());
    }

    #[test]
    fn only_in_a_repository_and_only_once() {
        let (_dir, root) = repository("cube-worktree-place");
        let p = plan("fix", &root.join("sub")).unwrap();
        assert_eq!((&p.root, &p.at, &p.inside), (&root, &root.join(AT).join("fix"), &root.join(AT).join("fix/sub")));
        // Paths are equal whichever separator they have.
        assert!(!cfg!(windows) || !format!("{} {}", p.at.display(), p.inside.display()).contains('/'), "{p:?}");
        std::fs::create_dir_all(&p.at).unwrap();
        assert!(plan("fix", &root).is_err());
        let none = Temp::made("cube-worktree-none");
        // The temporary folder may be in a repository itself.
        if !canonical(&none).unwrap().ancestors().any(|d| d.join(".git").exists()) {
            assert!(plan("fix", &none).is_err());
        }
    }

    /// Pausing kills the checkout in the middle, and the model hears what is left.
    #[cfg(unix)]
    #[test]
    fn half_a_checkout_is_no_place_to_work() {
        let (_dir, root) = repository("cube-worktree-half");
        write(&root.join(".gitattributes"), "* filter=slow\n");
        git(&root, &["add", "."]);
        git(&root, &["commit", "-q", "-m", "second"]);
        git(&root, &["config", "filter.slow.smudge", "touch \"$(git rev-parse --git-common-dir)/began\"; sleep 20; cat"]);
        let p = plan("fix", &root).unwrap();
        let tools = Tools::later(root.join("../cube-worktree-half-work"), true);
        let began = || root.join(".git/began").exists() || p.at.join(".git").exists();
        let (Made::No(why), ..) = p.make(tools, &|_, _| 'y', &began) else { panic!("made") };
        let _ = std::fs::remove_dir_all(root.join("../cube-worktree-half-work"));
        assert!(why.contains(&*p.at.to_string_lossy()) && plan("fix", &root).is_err(), "{why}");
        git(&root, &["worktree", "remove", "-f", "-f", ".cube/worktrees/fix"]);
        git(&root, &["branch", "-D", "fix"]);
        assert!(plan("fix", &root).is_ok());
    }

    /// Without the sandbox, which `sandbox_tests` has.
    #[cfg(unix)]
    #[test]
    fn the_command_makes_a_branch_that_git_status_doesnt_show() {
        let (_dir, root) = repository("cube-worktree-script");
        let run = |name: &str| std::process::Command::new("sh").args(["-c", &script(name)]).current_dir(&root).output().unwrap();
        for name in ["fix", "other"] {
            let out = run(name);
            assert!(out.status.success(), "{out:?}");
        }
        let at = root.join(AT).join("fix");
        assert_eq!(std::fs::read_to_string(at.join("sub/a.txt")).unwrap(), "one\n");
        assert_eq!(git(&at, &["branch", "--show-current"]), "fix");
        assert_eq!(git(&root, &["status", "--porcelain"]), "", "it is ignored");
        write(&at.join("sub/a.txt"), "two\n");
        git(&at, &["commit", "-qam", "second"]);
        assert_eq!(std::fs::read_to_string(root.join("sub/a.txt")).unwrap(), "one\n", "the checkout is its own");
        git(&root, &["merge", "-q", "fix"]);
        assert_eq!(std::fs::read_to_string(root.join("sub/a.txt")).unwrap(), "two\n");
        // A branch of that name.
        assert!(!run("main").status.success());
    }
}
