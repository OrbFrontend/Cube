//! What differs per platform in Cube's wording and conventions: the prompts,
//! the TUI and the logs say what is true on the machine Cube runs on.

#[cfg(target_os = "macos")]
mod imp {
    /// "the user's …"
    pub const COMPUTER: &str = "Mac";
    /// Shortcut modifier the model should use in key combos.
    pub const PRIMARY: &str = "cmd";
    pub const APP_EXAMPLES: &str = "'Safari', 'Notes', 'TextEdit'";
    /// The pause gesture, short and long.
    pub const PAUSE_SHORT: &str = "right Option twice";
    pub const PAUSE_LONG: &str = "tap right Option twice";
    pub const PAUSED_BY_GESTURE: &str = "right Option twice";
    /// The TUI footer's pause keys: Esc in Cube, the gesture anywhere.
    pub const PAUSE_KEYS: &str = "Esc / right Option ×2";
    /// How a run is cancelled, and what counts as taking over.
    pub const CANCEL_KEY: &str = "Esc";
    pub const TASK_INPUT_HELP: &str = "Esc cancels. A mouse click or another key press prompts you to continue.";
    pub const INPUT_STOPS_ACTIONS: &str = "A mouse click or key press stops desktop actions.";
    pub const ACTING_NOTE: &str = "A mouse click or key press stops desktop actions. Esc also pauses Cube.";
    pub const ESC_PAUSES: &str = "Esc also pauses Cube while it’s taking desktop actions.";
    pub const PERM_AX: &str = "Accessibility · Read and operate app controls";
    pub const PERM_SCREEN: &str = "Screen Recording · Capture windows and displays";
    pub const PERM_INPUT: &str = "Input Monitoring · Detect takeover and pause keys";
    pub const PERM_NOTE: &str = "Grant access to this terminal app in System Settings › Privacy & Security, then restart Cube.";
    pub const NOTIFY_HELP: &str = "Show replies and approval requests as macOS notifications while another app has focus.";
    pub const CODE_HELP: &str = "Enable commands in sandboxed zsh. Approve one command or the current shell session. Approval Off skips these prompts.";
    pub const NO_TIER2: &str = "Try Borrow cursor for pointer actions that the app ignores";
    pub const EXCLUDED_HELP: &str = "Comma-separated app names. Cube holds when an excluded app has focus and hides its windows from ScreenCaptureKit display captures.";
    pub const SCREEN_HELP: &str = "Displays captures one display at a time, starting with the active window’s display. Active window captures one app window.";
    /// The TUI takes the mouse: how to select text anyway.
    pub const SELECT_TEXT: &str = "To select text, hold Option while dragging (iTerm2), or press ⌘R to turn off mouse reporting (Terminal).";
    /// Marks: Cube itself, done or fine, not so, and a step of a plan.
    pub const LOGO: &str = "◆";
    pub const YES: &str = "✓";
    pub const NO: &str = "✗";
    pub const STEP: &str = "↳";
}

#[cfg(target_os = "linux")]
mod imp {
    pub const COMPUTER: &str = "Linux desktop";
    pub const PRIMARY: &str = "ctrl";
    pub const APP_EXAMPLES: &str = "'Firefox', 'Dolphin', 'Kate'";
    pub const PAUSE_SHORT: &str = "the pause shortcut";
    pub const PAUSE_LONG: &str = "use the desktop pause shortcut configured by cube setup";
    pub const PAUSED_BY_GESTURE: &str = "pause shortcut";
    pub const PAUSE_KEYS: &str = "Esc / pause shortcut";
    pub const CANCEL_KEY: &str = "the pause shortcut";
    pub const TASK_INPUT_HELP: &str = "The desktop pause shortcut cancels. Esc also cancels on X11. Other detected input prompts you to continue.";
    pub const INPUT_STOPS_ACTIONS: &str = "Mouse and keyboard activity stops desktop actions on Wayland. On X11, clicks and key presses stop them.";
    pub const ACTING_NOTE: &str = "The desktop pause shortcut stops desktop actions and pauses Cube.";
    pub const ESC_PAUSES: &str = "On X11, Esc also pauses Cube while it’s taking desktop actions.";
    pub const PERM_AX: &str = "Accessibility (AT-SPI) · Read and operate app controls";
    pub const PERM_SCREEN: &str = "Screen capture · KWin, X11, or desktop screen sharing";
    pub const PERM_INPUT: &str = "Input monitoring · Detect desktop activity";
    pub const PERM_NOTE: &str = "Run cube setup to enable accessibility, request desktop access, and configure the pause shortcut.";
    pub const NOTIFY_HELP: &str = "Show replies and approval requests as desktop notifications while another app has focus.";
    pub const CODE_HELP: &str = "Enable commands in Bash (or sh if Bash is unavailable) with bubblewrap. Approve one command or the current shell session. Approval Off skips these prompts.";
    pub const NO_TIER2: &str = "Enable Borrow cursor for coordinate-based pointer actions";
    pub const EXCLUDED_HELP: &str = "Comma-separated app names. Cube holds when an excluded app has focus and skips displays containing its windows when it can detect them.";
    pub const SCREEN_HELP: &str = "Displays captures one display at a time, starting with the active window’s display. In Active window, some Wayland desktops supply the shared display.";
    /// The TUI takes the mouse: how to select text anyway.
    pub const SELECT_TEXT: &str = "To select text, hold Shift while dragging.";
    /// Marks: Cube itself, done or fine, not so, and a step of a plan.
    pub const LOGO: &str = "◆";
    pub const YES: &str = "✓";
    pub const NO: &str = "✗";
    pub const STEP: &str = "↳";
}

#[cfg(windows)]
mod imp {
    pub const COMPUTER: &str = "Windows PC";
    pub const PRIMARY: &str = "ctrl";
    pub const APP_EXAMPLES: &str = "'Microsoft Edge', 'Notepad', 'File Explorer'";
    pub const PAUSE_SHORT: &str = "right Ctrl twice";
    pub const PAUSE_LONG: &str = "tap right Ctrl twice";
    pub const PAUSED_BY_GESTURE: &str = "right Ctrl twice";
    pub const PAUSE_KEYS: &str = "Esc / right Ctrl ×2";
    pub const CANCEL_KEY: &str = "Esc";
    pub const TASK_INPUT_HELP: &str = "Esc cancels. A mouse click or another key press prompts you to continue.";
    pub const INPUT_STOPS_ACTIONS: &str = "A mouse click or key press stops desktop actions.";
    pub const ACTING_NOTE: &str = "A mouse click or key press stops desktop actions. Esc also pauses Cube.";
    pub const ESC_PAUSES: &str = "Esc also pauses Cube while it’s taking desktop actions.";
    pub const PERM_AX: &str = "UI Automation · Read and operate app controls";
    pub const PERM_SCREEN: &str = "Screen capture · Windows and displays";
    pub const PERM_INPUT: &str = "Input hooks · Detect takeover and pause keys";
    pub const PERM_NOTE: &str = "Run cube setup to check what Cube can reach. Apps running as administrator don't accept Cube's input unless Cube runs as administrator too.";
    pub const NOTIFY_HELP: &str = "Show replies and approval requests as Windows notifications while another app has focus.";
    pub const CODE_HELP: &str = "Enable commands in Windows PowerShell inside an AppContainer sandbox. Approve one command or the current shell session. Approval Off skips these prompts.";
    pub const NO_TIER2: &str = "Try Borrow cursor for pointer actions that the app ignores";
    pub const EXCLUDED_HELP: &str = "Comma-separated app names. Cube holds when an excluded app has focus and skips displays containing its windows.";
    pub const SCREEN_HELP: &str = "Displays captures one display at a time, starting with the active window’s display. Active window captures one app window.";
    /// The TUI takes the mouse: how to select text anyway. Shift works in
    /// Windows Terminal only; the menu is the console window's own.
    pub const SELECT_TEXT: &str = "Right-click pastes, like Ctrl+V. To copy text in a console window, click the icon in its title bar, choose Edit › Mark, select, and press Enter. In Windows Terminal, hold Shift while dragging.";
    /// Marks: Cube itself, done or fine, not so, and a step of a plan. The
    /// console draws only what its own font has, and its default, Consolas,
    /// has no ◆ ✓ ✗ ↳.
    pub const LOGO: &str = "♦";
    pub const YES: &str = "√";
    pub const NO: &str = "×";
    pub const STEP: &str = "└";
}

pub use imp::*;
