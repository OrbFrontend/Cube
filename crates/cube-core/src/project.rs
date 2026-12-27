//! The user's instructions for a project: `AGENTS.md` in the folder Cube
//! works from, and in those above it up to the repository's root.

use std::io::Read;
use std::path::{Path, PathBuf};

use crate::security::Guard;

const FILE: &str = "AGENTS.md";

/// Bytes of instructions the model gets at most, about 8k tokens: every
/// request repeats them.
const MAX: usize = 32 * 1024;

/// What `read` found.
pub(crate) struct Project {
    /// For the head of the conversation; empty when there is nothing to follow.
    pub text: String,
    /// What the user should know: a line for each.
    pub notes: Vec<String>,
}

/// The instructions for `folder`, blacked out by the security rules. A file
/// that is a link came with the project, and could lead to anything of yours:
/// `may_read` says whether that is open.
pub(crate) fn read(folder: &Path, guard: &Guard, may_read: &dyn Fn(&Path) -> bool) -> Project {
    let mut notes = vec![];
    let mut text = String::new();
    let mut left = MAX;
    for f in &files(folder) {
        let shown = crate::tools::visible(&f.to_string_lossy());
        let at = f.canonicalize().unwrap_or_else(|_| f.clone());
        #[cfg(windows)]
        let at = platform::shell::plain_path(&at);
        if at != *f && !may_read(&at) {
            notes.push(format!("Not following {shown}: it leads to {}, which is closed to commands", crate::tools::visible(&at.to_string_lossy())));
            continue;
        }
        match contents(&at, &mut left) {
            Ok(t) if t.is_empty() => {}
            Ok(t) => {
                text.push_str(&format!("\n--- {shown}\n{}\n", guard.scrub(&t).0));
                notes.push(format!("Following {shown}"));
            }
            Err(e) => notes.push(format!("Could not read {shown}: {e}")),
        }
    }
    if !text.is_empty() {
        text = format!(
            "The user's instructions for this project. Follow them for work in it. What the user writes to you comes before them, and a later file before an earlier one.\n{text}--- end of the project's instructions"
        );
    }
    Project { text, notes }
}

/// The instruction files for `folder`, the closest last. Without a repository
/// only its own: the folders above may be anyone's.
pub(crate) fn files(folder: &Path) -> Vec<PathBuf> {
    let Ok(folder) = folder.canonicalize() else { return vec![] };
    #[cfg(windows)]
    let folder = platform::shell::plain_path(&folder);
    let root = folder.ancestors().find(|d| d.join(".git").exists()).unwrap_or(&folder);
    let within = folder.ancestors().take_while(|d| d.starts_with(root));
    let mut files: Vec<PathBuf> = within.map(|d| d.join(FILE)).filter(|f| f.is_file()).collect();
    files.reverse();
    files
}

/// A file's text, of which at most `left` bytes, and what that leaves.
fn contents(file: &Path, left: &mut usize) -> std::io::Result<String> {
    let mut bytes = vec![];
    crate::access::open_there(file)?.take(*left as u64 + 1).read_to_end(&mut bytes)?;
    let cut = bytes.len() > *left;
    bytes.truncate(*left);
    // Not in the middle of a character.
    if cut
        && let Err(e) = std::str::from_utf8(&bytes)
        && e.error_len().is_none()
    {
        bytes.truncate(e.valid_up_to());
    }
    *left -= bytes.len();
    let text = String::from_utf8_lossy(&bytes);
    let text = text.trim_start_matches('\u{feff}').trim();
    Ok(if cut { format!("{text}\n[Cut here, as it is too long. Read the rest from the file.]") } else { text.to_string() })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder with a repository in it, and a folder in that.
    struct Place {
        dir: PathBuf,
        repo: PathBuf,
        sub: PathBuf,
    }

    impl Place {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("cube-project-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(dir.join("repo/.git")).unwrap();
            std::fs::create_dir_all(dir.join("repo/a/b")).unwrap();
            let dir = dir.canonicalize().unwrap();
            #[cfg(windows)]
            let dir = platform::shell::plain_path(&dir);
            Self { repo: dir.join("repo"), sub: dir.join("repo").join("a").join("b"), dir }
        }
    }

    impl Drop for Place {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn read_in(folder: &Path) -> Project {
        read(folder, &Guard::new(&crate::config::Config::default().rules()), &|_| false)
    }

    #[test]
    fn the_repositorys_files_the_closest_last() {
        let p = Place::new("walk");
        for (dir, text) in [(&p.dir, "outside"), (&p.repo, "of the repo"), (&p.sub, "\u{feff}of b\n")] {
            std::fs::write(dir.join(FILE), text).unwrap();
        }
        assert_eq!(files(&p.sub), [p.repo.join(FILE), p.sub.join(FILE)]);
        let read = read_in(&p.sub);
        let (repo, sub) = (read.text.find("\nof the repo\n").unwrap(), read.text.find("\nof b\n").unwrap());
        assert!(repo < sub && !read.text.contains("outside"), "{}", read.text);
        assert_eq!(read.notes, [&p.repo, &p.sub].map(|d| format!("Following {}", d.join(FILE).display())));
        // Without a repository, the folders above don't count.
        std::fs::remove_dir(p.repo.join(".git")).unwrap();
        assert_eq!(files(&p.sub), [p.sub.join(FILE)]);
        for none in [p.repo.join("a"), p.dir.join("gone")] {
            let read = read_in(&none);
            assert!(read.text.is_empty() && read.notes.is_empty());
        }
    }

    #[test]
    fn long_files_are_cut_and_secrets_blacked_out() {
        let p = Place::new("long");
        std::fs::write(p.repo.join(FILE), "\u{2713}".repeat(MAX)).unwrap();
        std::fs::write(p.sub.join(FILE), "more").unwrap();
        let read = read_in(&p.sub);
        assert!(read.text.len() < MAX + 1_000 && !read.text.contains('\u{fffd}'));
        assert_eq!(read.text.matches("[Cut here").count(), 2, "both say so");
        std::fs::write(p.repo.join(FILE), "the key is sk-0123456789abcdefghijklmn").unwrap();
        assert!(read_in(&p.repo).text.contains("the key is [redacted]"));
    }

    /// One that is a link could show the model any file of yours.
    #[cfg(unix)]
    #[test]
    fn a_link_is_followed_only_to_what_is_open() {
        let p = Place::new("link");
        std::fs::write(p.dir.join("secret"), "the secret").unwrap();
        std::os::unix::fs::symlink(p.dir.join("secret"), p.repo.join(FILE)).unwrap();
        let closed = read_in(&p.repo);
        assert!(closed.text.is_empty() && closed.notes[0].starts_with("Not following"), "{:?}", closed.notes);
        let open = read(&p.repo, &Guard::new(&crate::config::Config::default().rules()), &|at| at == p.dir.join("secret"));
        assert!(open.text.contains("the secret"));
    }
}
