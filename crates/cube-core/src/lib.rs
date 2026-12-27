//! Cube's engine: the task loop (`agent`), always-on mode (`ambient`), the
//! shell tool, settings, and the per-OS wording. Frontends hold an
//! `ambient::Handle`: what Cube shows (`ambient::Board`), and the commands
//! that the engine, at the `ambient::Link` end, reads. A task reports and
//! asks through an `agent::Console`.

pub mod access;
mod ahead;
pub mod agent;
pub mod ambient;
pub mod clock;
pub mod config;
mod desk;
#[cfg(test)]
mod fake;
pub mod files;
pub mod folders;
mod holds;
pub mod images;
pub mod os;
mod project;
// Only commands that are held to a plan go through it: on Linux, for now.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod proxy;
mod repeats;
#[cfg(all(test, target_os = "linux"))]
mod sandbox_tests;
pub mod security;
pub mod sessions;
pub mod subagent;
pub mod tools;
pub mod triage;
