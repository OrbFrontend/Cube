# 12: Linux spike (Ubuntu, KDE Plasma, Wayland)

Date: 2026-12-17. Goal: find out, before writing any port, which part of `cube-mac` has a working equivalent on the Linux box and through which API.
Probes: `lab/probes/kde/` (KWin script, AT-SPI, RemoteDesktop portal, all Python/shell) and `lab/probes/wl-idle/` (Rust, `ext-idle-notify-v1`).

## The machine
| Ball | Finding |
|---|---|
| Hardware | x86_64, 16 threads, 31 GB RAM, ~380 GB free |
| OS | Ubuntu 26.04.1 LTS, kernel 7.0 |
| Desktop | **KDE Plasma 6.6.7, KWin Wayland** (not GNOME). Xwayland is on `:0`, but `wmctrl`/`xdotool` see only X11 clients, so they're useless for native apps |
| Display | one output, DP-1, 1920×1080 at scale 1 |
| Rust | 1.99.0 stable, `x86_64-unknown-linux-gnu` (the Mac has 1.100.1) |
| Installed | tesseract 5.5 (eng), at-spi2-core 2.60 + `gir1.2-atspi`, python3-gi, Spectacle 6.6, xdg-desktop-portal-kde 6.6, PipeWire 1.6, libei 1.5 (runtime only), bwrap, notify-send, Chrome, VS Code, kcalc, kate |
| Missing | no `-dev` headers for atspi/pipewire/tesseract/libei (pure-Rust crates avoid needing them); `/dev/uinput` is root-only and the user isn't in `input` |
| Build | `cargo check` fails at once: `objc2` only builds on Apple platforms. `cube-mac` cfg-gates its code, but its dependencies aren't gated |

## Capability map: macOS → this box
| Cube needs (mac module) | macOS | Linux route probed | Result |
|---|---|---|---|
| Window list, front window, geometry (`screen::windows/front_window`) | CGWindowList | **KWin script** loaded over D-Bus (`org.kde.kwin.Scripting.loadScript`), JSON read back from the user journal | ✅ 0.36 s round trip; pid, class, caption, frame geometry, active, minimized, desktop file |
| Capture a window (`screen::capture`) | ScreenCaptureKit | `spectacle -b -n -a -e -S -o f.png` (active window, no decoration, no shadow) | ✅ 0.38–0.42 s, client area only (1423×747 for a 1423×775 frame). Full screen 0.54 s |
| Capture, continuous (watch loop) | SCK | ScreenCast portal → PipeWire node, granted with the input session below | ⚠️ the stream is granted (node 91, 1920×1080); frames not pulled yet |
| OCR marks (`ocr::recognize`) | Vision | `tesseract img out tsv` | ✅ 0.98 s on a 1553×905 window, 249 words with conf > 60. Slower and noisier than Vision: re-run the OCR evals from lab 04/05 before trusting it |
| AX tree (`ax::snapshot`, marks) | AXUIElement | **AT-SPI** (`org.a11y.Bus`) | ✅ but **off by default** (`org.a11y.Status IsEnabled=false`). Setting it to true made running Qt apps (Dolphin, Konsole, plasmashell) appear **live, with no restart**. Walks take 0.4–0.7 s for 500–800 nodes in Python |
| Tier 1 ghost click (`ax::perform` AXPress) | AXPress | AT-SPI `Action.do_action("Press")` | ✅ **kcalc `7×6=42`** with Press actions only: no pointer, no keys |
| Menus (`ax::menu_items`) | AX menu bar | AT-SPI `menu bar` → `menu item` | ✅ kcalc's whole menu tree is exposed (File/Edit/Settings/Help with items) |
| Web content | AXEnhancedUserInterface | Chrome with `--force-renderer-accessibility` | ✅ `document web` with the fixture's buttons, links, entry, checkbox, combo. Needs the flag (or a11y on before launch) and ~8 s for the first tree |
| `ax::set_value` | AXSetValue | AT-SPI `EditableText.set_text_contents` | ⚠️ Chrome's entries have **no EditableText**, so web text needs typed keys. Untested on Qt line edits |
| Tier 2: events to one pid (`Route::Pid`) | CGEventPostToPid | none | ❌ **Wayland has no equivalent**. Tier 1 (AT-SPI) or tier 3 only |
| Tier 3: global pointer + keys (`input::click/type_text/key_combo`) | CGEventPost | **RemoteDesktop portal** (keyboard+pointer) + ScreenCast source for absolute coords | ✅ KDE consent dialog on the first run (granted in 2.2 s); `persist_mode=2` gives a **restore token, and run 2 started silently** (0.0 s). `NotifyPointerMotionAbsolute` moved the real pointer. Keys not sent yet |
| Our input vs the user's (`input::mark_our_input`) | event source tag | none on the event | ⚠️ idle-notify reported injected motion as **"active"**, so Cube must ignore activity inside a window after its own injection |
| User idle / input since (`watch::user_input_since`, `input::user_idle_secs`) | CGEventSource / tap | **`ext_idle_notifier_v1` v2** `get_input_idle_notification` (ignores video inhibitors) | ✅ `idle` 0.3 s after the last input, `active` on input. Can't tell a click from a key, and gives no click position |
| Esc / key watch, right ⌥⌥ pause gesture (`watch`) | listen-only event tap | KWin `org.freedesktop.a11y.KeyboardMonitor.WatchKeyboard` | ❌ `AccessDenied: Only screen readers are allowed`. `/dev/input` needs the `input` group (it reads every keystroke system-wide). **GlobalShortcuts portal** (v2) is the clean route but binds a real shortcut, not a bare modifier double-tap |
| Screen locked (`session::screen_unavailable`) | CGSession | `org.freedesktop.ScreenSaver.GetActive` | ✅ returns `false` now. `GetSessionIdleTime` is NotSupported on KWin (idle-notify covers it) |
| Secure input (`session::secure_input`) | IsSecureEventInputEnabled | AT-SPI focused role `password text` | not probed (needs AT-SPI on) |
| Ghost cursor overlay (`overlay`) | NSWindow | **`zwlr_layer_shell_v1`** is offered by KWin (overlay layer, empty input region) | not probed |
| Notifications | osascript | `notify-send` / portal Notification | present, not probed |
| `shell` sandbox (`tools`) | sandbox-exec | `bwrap --ro-bind / / --unshare-net` | ✅ runs unprivileged despite `apparmor_restrict_unprivileged_userns=1`. Landlock is the native-Rust alternative |
| `osascript` tool | Apple Events | none; D-Bus (`qdbus6`/`gdbus`) is the closest "script an app" surface | ❌ drop the tool on Linux, or replace it with a `dbus` tool later |
| Config / audit paths | `~/Library/Application Support/Cube` | `$XDG_CONFIG_HOME/cube`, `$XDG_STATE_HOME/cube` | trivial |

## Gotchas
- **AT-SPI extents are window-relative on Wayland.** Dolphin's list reported (0, 48), and its window is at (346, 156). Clients don't know their global position, so marks need the KWin window geometry added. KWin's `clientGeometry` gives the offset.
- **AT-SPI is off until someone turns it on.** That's Cube's equivalent of the Accessibility grant: the permission check in the TUI should flip `IsEnabled` (or tell you how). Chromium/Electron also need `--force-renderer-accessibility` or a11y on at launch. Firefox (a snap) was running and didn't appear. It probably needs a restart after the switch, untested.
- Roles changed names: AT-SPI 2.60 says `button`, not `push button`.
- **IME: an ibus engine is running.** Typing text as portal keysyms may go through ibus and get composed. Paste (portal Clipboard + Ctrl+V) or AT-SPI `set_text_contents` may be the safer `type_text`. Test this before relying on keysyms.
- KWin's `ScreenShot2` D-Bus API is restricted to Spectacle and the portal (`X-KDE-DBUS-Restricted-Interfaces`), so non-front windows can't be captured directly. Cube works in the front window anyway.
- The portal grant is per app id. Our Python probe has no app id. A real `cube` binary should ship a `.desktop` file so the grant shows up as "Cube" in KDE's permissions page and can be revoked there.
- Everything here is KDE-specific in two places: the KWin script (window list) and Spectacle (capture). GNOME would need its own route for both. The portals, AT-SPI and idle-notify are cross-desktop.

## Crates (all allowed by `deny.toml`)
`atspi` 0.30 (Apache-2.0 OR MIT, pure Rust over zbus) · `zbus` 6.6 (MIT) · `ashpd` 0.14 (MIT: RemoteDesktop, ScreenCast, GlobalShortcuts, restore tokens) · `wayland-client` 0.31 + `wayland-protocols` (MIT: idle-notify, layer-shell) · `smithay-client-toolkit` 0.21 (MIT, for the overlay) · `pipewire` 0.10 (MIT, needs `libpipewire-0.3-dev`). Tesseract via its CLI, to avoid C headers.

## Not probed yet
Sending keys (keysym vs keycode, IME interaction) · pulling PipeWire frames and their latency · layer-shell overlay · GlobalShortcuts dialog · AT-SPI on GTK4, Electron/VS Code and Firefox · secure input via `password text` · the OCR eval set against tesseract.

## Cleanup
`IsEnabled` was put back to `false`. The probe's restore token is in `~/.cache/cube-probe-rd-token`. The grant itself lives in KDE's permission store, and `portal_input.py --forget` drops the token.
