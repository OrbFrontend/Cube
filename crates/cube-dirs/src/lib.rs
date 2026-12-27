//! Where Cube keeps things, for every crate that needs to know: settings,
//! downloaded models and the socket apps connect to. Without the usual
//! variables (HOME, APPDATA), each falls back to the temporary folder.

use std::path::PathBuf;
use std::sync::OnceLock;

/// A variable that names a folder, if set and not empty.
fn var(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from)
}

fn home() -> PathBuf {
    var("HOME").unwrap_or_else(std::env::temp_dir)
}

/// The cube that runs, with links followed. Found once, and `main` asks first:
/// after an update replaced the file, Linux calls the running one "(deleted)".
pub fn exe() -> Result<PathBuf, String> {
    static EXE: OnceLock<Result<PathBuf, String>> = OnceLock::new();
    EXE.get_or_init(|| std::env::current_exe().and_then(std::fs::canonicalize).map_err(|e| format!("finding where cube is: {e}"))).clone()
}

/// Settings, what you said, the logs and saved looks (debug mode). macOS:
/// `~/Library/Application Support/Cube`; Linux: `$XDG_CONFIG_HOME/cube`
/// (`~/.config/cube`); Windows: `%APPDATA%\Cube`.
pub fn config() -> PathBuf {
    if cfg!(windows) {
        let roaming = var("USERPROFILE").map(|h| h.join(r"AppData\Roaming"));
        return var("APPDATA").or(roaming).unwrap_or_else(std::env::temp_dir).join("Cube");
    }
    if cfg!(target_os = "macos") {
        return home().join("Library/Application Support/Cube");
    }
    var("XDG_CONFIG_HOME").unwrap_or_else(|| home().join(".config")).join("cube")
}

/// Downloaded model weights. macOS: beside the settings; Linux:
/// `$XDG_DATA_HOME/cube` (`~/.local/share/cube`); Windows: `%LOCALAPPDATA%\Cube`.
pub fn data() -> PathBuf {
    if cfg!(windows) {
        let local = var("USERPROFILE").map(|h| h.join(r"AppData\Local"));
        return var("LOCALAPPDATA").or(local).unwrap_or_else(std::env::temp_dir).join("Cube");
    }
    if cfg!(target_os = "macos") {
        return config();
    }
    var("XDG_DATA_HOME").unwrap_or_else(|| home().join(".local/share")).join("cube")
}

/// Where apps connect. Linux: `$XDG_RUNTIME_DIR/cube/cube.sock`, which the
/// desktop clears at logout, else in the settings folder; macOS: in the
/// settings folder. Only Cube's own folder may be closed to others: never
/// the runtime folder itself. Windows: the named pipe `\\.\pipe\cube-NAME`,
/// after the user, since every account shares the one list of pipes.
pub fn socket() -> PathBuf {
    if cfg!(windows) {
        let user = std::env::var("USERNAME").unwrap_or_default();
        return PathBuf::from(format!(r"\\.\pipe\cube-{user}"));
    }
    let runtime = if cfg!(target_os = "linux") { var("XDG_RUNTIME_DIR").map(|d| d.join("cube")) } else { None };
    runtime.unwrap_or_else(config).join("cube.sock")
}

/// Make `dir`, if it isn't there, open to this user only: screenshots,
/// conversations and the audit log are kept in the settings folder.
pub fn make_private(dir: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use std::process::Command;

    /// An update by another Cube replaces the file of this one: a copy of this
    /// test asks, is deleted, and asks again.
    #[test]
    fn cube_is_found_after_its_file_was_replaced() {
        const COPY: &str = "CUBE_TEST_COPY";
        if std::env::var_os(COPY).is_some() {
            let exe = super::exe().unwrap();
            std::fs::remove_file(&exe).unwrap();
            assert!(std::env::current_exe().and_then(std::fs::canonicalize).is_err());
            assert_eq!(super::exe(), Ok(exe));
            return;
        }
        let me = std::env::current_exe().unwrap();
        let copy = me.with_file_name(format!("cube-dirs-copy-{}", std::process::id()));
        std::fs::copy(&me, &copy).unwrap();
        let ran = Command::new(&copy).args(["--exact", "tests::cube_is_found_after_its_file_was_replaced"]).env(COPY, "1").output().unwrap();
        let _ = std::fs::remove_file(&copy);
        assert!(ran.status.success() && String::from_utf8_lossy(&ran.stdout).contains("1 passed"), "{ran:?}");
    }
}
