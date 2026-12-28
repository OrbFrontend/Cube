//! Which files a shell command read and changed, as a platform that can tell
//! found them (lab 71: Linux only so far).

use std::collections::BTreeMap;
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
    /// Files past the most a command is followed for: in none of the lists.
    pub missed: usize,
    /// What small files of `changed` held before and after, and those of
    /// `deleted` before. Cube compares the edits among them, and keeps none.
    pub texts: BTreeMap<PathBuf, (Vec<u8>, Vec<u8>)>,
}
