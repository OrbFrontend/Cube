//! Model Context Protocol servers (lab 95): programs and services that offer
//! tools of their own. `servers` finds those set up on this
//! computer, for Cube or for another app, and `Client` talks to one. `oauth`
//! signs the user in to those that want it. Neither
//! asks the user anything or decides what may run: cube-core's `mcp` does.

mod client;
mod http;
mod oauth;
mod pipe;
mod servers;

pub use client::{Client, Fail, Tool};
pub use servers::{OWN, Place, Run, Server, add, find, given, keep, own_file, remove};

/// Whether to stop waiting: the user paused or quit.
pub type Halt<'a> = &'a dyn Fn() -> bool;

/// The largest message taken from a server: a big picture fits.
const LARGEST: u64 = 64 << 20;
