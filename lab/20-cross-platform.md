# 20: Cross-platform: library survey, a written platform contract, and a Windows port

Date: 2026-12-18. Goal: compatibility across operating systems is the harness's biggest risk. Map what in Cube is platform-specific, survey open-source libraries that already do the same across operating systems, adopt what fits, and add the missing OS. Scope: **Windows, macOS, Linux (X11 and the Wayland desktops)**. Mobile (Android, iOS) is out of scope for good. ChromeOS matters only as Linux inside Crostini, which sees and drives the container's apps, not the ChromeOS desktop.

## Where Cube stood
- `cube-mac` (~2.3k lines) and `cube-linux` (~5.4k lines, routes kwin / generic Wayland / X11 / wlroots) shared **no written interface**. `cube-cli` imported whichever crate applied as `platform` and called ~75 functions and types by name. A missing or drifted item showed up only as a compile error deep in `agent.rs`, and only on that OS.
- `Node`, `WalkOptions`, `Snapshot`, `Control`, `TextMark`, `WindowInfo`, `Button` and `Route` were copied verbatim into both crates.
- **Windows: nothing.** There was no crate. `cube-cli` used `libc`, `/dev/tty`, `$HOME` and `SIGPIPE`.
- `deny.toml` checked licenses for **macOS targets only**. `jpeg-encoder` (MIT/Apache **and IJG**) had been in the Linux build unchecked since lab 13.

## Survey (crates.io, GitHub and READMEs, checked on 2026-12-18)
No single permissive library covers capture, input, accessibility, input watching, OCR and sandboxing on all three OSes.
- **Closest whole stack: trycua's `cua-driver`** (`libs/cua-driver/rust` in trycua/cua, MIT, v0.76.7).
  - It has crates for macOS, Windows and Linux: Windows uses UI Automation, SendInput plus window messages, and Windows.Graphics.Capture; Linux covers AT-SPI, X11, wlr and KDE.
  - Its end-to-end tests run on Sway, niri, GNOME, KDE, X11, Windows and macOS.
  - It is not on crates.io (`deny.toml` denies git sources), it is built on tokio, its Linux side is "pre-release", and it moves fast. Use it as a **reference, not a dependency**.
  - Its optional OmniParser extension is AGPL.
- `xa11y` (MIT, 0.16) is one accessibility API over AX, UIA and AT-SPI. It is 9 months old, has one maintainer and no hit test. Watch it.

| Capability | Windows | macOS | Linux | Notes |
|---|---|---|---|---|
| Accessibility | `uiautomation` 0.26 (Apache-2.0) | own objc2 AX | own AT-SPI over zbus (`atspi` crate optional) | `terminator` is Windows-only in practice |
| Capture | `windows-capture` 2.0 (WGC, MIT) or GDI | own ScreenCaptureKit | own portal→PipeWire (dlopen), KWin, wlr-screencopy, X11 | `xcap` links libpipewire via bindgen on Linux and can't capture windows on Wayland; `scap` is stale; `crabgrab` is archived |
| Input | `enigo` 0.6 or SendInput by hand | own CGEvent (per-pid) | own portal / XTest / wlr virtual pointer and keyboard | No per-process posting in any crate. `enigo`'s libei fixes are unreleased |
| Watching input | low-level hooks (by hand; `monio` is young) | own event tap | XI2 on X11; on Wayland only idle-notify | Wayland has no listen-only API. The InputCapture portal is a KVM-style redirect, not an observer |
| Hotkeys | `global-hotkey` (no Wayland) | event tap | GlobalShortcuts portal | No crate does a bare modifier double-tap on Wayland |
| OCR | Windows.Media.Ocr via `windows` | Vision | tesseract CLI | Option: `pure-onnx-ocr` (pure Rust, Apache, PaddleOCR models). `ocrs` weights are CC BY-SA |
| Overlay | Win32 layered window | NSWindow | layer-shell (SCTK); **GNOME has none** | |
| Notifications | `notify-rust` | osascript | notify-send | |
| Shell sandbox | AppContainer by hand, or `mxc-sdk` (Microsoft, MIT) | sandbox-exec | bwrap (`landlock` crate as fallback) | `mxc-sdk` needs Windows 11 24H2 with the 2026 updates and pulls in tokio, native-tls and a C build |

License traps found:
- `active-win-pos-rs` pulls in the GPL `hyprland` crate. `niri-ipc` is GPL.
- screenpipe moved to a commercial license.
- nut.js prebuilt packages are paid-only.
- `pynput` is LGPL. `birdcage` and `atomacos` are GPL.
- `ocrs` model weights are CC BY-SA. cargo-deny can't see downloaded weights.

**OS limits no library removes:**
- **Wayland:** no global input listening and no generic window geometry. GNOME has no overlay layer.
- **Windows input:** keyboard input can't be posted to a background window; only mouse messages can. Apps running elevated reject a normal process's input (UIPI), and there is no input on the secure desktop.
- **Windows capture:** a process can exclude only its own windows from captures (`WDA_EXCLUDEFROMCAPTURE`), so Cube's terminal shows in display captures.
- **macOS 15.4+:** ScreenCaptureKit reportedly ignores `NSWindowSharingNone`; Cube's capture-filter exclusion is what works.

## Decisions
1. **Write the contract down**, then port.
   - The shared types moved to `cube-frame` (`ax`, `ocr`, `input` modules, plus `WindowInfo`), and both platform crates re-export them.
   - `cube-cli/src/contract.rs` names every platform item `cube-cli` uses, with exact types, and is never called. A platform that drifts fails to compile there, on its own OS. Its first run caught two macOS-only items (`with_focus`, `MenuItem::enabled_now`), which were dropped from the contract because nothing calls them.
   - The contract added `platform::init()`, `ax::open_app`, `ax::Element` and `session::terminal_pid` to every OS, replacing `cfg` branches in `agent.rs`.
2. **Windows port as `cube-windows`**, on the `windows` crate and `uiautomation`. Pure Rust, no C build. Where this differs from the survey's first pick:
   - **Capture with GDI instead of `windows-capture`.** A window nothing covers, and every display, comes from a screen copy (BitBlt); this includes open menus and popups. A covered window uses `PrintWindow(PW_RENDERFULLCONTENT)`, which handles DirectComposition and Chromium content. One-shot, with no D3D device or capture session to manage, and easier to get right without a Windows machine. WGC (via `windows-capture`) is the upgrade if apps come back black. (Update: not for full-screen games, which WGC doesn't see either; [lab 36](36-full-screen-capture.md).)
   - **SendInput by hand instead of `enigo`**: every event carries `dwExtraInfo = CUBE_MARK`, so the input hooks tell Cube's input from the user's exactly. Around 400 lines, and it adds tier 2.
   - **AppContainer by hand instead of `mxc-sdk`**: it works from Windows 8 onwards, covers both of Cube's knobs (network capability, write grant on the work dir), and avoids a ~40-crate tree.
3. **wlroots (survey step 4): nothing to adopt.** `wlcopy.rs` (wlr-screencopy) and `vinput.rs` (virtual pointer and keyboard with their own keymap) already do what `libwayshot` and `reis` would. Replacing working, VM-tested code with dependencies would gain only `ext-image-copy-capture` window capture.
4. **License gate on every OS.** `deny.toml` now resolves the graph for macOS, Linux and Windows, x86_64 and aarch64. `IJG` is allowed: it's permissive, with an attribution clause for binary distributions, and is needed by `jpeg-encoder`.

## cube-windows (~3.0k lines)
| Module | Route | Notes |
|---|---|---|
| `win` | EnumWindows (z-order), DWM frame bounds, cloaked and tool-window filters, ApplicationFrameHost → the Store app's own pid, FileDescription as the app name, toolhelp process tree, foreground activation (Alt tap + AttachThreadInput) | Window id = HWND (32-bit significant) |
| `screen` | GDI capture as above; `EnumDisplayMonitors` (id = n of `\\.\DISPLAYn`); `HIDES_WINDOWS = false`; protected: consent, CredentialUIBroker, LogonUI, LockApp, pinentry | Coordinates are physical pixels (`init` sets per-monitor DPI awareness v2) |
| `ax` | UI Automation with one cache request per node (the node and its children's properties), control view, UIA transaction timeout from `WalkOptions` | Root is a synthetic `AXApplication` whose children are the app's windows, front to back. Roles and actions are mapped to AX names as in cube-linux. Menus are read whole from the HMENU (Win32 and Electron) and pressed with a posted `WM_COMMAND`; UIA-only menus are listed only while open |
| `input` | Tier 2: window messages (`WM_*BUTTON*`, `WM_MOUSEWHEEL`) to the app's child window under the point. Tier 3: SendInput. Keys and text: Unicode SendInput after bringing the app to the front | `cmd` means Ctrl. 120-unit wheel notch per 100 px |
| `watch` | `WH_KEYBOARD_LL` / `WH_MOUSE_LL` on their own thread | Esc, clicks with position, keys. The pause gesture is **right Ctrl twice** (right Alt is AltGr on many layouts) |
| `ocr` | Windows.Media.Ocr in the profile's languages; words joined into phrases with cube-linux's gap rule; CJK joined without spaces | No confidence from Windows: every mark gets 1.0 |
| `overlay` | Layered, click-through, topmost tool window, colour-keyed; `WDA_EXCLUDEFROMCAPTURE`; DPI-scaled | Same ring and label as macOS |
| `session` | Locked (WTS session flags), input desktop ≠ "Default" (UAC, sign-in), password focus (UIA IsPassword), protected window in front; terminal = the console window's root owner (Windows Terminal parents its pseudo-console window to itself), else the nearest ancestor process with a window; `cube setup` | |
| `sandbox` | Windows PowerShell 5.1 (`-NoProfile -EncodedCommand`, UTF-8 output) in the AppContainer `Cube.Shell`: network capabilities only with `--net`, the work dir granted (TEMP in `.tmp`), a kill-on-close job object for the whole process tree | Reads are narrower than on macOS and Linux: system and program folders only |

cube-cli on Windows:
- Wording in `os.rs`. Config in `%APPDATA%\Cube`.
- Clock from `GetLocalTime`, stderr to the log via `SetStdHandle`, prompts on `CONIN$`/`CONOUT$`, toasts through `notify-rust`.
- `cube setup` on Windows too; `libc` only on Unix.
- `menu_for_combo` treats Ctrl as primary on every OS but macOS.

## Checks
| Check | Result |
|---|---|
| macOS: `cargo clippy --all-targets`, `cargo test` | clean (the one existing warning, a stray blank line in `agent.rs`, fixed); all tests pass |
| Linux: `lab/probes/xcheck/xcheck.sh x86_64-unknown-linux-gnu clippy` | clean, contract included |
| Windows: `lab/probes/xcheck/xcheck.sh x86_64-pc-windows-msvc clippy` | clean: whole workspace, tests included, contract included |
| `cargo deny check licenses bans sources` (6 targets) | ok |

`xcheck.sh` copies the workspace and turns off `ureq`'s TLS. Its crypto crate compiles C for the target; everything else is pure Rust. The Windows unit tests (key combos, text events, pause double tap, OCR phrases, `-EncodedCommand`, role and shortcut mapping) **compile but have not run**.

## Not verified: nothing has run on Windows
Update: the first run on a real machine is [lab note 22](22-windows-first-run.md).

There is no Windows machine here; the Mac's VMware Fusion has only the Ubuntu VM. A Windows 11 VM (ARM, so `aarch64-pc-windows-msvc`, or x64 under emulation) would be the next step. In order:
1. `cube setup`: UI Automation, capture, hooks, OCR language, and **whether PowerShell runs inside the AppContainer at all** (it may need more than system folders; `cmd.exe` is the fallback).
2. `cube windows`, `cube displays`, `cube shot`, `cube shot --display N` at 100% and 150% scale (are UIA rects, GDI and the cursor in one pixel space?).
3. `cube ax dump` on Notepad, Explorer, Calculator (UWP pid) and Edge/Chrome: cache-request speed on a large Chromium tree.
4. Tier 2 clicks on Win32, WinUI and Chromium windows; tier 1 presses; menus via HMENU + `WM_COMMAND` across processes.
5. `cube watch`: Esc, takeover, right Ctrl twice; Cube's own SendInput not counted.
6. The ghost stays out of captures; toast notifications from an unpackaged exe; the `CONIN$` prompt inside Windows Terminal; `terminal_pid` in Windows Terminal and conhost.
