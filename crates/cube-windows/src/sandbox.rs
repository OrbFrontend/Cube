//! Shell commands can't be held to a `Plan` on Windows yet: every privilege says
//! so, and cube-core asks about each command instead.

use std::ffi::OsString;
use std::path::Path;
use std::process::Command;

pub use cube_frame::sandbox::{Limits, Net, Place, Plan, Point, Privilege};

const NOT_YET: &str = "Cube can't limit commands on Windows yet";

pub fn limits() -> Limits {
    cube_frame::sandbox::all(Err(NOT_YET))
}

/// A command that hasn't started.
pub struct Boxed {
    pub command: Command,
}

/// `run`, a program and its arguments, held to `plan`, in `folder`.
pub fn command(_plan: Option<&Plan>, _run: &[OsString], _folder: &Path) -> Result<Boxed, String> {
    Err(NOT_YET.into())
}
