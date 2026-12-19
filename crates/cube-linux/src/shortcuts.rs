//! The pause shortcut.
//!
//! macOS pauses on a double tap of right Option, seen by a listen-only event
//! tap. Wayland lets no ordinary app see keys, so Cube asks the desktop for a
//! real global shortcut instead, three ways:
//! - X11 grabs the key itself (`x11::watch`);
//! - Hyprland, Sway and niri take shortcuts as lines in their config: there
//!   you bind a key to `cube pause`, which signals the running Cube (SIGUSR1);
//!   `cube setup` prints the line;
//! - GNOME's portal binds nothing for an app started from a terminal ("An app
//!   id is required", GNOME 50, lab 27), so there a custom shortcut runs
//!   `cube pause`; `cube setup` prints the command that adds it;
//! - other Wayland desktops: the GlobalShortcuts portal (suggested:
//!   Meta+Shift+P; KDE shows a dialog the first time, where you can change it).
//!
//! Every press bumps `watch::pause_taps` (pause/resume) and sets
//! `watch::cancelled` (task mode's Esc).

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

use crate::{bus, portal, watch};

const SUGGESTED: &str = "LOGO+SHIFT+p";
const ID: &str = "pause";

static STATE: Mutex<Option<Result<String, String>>> = Mutex::new(None);

/// The shortcut as bound (Some(Ok(text))), the reason it isn't (Some(Err)),
/// or None while it's being set up.
pub fn status() -> Option<Result<String, String>> {
    STATE.lock().unwrap().clone()
}

/// Record how binding went (the X11 route binds with a key grab instead of the portal).
pub(crate) fn set_status(r: Result<String, String>) {
    if let Err(e) = &r {
        eprintln!("pause shortcut unavailable: {e}");
    }
    *STATE.lock().unwrap() = Some(r);
}

/// Bind the shortcut (or say how to) and listen for it.
pub(crate) fn start() {
    if gnome() {
        set_status(match gnome_bound() {
            Some(key) => Ok(format!("{key} (cube pause, a GNOME custom shortcut)")),
            None => Err(format!("run this in bash or zsh to add a GNOME custom shortcut (Super+Shift+P), which works right away: {}", gnome_command())),
        });
        return;
    }
    if let Some(c) = config_binding() {
        set_status(match bound_in(c.dir) {
            Some(file) => Ok(format!("Super+Shift+P (cube pause, in {file})")),
            None => Err(format!("add this line to {}, then reload: {}", c.file, c.line)),
        });
        return;
    }
    std::thread::spawn(|| {
        if let Err(e) = run() {
            set_status(Err(e));
        }
    });
}

fn run() -> Result<(), String> {
    let conn = bus::session()?;
    let session = portal::create_session("GlobalShortcuts")?;

    // Listen before binding, so no press is missed.
    let rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .interface("org.freedesktop.portal.GlobalShortcuts")
        .and_then(|b| b.member("Activated"))
        .map_err(|e| e.to_string())?
        .build();
    let iter = zbus::blocking::MessageIterator::for_match_rule(rule, conn, Some(16)).map_err(|e| e.to_string())?;

    let s = session.clone();
    let bound = portal::request(
        "GlobalShortcuts",
        "BindShortcuts",
        move |h| {
            let props = HashMap::from([("description", Value::from("Pause or resume Cube")), ("preferred_trigger", Value::from(SUGGESTED))]);
            (s, vec![(ID, props)], "", portal::options(h))
        },
        Duration::from_secs(120),
    )?;
    let trigger = portal::get::<Vec<(String, portal::Results)>>(&bound, "shortcuts")
        .and_then(|list| list.into_iter().find(|(id, _)| id == ID))
        .and_then(|(_, p)| portal::get::<String>(&p, "trigger_description"))
        .unwrap_or_default();
    set_status(Ok(if trigger.is_empty() { "registered, but no key yet: in System Settings › Shortcuts, find \"Pause or resume Cube\" (KDE lists it under the terminal Cube runs in, e.g. Konsole) and give it a key; Meta+Shift+P is suggested".into() } else { trigger }));

    for msg in iter {
        let Ok(msg) = msg else { continue };
        let Ok((from, id, _ts, _opts)) = msg.body().deserialize::<(OwnedObjectPath, String, u64, HashMap<String, OwnedValue>)>() else { continue };
        if from == session && id == ID {
            watch::pause_pressed();
        }
    }
    Ok(())
}

// ---- `cube pause`: compositors that bind keys in their config -----------------

struct ConfigBinding {
    /// Where to look for an existing binding.
    dir: &'static str,
    /// Where to add it (shown to the user).
    file: &'static str,
    line: String,
}

/// The config line binding Super+Shift+P to `cube pause`, on compositors that
/// take shortcuts that way.
fn config_binding() -> Option<ConfigBinding> {
    let exe = std::env::current_exe().ok()?.display().to_string();
    let has = |k: &str| std::env::var_os(k).is_some_and(|v| !v.is_empty());
    let (dir, file, line) = if has("HYPRLAND_INSTANCE_SIGNATURE") && crate::hypr::lua() {
        ("hypr", "~/.config/hypr/hyprland.lua (Omarchy: ~/.config/hypr/bindings.lua)", format!("hl.bind(\"SUPER + SHIFT + P\", hl.dsp.exec_cmd(\"{exe} pause\"))"))
    } else if has("HYPRLAND_INSTANCE_SIGNATURE") {
        ("hypr", "~/.config/hypr/hyprland.conf (Omarchy: ~/.config/hypr/bindings.conf)", format!("bind = SUPER SHIFT, P, exec, {exe} pause"))
    } else if has("SWAYSOCK") {
        ("sway", "~/.config/sway/config", format!("bindsym Mod4+Shift+p exec {exe} pause"))
    } else if has("NIRI_SOCKET") {
        ("niri", "the binds { } block of ~/.config/niri/config.kdl", format!("Mod+Shift+P {{ spawn \"{exe}\" \"pause\"; }}"))
    } else {
        return None;
    };
    Some(ConfigBinding { dir, file, line })
}

fn gnome() -> bool {
    std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|d| d.split(':').any(|d| d.eq_ignore_ascii_case("GNOME")))
}

const MEDIA_KEYS: &str = "org.gnome.settings-daemon.plugins.media-keys";
const CUBE_KEY: &str = "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/cube-pause/";

fn gsettings(args: &[&str]) -> Option<String> {
    let out = std::process::Command::new("gsettings").arg("get").args(args).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// The key of a GNOME custom shortcut that runs `cube pause`, if one does.
fn gnome_bound() -> Option<String> {
    let list = gsettings(&[MEDIA_KEYS, "custom-keybindings"])?;
    list.split('\'').skip(1).step_by(2).find_map(|path| {
        let schema = format!("{MEDIA_KEYS}.custom-keybinding:{path}");
        let command = gsettings(&[&schema, "command"])?;
        runs_cube_pause(&command).then(|| gsettings(&[&schema, "binding"]).unwrap_or_default().trim_matches('\'').to_string())
    })
}

/// A shell command adding the GNOME custom shortcut Super+Shift+P → `cube pause`.
fn gnome_command() -> String {
    let exe = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_else(|_| "cube".into());
    format!(
        "k={MEDIA_KEYS}; p={CUBE_KEY}; \
         gsettings set $k.custom-keybinding:$p name 'Pause Cube'; gsettings set $k.custom-keybinding:$p command '{exe} pause'; \
         gsettings set $k.custom-keybinding:$p binding '<Super><Shift>p'; l=$(gsettings get $k custom-keybindings); \
         case \"$l\" in *cube-pause*) ;; *\"[]\") gsettings set $k custom-keybindings \"['$p']\" ;; *) gsettings set $k custom-keybindings \"${{l%]}}, '$p']\" ;; esac"
    )
}

/// A file in `~/.config/<dir>` (one level of subfolders) that runs `cube pause`.
fn bound_in(dir: &str) -> Option<String> {
    let base = portal::config_home()?.join(dir);
    let mut files = vec![];
    for e in std::fs::read_dir(&base).ok()?.flatten() {
        let p = e.path();
        if p.is_dir() {
            files.extend(std::fs::read_dir(&p).into_iter().flatten().flatten().map(|e| e.path()));
        } else {
            files.push(p);
        }
    }
    files.into_iter().filter(|p| p.is_file()).find_map(|p| {
        let text = std::fs::read_to_string(&p).ok()?;
        text.lines().any(runs_cube_pause).then(|| p.display().to_string())
    })
}

fn runs_cube_pause(line: &str) -> bool {
    let line = line.trim_start();
    !line.starts_with('#') && !line.starts_with("//") && !line.starts_with("--") && line.contains("cube") && (line.contains(" pause") || line.contains("\"pause\""))
}

extern "C" fn on_pause_signal(_: libc::c_int) {
    // Only atomics: safe in a signal handler.
    watch::pause_pressed();
}

/// Take `cube pause`'s signal from now on.
pub(crate) fn listen_signal() {
    unsafe { libc::signal(libc::SIGUSR1, on_pause_signal as *const () as libc::sighandler_t) };
}

/// `cube pause`: press the pause shortcut of every running Cube of this user
/// (those listening: any other would die of the signal). How many got it.
pub fn send_pause() -> usize {
    let me = std::process::id();
    let uid = unsafe { libc::getuid() };
    let mut n = 0;
    for e in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Some(pid) = e.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else { continue };
        if pid == me || std::fs::read_to_string(format!("/proc/{pid}/comm")).map(|c| c.trim() != "cube").unwrap_or(true) {
            continue;
        }
        let Ok(status) = std::fs::read_to_string(format!("/proc/{pid}/status")) else { continue };
        let field = |k: &str| status.lines().find_map(|l| l.strip_prefix(k)).map(str::trim);
        let ours = field("Uid:").and_then(|u| u.split_whitespace().next()).and_then(|u| u.parse::<u32>().ok()) == Some(uid);
        let caught = field("SigCgt:").and_then(|m| u64::from_str_radix(m, 16).ok()).is_some_and(|m| m & (1 << (libc::SIGUSR1 - 1)) != 0);
        if ours && caught && unsafe { libc::kill(pid as i32, libc::SIGUSR1) } == 0 {
            n += 1;
        }
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_pause_bindings() {
        assert!(runs_cube_pause("bind = SUPER SHIFT, P, exec, /home/u/bin/cube pause"));
        assert!(runs_cube_pause("    Mod+Shift+P { spawn \"/usr/bin/cube\" \"pause\"; }"));
        assert!(runs_cube_pause("hl.bind(\"SUPER + SHIFT + P\", hl.dsp.exec_cmd(\"/home/u/bin/cube pause\"))"));
        assert!(!runs_cube_pause("-- hl.bind(\"SUPER + SHIFT + P\", hl.dsp.exec_cmd(\"cube pause\"))"));
        assert!(!runs_cube_pause("# bindsym Mod4+Shift+p exec cube pause"));
        assert!(!runs_cube_pause("bindsym Mod4+p exec playerctl pause"));
    }
}
