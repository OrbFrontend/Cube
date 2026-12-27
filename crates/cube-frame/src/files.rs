//! Which files a shell command read and changed, as a platform that can tell
//! found them (lab 71: Linux only so far).

use std::path::PathBuf;

/// By what came of each file: one read and then changed is only in
/// `changed`, and one that was made and removed again isn't here. Folders
/// end in a slash, and are left out where a file in them is listed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Touched {
    /// With the lines added and removed, for a small text file.
    pub changed: Vec<(PathBuf, Option<(usize, usize)>)>,
    pub created: Vec<PathBuf>,
    pub deleted: Vec<PathBuf>,
    /// Opened for reading. Not the system's own files.
    pub read: Vec<PathBuf>,
    /// What it tried to open or change and couldn't: paths as the command sees
    /// them, and whether it was to change them.
    pub refused: Vec<(PathBuf, bool)>,
    /// Files past the most a command is followed for: in none of the lists.
    pub missed: usize,
}
