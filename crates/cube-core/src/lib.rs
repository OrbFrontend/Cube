//! Cube's engine: the task loop (`agent`), always-on mode (`ambient`), the
//! shell tool, settings, and the per-OS wording. Frontends drive it through
//! `ambient::Link`'s commands and read what it shows from `ambient::Shared`.

pub mod agent;
pub mod ambient;
pub mod config;
pub mod os;
pub mod tools;
pub mod triage;
