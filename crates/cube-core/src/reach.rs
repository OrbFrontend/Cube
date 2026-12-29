//! What Cube can reach on this desktop: the permissions it needs.

pub struct Reach {
    pub ax: bool,
    pub screen: bool,
    pub input: bool,
    /// A command that makes capture cheap (Linux: KWin's screenshot grant).
    pub capture_fix: Option<String>,
}

impl Reach {
    /// Check now. On Linux other programs answer that, and one that hangs (a
    /// portal without a desktop, over SSH) holds up the thread that asks.
    pub fn check() -> Self {
        Self {
            ax: platform::ax::is_trusted(),
            screen: platform::session::can_record_screen(),
            input: platform::session::can_listen_to_input(),
            capture_fix: platform::session::capture_fix(),
        }
    }

    /// Nothing left to set up.
    pub fn ready(&self) -> bool {
        self.ax && self.screen && self.input && self.capture_fix.is_none()
    }
}
