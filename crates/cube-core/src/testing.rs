//! What tests share: folders of their own, and a computer that isn't yours.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

use crate::access::Access;
use crate::ambient::ApprovalScope;
use crate::tools::Tools;

/// A path for a test's own files, in the temporary folder. What is there is
/// gone at the end.
pub(crate) struct Temp(pub(crate) PathBuf);

impl Temp {
    pub(crate) fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        Self(dir)
    }

    /// The same, with the folder there.
    pub(crate) fn made(name: &str) -> Self {
        let dir = Self::new(name);
        std::fs::create_dir_all(&*dir).unwrap();
        dir
    }
}

#[cfg(unix)]
impl Temp {
    /// A folder that a call has to ask for: commands have a /tmp of their own.
    pub(crate) fn closed(name: &str) -> Self {
        let dir = std::env::current_exe().unwrap().with_file_name(format!("{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl std::ops::Deref for Temp {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Tools {
    /// With a work dir of its own.
    pub(crate) fn in_temp(name: &str, session_approved: bool) -> (Temp, Self) {
        let dir = Temp::new(name);
        let tools = Self::new(dir.to_path_buf(), session_approved).unwrap();
        (dir, tools)
    }
}

#[cfg(unix)]
pub(crate) fn mode(p: &Path) -> u32 {
    std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(p).unwrap().permissions()) & 0o777
}

pub(crate) fn write(at: &Path, text: &str) {
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    std::fs::write(at, text).unwrap();
}

pub(crate) fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git").args(["-c", "user.name=a", "-c", "user.email=a@b", "-c", "core.autocrlf=false"]).args(args).current_dir(dir).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap().trim().into()
}

/// Run a call that asks, answered with `key`: what the model reads, and the question.
pub(crate) fn asked(t: &mut Tools, args: Value, key: char) -> (String, String) {
    let question = RefCell::new(String::new());
    let (summary, ran) = t.call(&args, &|scope, q| {
        assert!(scope == ApprovalScope::Access, "{q}");
        assert!(question.replace(q.into()).is_empty(), "one question for all: {q}");
        key
    }, &|| false);
    (ran.map_or(summary, |r| r.show(Some(t), str::to_string)), question.into_inner())
}

/// Run a call that must not ask, and what the model reads.
pub(crate) fn run(t: &mut Tools, args: Value) -> String {
    let ran = t.call(&args, &|_, q| panic!("asked: {q}"), &|| false).1.unwrap();
    ran.show(Some(t), str::to_string)
}

/// A computer of its own, more or less, for the tests of the sandbox.
pub(crate) struct World {
    pub(crate) dir: PathBuf,
    pub(crate) home: PathBuf,
    pub(crate) access: Access,
}

impl World {
    pub(crate) fn project(&self) -> PathBuf {
        self.home.join("project")
    }

    pub(crate) fn work(&self) -> PathBuf {
        self.access.session.as_ref().unwrap().join("work")
    }

    pub(crate) fn tools(&self) -> Tools {
        self.tools_with(self.access.clone())
    }

    pub(crate) fn tools_with(&self, access: Access) -> Tools {
        let start = access.works_in.clone();
        Tools::later(self.work(), false).with(access).starting_in(start)
    }
}

impl Drop for World {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            // Frames have folders that nobody may look into.
            let _ = Command::new("chmod").args(["-R", "u+rwX"]).arg(&self.dir).stderr(std::process::Stdio::null()).status();
            // On a Mac it isn't next to the work dir.
            for work in [self.work(), self.work().with_file_name("agents/1/work")] {
                let _ = std::fs::remove_dir_all(crate::access::private(&work));
            }
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}
