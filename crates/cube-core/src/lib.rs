//! Cube's engine: the task loop (`agent`), always-on mode (`ambient`), the
//! shell tool, settings, and the per-OS wording. Frontends hold an
//! `ambient::Handle`: what Cube shows (`ambient::Board`), and the commands
//! that the engine, at the `ambient::Link` end, reads. A task reports and
//! asks through an `agent::Console`.

pub mod access;
mod ahead;
pub mod agent;
pub mod ambient;
mod calls;
mod changes;
pub mod clock;
pub mod config;
mod desk;
pub mod diff;
pub mod edit;
#[cfg(test)]
mod fake;
pub mod files;
pub mod folders;
mod holds;
pub mod images;
pub mod mcp;
pub mod mentions;
pub mod os;
mod project;
// Windows can't make a command go through it.
#[cfg_attr(windows, allow(dead_code))]
mod proxy;
pub mod reach;
mod repeats;
#[cfg(all(test, unix))]
mod sandbox_tests;
#[cfg(all(test, windows))]
mod sandbox_tests_windows;
mod scripts;
pub mod secrets;
pub mod security;
pub mod sessions;
pub mod settings;
pub mod skills;
mod stalls;
pub mod subagent;
#[cfg(test)]
mod testing;
pub mod tools;
pub mod triage;
mod worktree;
