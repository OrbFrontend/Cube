//! Input vocabulary shared by the platform layers.

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Button {
    Left,
    Right,
}

/// Where events go: one process without moving your pointer (tier 2:
/// macOS posts to the pid, Windows posts window messages, Wayland has no
/// equivalent), or the whole system (tier 3).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Route {
    Pid(i32),
    Global,
}
