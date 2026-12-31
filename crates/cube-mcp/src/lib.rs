//! Model Context Protocol servers (lab 95): programs and services that offer
//! tools of their own, such as Blender's. `servers` finds those set up on this
//! computer, for Cube or for another app, and `Client` talks to one. Neither
//! asks the user anything or decides what may run: cube-core's `mcp` does.

mod client;
mod http;
mod pipe;
mod servers;

pub use client::{Client, Fail, Tool};
pub use servers::{Place, Run, Server, find, known, own_file};

/// Whether to stop waiting: the user paused or quit.
pub type Halt<'a> = &'a dyn Fn() -> bool;

/// The largest message taken from a server: a big picture fits.
const LARGEST: u64 = 64 << 20;
