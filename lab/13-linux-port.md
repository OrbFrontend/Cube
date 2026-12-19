# 13: Linux port (KDE Plasma, Wayland)

Date: 2026-12-17. Follows [12](12-linux-kde-spike.md). Goal: make `cube` build and work on the Ubuntu/KDE box, with the same CLI and agent code as on the Mac.

## Shape
- `crates/cube-linux` has the same module and function names as `cube-mac` (`ax`, `screen`, `input`, `watch`, `ocr`, `overlay`, `session`). `cube-cli` imports whichever applies: `extern crate cube_mac as platform;` or `extern crate cube_linux as platform;`. Cargo rejects one dependency name with different paths per target, so it's an alias in `main.rs` and not in `Cargo.toml`.
- `cube-mac`'s Apple dependencies are now under `[target.'cfg(target_os = "macos")'.dependencies]`, so the workspace builds on Linux. Its source is unchanged.
- The wording that differs by platform (prompts, TUI, pause gesture, shell name) lives in `cube-cli/src/os.rs`. macOS text is unchanged.
- Settings, logs, the audit log and work dirs go in `config::dir()`, which is `$XDG_CONFIG_HOME/cube` on Linux.
- New dependencies, all pure Rust and MIT/Apache:
  - zbus 5 for D-Bus;
  - wayland-client and wayland-protocols for idle-notify;
  - jpeg-encoder and jpeg-decoder;
  - libc.
- No `-dev` packages are needed.
- macOS check from Linux: `cargo check --target aarch64-apple-darwin --workspace --all-targets` with `cube-llm` swapped for a stub. (`aws-lc-sys` needs the macOS SDK to build its C code.) It passes.

## What each piece uses
| Module | Linux route | Status |
|---|---|---|
| `screen::windows` | KWin script over D-Bus that calls back into Cube's own D-Bus object (`org.cube.Sink`), ~3 ms per round trip, cached 150 ms | ✅ client-area geometry, pid, caption, active window |
| `screen::capture` | KWin `ScreenShot2.CaptureWindow` → **refused** (`NoAuthorized`), then `spectacle -b -n -a -e -S` | ⚠️ ~450–580 ms, and **active window only** (see below) |
| `ocr` | `tesseract … --psm 11 tsv`; words joined into phrases like Vision's | ✅ after preprocessing (below). 150–750 ms |
| `ax` | AT-SPI on the a11y bus; AX names mapped from AT-SPI roles and actions | ✅ kcalc: 62 nodes in ~150–330 ms, labels, paths, frames match the capture to the pixel |
| tier 1 (`ax::perform`, `press_element`, `pressable_at`) | `Action.DoAction` | ✅ kcalc 7, 8 → "78"; hit test at a grid point finds "Seven" |
| menus | AT-SPI menu bar, shortcuts from `Action.GetKeyBinding` | ✅ 22 commands with Ctrl shortcuts |
| tier 2 (`Route::Pid`) | none on Wayland | ❌ no-op. A coordinate click that tier 1 can't serve reports `NOT DELIVERED` unless `--allow-cursor` |
| tier 3, keys, typing (`input`) | RemoteDesktop portal (+ ScreenCast for absolute coordinates); restore token in `~/.config/cube/remote-desktop-token` | ⏳ built, **not live-tested**: the consent dialog timed out with no one at the screen |
| `watch` (busy, takeover) | `ext-idle-notify-v1` v2 input idle, 150 ms | ✅ `cube watch`; can't tell clicks from keys, so any input counts as taking over |
| pause gesture | GlobalShortcuts portal, `Pause or resume Cube`, suggested Meta+Shift+P | ⚠️ bound, but KDE leaves it **without a key** until the user confirms it. It is listed under the terminal (Konsole) |
| Esc | can't be seen on Wayland (KWin's KeyboardMonitor is for screen readers only) | ❌ `esc_since` is always false; the pause shortcut cancels a task instead |
| `session` | `ScreenSaver.GetActive` (lock), focused role `password text`, protected prompts in front | ✅ |
| `overlay` (ghost) | none yet (would be layer-shell) | ❌ stub |
| shell tool | `bwrap`: read-only `/`, work dir writable, private `/tmp`, `--unshare-net`, `--new-session`, `--die-with-parent` | ✅ test: writes inside, can't write `$HOME`, no network devices |
| osascript tool | none | removed from the tool list on Linux |
| notifications | `notify-send` | ✅ |
| `open_app` | switch to a running app by name, else `gtk-launch` of a matching `.desktop` file | ✅ builds; untested live |

`cube setup` (Linux only) switches AT-SPI on, asks for input control and the pause shortcut, and lists what's missing. Cube also switches AT-SPI on by itself the first time it needs it, and says so on stderr. `IsEnabled` lasts one login session.

## Findings
1. **Capture works only for the active window.** KWin allows `ScreenShot2` only for programs whose `.desktop` file lists `X-KDE-DBUS-Restricted-Interfaces=org.kde.KWin.ScreenShot2`. That grant is the user's to give and Cube doesn't write it. Without it, spectacle is the fallback, and it can only capture the active window. Always-on mode looks at the window in front anyway. Task mode brings its window forward. Cube remembers the refusal and stops asking KWin.
   - To opt in: install a `cube.desktop` with that key and an `Exec=` pointing at the binary, then start Cube through it. That also gives the shortcut its own name in KDE.
   - Faster still: the ScreenCast stream that the input grant already opens, pulled from PipeWire. Not built.
2. **Tesseract misses light-on-dark text.** On kcalc's dark theme it read nothing of the menu bar. OCR now decodes the JPEG, converts to gray, inverts if the mean is dark, binarizes with Otsu, and doubles the size of small images. After that: "File Edit Settings Help AC NORM". Light windows (Konsole capture, 1423×747) are unaffected: 89–91 marks.
3. **Qt has no `Properties.GetAll`** on accessibles. Labels came back empty until Cube fell back to `Get` per property. It remembers which apps need that.
4. **Qt menu shortcuts come only from `GetKeyBinding`.** `GetActions` returns them empty.
5. **Hit testing must look at the app's own window.** macOS hit-tests a process even under other windows. On Linux the KWin window at the point has to be the app's.
6. **System prompts must be off limits.** The first end-to-end agent run picked the portal's own consent dialog ("allow remote control"), which was in front. AT-SPI and the portal pointer reach it like any window. macOS blocks synthetic input to its permission prompts; Linux doesn't. So `screen::is_protected` (portal, polkit, wallet, lock screen, pinentry, askpass) now means:
   - those windows are not listed, captured or opened via AT-SPI;
   - every button-down, key-down and scroll is refused while one is under the pointer or focused;
   - always-on mode holds (`secure_input`) while one is in front.
7. **"Home" (Cube's terminal) comes from the process tree:** the nearest ancestor with a window. macOS uses whatever was in front at start, which misfires when something else is in front.
8. **The pixel effect check misses small changes.** A tier-1 press of kcalc's 7 changed 0.011% of the window (one small digit), far below the 0.3% "near the point" floor. The agent reported `NO visible change` and dropped the rest of its plan, though the press worked. This is not Linux-specific: any app with small output text would do the same. A fix could be to let AXPress count as an effect when the AX tree's values change. That's left for a decision; shared code is unchanged.

## End-to-end check
`cube agent` against a local mock of the OpenAI API (`CUBE_LLM_URL`), with no real model. It started in KCalc and listed 23 AX controls. Their ids and pixel positions matched the screenshot. It pressed "Seven" through tier 1. The run ended at finding 8.

## Not done / not verified
- Live input: keys, typing (AT-SPI `InsertText` first, keysyms otherwise; an ibus engine is running, so check keysyms with it), click/drag/scroll through the portal, scroll direction. All of this needs the consent dialog: run `cube setup` at the screen and allow it.
- Pause shortcut with a key: confirm Meta+Shift+P in System Settings › Shortcuts, then `cube watch 10` and press it.
- Chrome/Electron frames (client-side decorations may shift the origin), `set_value` on Qt line edits, focus-follow, `open_app` launching.
- Ghost overlay (layer-shell), continuous capture (PipeWire), a `cube.desktop`.
- The TUI renders in tests but hasn't been run live; there's no OPENROUTER_API_KEY on this box.
