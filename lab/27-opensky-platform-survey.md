# 27 · opensky's platform layer: what Cube should take (survey)

2026-12-19 · Source: github.com/saadkamal/opensky at `4c1b65e` (0.9.2, MIT),
plus its 126 issues and 300 pull requests, read with `gh`. The survey part
was not measured; each finding below is what opensky's testers reported
on desktops Cube has never run on, checked against Cube's code.

## What opensky runs on

| desktop | opensky | Cube |
|---|---|---|
| X11 | xdotool, ffmpeg `x11grab`, AT-SPI through a Python helper | `x11.rs` (x11rb, XTest, XI2), tested in Xvfb |
| Hyprland / Omarchy | `hyprctl` (Lua dispatchers), `wtype`, `wlrctl`, `grim`; one monitor only | `hypr.rs` IPC + `vinput` + `wlcopy`, tested on **0.53.3** |
| GNOME Wayland | Python + GStreamer portal helper, Mutter IdleMonitor; confirmed by testers on GNOME 46, 50, 51 | generic portal route, **never run on GNOME** |
| KDE Wayland | not on main; PR #362 (open) was live-tested on a two-monitor Plasma | KWin route, the daily driver |
| niri / Sway | local-only commands; full Sway in PR #320 (open) | `vinput` + `wlcopy`, Sway tested headless |

Cube already covers more desktops, in-process and without CLI dependencies.
What opensky adds is its **bug reports from real machines**. Its code
(Python/GStreamer helpers, xdotool, wtype, wlrctl, grim, gsettings layout
reading, clipboard paste) is not worth porting.

## Findings, checked against Cube

| # | opensky finding (source) | Cube today | verdict |
|---|---|---|---|
| 1 | **Hyprland ≥ 0.55 with a Lua config evaluates `hyprctl dispatch` as Lua.** Legacy strings such as `focuswindow address:…` are a Lua syntax error, and they fail without telling the caller. opensky uses `hl.dsp.focus({ … })` and `hl.dsp.cursor.move({ x, y })`, tested on 0.57.2 (#146, #363). Other projects detect the engine by probing `hl.dsp.no_op()` | `hypr::activate` sends `dispatch focuswindow address:…` wrapped in `keyword cursor:no_warps` | **Broken on current Omarchy** (it uses the Lua config): `open_app` and window switching fail. Fix first |
| 2 | **GNOME drops any keysym the active layout lacks, without an error.** On a Russian, Greek, Arabic or Persian layout, Ctrl+C sent as the keysym `c` does nothing. opensky uses the layout's key when it has one, else the US key position, which is how apps match shortcuts on non-Latin layouts (`gnome-portal.py` `shortcut`) | `key_combo` sends letters as keysyms (`NotifyKeyboardKeysym`). That is also KWin's keysym path, the one with the sticky Shift (lab 26) | Same class as lab 26: send combo letters as keycodes from `keymap::current()`, else the evdev US position |
| 3 | **GNOME at scale ≠ 1: absolute pointer motion lands off target** (PR #218, NixOS GNOME at scale 2). Their fix sends relative motion from the cursor metadata | `motion()` sends `NotifyPointerMotionAbsolute` in logical pixels relative to the stream, exactly like opensky's main | Unmeasured on both GNOME and KDE at 1.25 or 2. Measure before choosing between scaling the absolute coordinates by buffer/logical and relative motion |
| 4 | **GNOME lets the person share the screen with "Allow Remote Interaction" off** (#55, #361). opensky checks `devices & 3` in the `Start` reply. On GNOME 51 with NVIDIA it is never granted, even with the box ticked (unresolved upstream) | `input` comes from `AvailableDeviceTypes` (what the portal offers), not from what `Start` granted. Each click fails, `cast::reset()` drops the session, and the next call opens a new one, **probably showing the dialog again on every action** | Read `devices` from `Start`. Without input, keep the capture session and tell the model and `cube setup` why |
| 5 | **KDE with several monitors can stream the whole workspace as one stream without `position`** (PR #362, xdg-desktop-portal-kde work item 37) | A missing `position` becomes (0, 0). That's right only when the layout starts at (0, 0) | When `position` is missing, accept the stream only if its size equals the union of KWin's outputs, otherwise refuse pointer input on it |
| 6 | **X11: a remapped spare keycode is read late.** xdotool maps a missing character onto a spare key and restores the mapping. With no delay the app reads `NoSymbol`: 0/6 runs exact, versus 6/6 with 12 ms (PR #140, Xvfb) | `x11::keycode_for` remaps the spare and sleeps 20 ms, on press and on release. The next character remaps it ~8 ms after the release, about 30 ms after character N's press. That's safer than xdotool's, but a busy app that reads the key late would get character N+1's mapping | Probe in Xvfb with `héllo wörld çàü ñ € 中文 ok`, under load. Possible fix: rotate between several spare keycodes |
| 7 | **X11: input sent while the person still holds modifiers combines with them** (#415: an approval shortcut held during typing became Ctrl+Shift+W) | Cube's pause shortcut is Meta+Shift+P. Nothing checks for keys physically held when input starts | Before input on X11, `QueryKeymap` and wait (bounded) for the modifiers to lift. The portal merges seat state too: note it, don't fix it yet |
| 8 | **Windows: SendInput with `wScan = 0` leaves Chromium's `KeyboardEvent.code` empty** (#421, PR #424, measured for arrows in Electron) | Every key in `combo_inputs` has `wScan` 0 | Covers every Chromium and Electron app that matches `code` (VS Code keybindings, web apps). Fill `wScan` from `MapVirtualKeyW(vk, MAPVK_VK_TO_VSC_EX)` |
| 9 | GNOME scroll: `NotifyPointerAxisDiscrete`, one step per ~100 px, works for testers | GNOME uses the unmeasured branch (pixels in 6 continuous steps) | Calibrate with `scroll-cal` on GNOME |
| 10 | GNOME 46's `pipewiresrc` never attaches cursor metadata (#352, PR #355) | Not affected: `pw.rs` negotiates the cursor meta itself, without GStreamer. The pointer is best effort anyway (lab 15 finding 1) | none |
| 11 | ext-idle-notify **v2** (`get_input_idle_notification`): v1 honours idle inhibitors, so a playing video hides the person's key presses (#183) | `watch.rs` already uses v2 when the compositor offers it | ✓ |
| 12 | Zero-byte, cursor-only PipeWire buffers replaced the last frame (PR #181) | `pw.rs` keeps the last image unless the chunk holds a whole frame | ✓ (`SPA_CHUNK_FLAG_CORRUPTED` isn't checked: low) |
| 13 | GNOME replaces the restore token on every `Start` | Cube saves the token from every `Start` | ✓ |
| 14 | Keyboard layout from gsettings, or from kxkbrc reconciled with `org.kde.keyboard` (PR #240, ~400 lines) | `keymap.rs` reads `wl_keyboard.keymap`, the keymap the compositor actually uses, on every desktop | ✓ Cube's approach is simpler and more general. Gap: an active IME (ibus Pinyin) is invisible to it. opensky treats non-xkb sources as untypable |
| 15 | NixOS: tools not at FHS paths (PR #219) | `libpipewire-0.3.so.0` and `libxkbcommon.so.0` are dlopen'd by soname. They may not resolve on NixOS without `LD_LIBRARY_PATH` | Low. Mention in `cube setup` when a dlopen fails |

Not relevant to Cube: Electron bar placement and focus (#146, #317),
AppImage/FUSE (#223), and their 0–1000 grid confusion (#352; Cube uses pixels
since lab 09).

## Proposed order (go-ahead given; results below)

1. **Hyprland Lua dispatch** (#1). Probe in a nested Hyprland ≥ 0.55 with a Lua
   config, inside headless Sway as in lab 15 step 5:
   - does the legacy `dispatch` fail, and how;
   - does `hl.dsp.focus({ window = "address:…" })` work;
   - what replaces `keyword cursor:no_warps`;
   - do `j/clients`, `j/cursorpos` and `j/getoption` still answer.

   Then detect once (`hl.dsp.no_op()`) and keep both syntaxes.
2. **Portal grant check** (#4): read `devices` from `Start`. Small; it can be verified on KDE by unticking input in the dialog.
3. **Combos as keycodes on the portal** (#2), with the US-position fallback. Check on KDE with a Russian layout added.
4. **Windows scan codes** (#8): on your Windows machine, a test page that logs `event.code`.
5. **X11 probes** (#6, #7) in Xvfb, with their own `XDG_RUNTIME_DIR`.
6. **GNOME VM** (Ubuntu 26.04, GNOME 50) for #3, #9 and #2: pointer at scale 1, 1.25 and 2; scroll calibration; Ctrl+C on a Russian layout. Also KWin at 1.25 for #3.
7. **KDE workspace stream** (#5): needs a second monitor (or a virtual output).

## Results

Test machines: QEMU/KVM VMs in `~/vms` (virtio-vga-gl, input and screenshots
through QMP and VNC, so the host's desktop is never touched):
- Arch with **Hyprland 0.57.2**;
- Ubuntu 26.04 with **GNOME Shell 50.1** (Mutter 50.1, xdg-desktop-portal-gnome 50).

### 1 · Hyprland Lua dispatch: fixed, verified on 0.57.2

0.57.2 ignores `hyprland.conf` and generates `hyprland.lua`, so a fresh
install is Lua-only. Over the IPC socket:

| request | answer |
|---|---|
| `dispatch focuswindow address:0x…` (legacy) | `error: 3 … ')' expected near 'address'` |
| `keyword cursor:no_warps true` | `unknown request` |
| `dispatch hl.dsp.no_op()` | `ok` (the engine probe) |
| `dispatch hl.dsp.focus({ window = "address:0x…" })` | `ok`, but the pointer warps to the window's centre |
| `eval hl.config({ cursor = { no_warps = true } }); hl.dispatch(hl.dsp.focus({…})); hl.config({ cursor = { no_warps = false } })` | `ok`; focus moves, the pointer stays |
| focus on a missing window | `warning: … window not found` |
| `j/getoption cursor:no_warps` | `{"option":…, "bool":…, "set":…}` (no `int` any more) |
| `[[BATCH]]` of `j/` queries; `j/clients`, `j/monitors`, `j/cursorpos` | unchanged |

`hypr::lua()` probes `hl.dsp.no_op()` once per instance. `activate` uses the
`eval` form on Lua and the legacy form otherwise. `getoption` reads `bool` or
`int`. `cube setup` prints `hl.bind("SUPER + SHIFT + P", hl.dsp.exec_cmd("… pause"))`
for `hyprland.lua` (Omarchy: `bindings.lua`), and finds it once added (`--`
comments are skipped).

Live checks:
- `cube windows` works.
- `cube click --global --borrow-focus` focuses the calculator, clicks, and
  gives focus back to foot; the pointer doesn't move.
- The bound key runs `cube pause`.
- Typing `7*6⏎` in the calculator gives 42.

The legacy branch wasn't rerun; 0.53.3 is covered by lab 15.

### 4 · Portal grant check: fixed, verified on GNOME 50

GNOME's dialog has "Allow Remote Interaction" **off by default**. `Start` then
answers `devices` = 0, with the screen shared.

- `cast.rs` keeps `devices`.
- Input calls fail with a plain reason instead of retrying.
- `cube setup` asks once more (dropping the token) and then reports:
  `✗ Input control: the screen is shared, but mouse and keyboard weren't allowed … run cube setup to be asked again`.
- With the box ticked, input ✓. The token is restored silently on later runs.

### 2 · Combos as keycodes: done; a new finding about the active layout

`key_combo` on the portal sends each key of a combo as the compositor
keymap's keycode (plus the modifiers its level needs). A character the layout
lacks goes to its US position. This works on GNOME with **the first layout
active**: `us,ru` with `us` active, Ctrl+A → keycode 30 ✓.

**New: Cube types into the wrong layout when the active one isn't the
first.** With `us,ru` and **ru active**:
- `cube type " hello"` produced ` руддщ`;
- Ctrl+A did nothing, with the old (keysym) build and the new (keycode) build
  alike;
- a physical Ctrl+A works.

`keymap.rs` reads group 0 of `wl_keyboard.keymap`, but the compositor applies
the active group to the keycodes Cube sends. Only group 0 is available because
the active group comes in `wl_keyboard.modifiers` events, and those go only to
a client with keyboard focus, which Cube never has. On GNOME nothing else tells
the layout:
- `org.gnome.desktop.input-sources` `mru-sources` stays empty and `current`
  stays 0 after switching;
- there's no ibus in a minimal install;
- the Shell has no D-Bus interface for it.

X11's `keycode_for` also only searches group 0 (unchecked).

Options (decided below, under "Not done here": c, plainest form):

| option | covers | cost |
|---|---|---|
| **a. libei via `ConnectToEIS`** (RemoteDesktop v2) | GNOME and KDE: the EIS server sends its keymap **and modifier/group state** to the client, so Cube would know the active group. Offered on GNOME 50 (VM) and on the KDE box; `libei.so.1` is installed on both | A new input backend (dlopen'd libei), replacing the Notify* calls; the largest change |
| b. A group reader per desktop | KDE (`org.kde.keyboard` `getLayout`), X11 (XKB state). **GNOME has no source** | Small each, but GNOME stays broken |
| c. Report, don't fix | Typing checks what landed (AT-SPI text, where the app exposes it) and tells the model "the keyboard layout is ru; switch it" | Small. The model can switch the layout (Super+Space) itself |

vinput (wlroots) isn't affected, because it carries its own keymap.

### 3 · GNOME pointer at scale ≠ 1: fixed, verified at 1, 1.25 and 2

A GTK window logged where clicks landed (logical pixels).
`NotifyPointerMotionAbsolute` on Mutter 50 reads the position in **stream
pixels**, not the spec's logical pixels:

| scale | sent | landed |
|---|---|---|
| 2 | 240,150 · 480,300 · 864,480 | 120,75 · 240,150 · 432,240 (×0.5) |
| 1.25 | 384,240 · 768,480 · 1382,768 | 307,192 · 614,384 · 1106,614 (×0.8) |

- **Relative** motion (`NotifyPointerMotion`) is exact logical pixels, with no
  acceleration: from 0,0, +400,+300 landed at 400,300, and +300,+200 from
  800,480 landed at 1100,680.
- The cursor metadata is in stream pixels: at 1.25 it read 768,480 for logical
  614,384. Cube already converts it.
- A warp to 0,0 opens the Activities overview when hot corners are on
  (Ubuntu turns them off).

Fix (`input::portal_motion`):
- The absolute motion stays as the spec says.
- The first move on each stream reads where the pointer went, from a fresh
  frame (GNOME) or from KWin.
- It keeps whichever reading fits: logical pixels, or stream pixels (logical
  per stream pixel = monitor width / frame width). Near the corner, where both
  fit, nothing is learned yet.
- Any remainder goes as relative motion.
- Drag steps after the first use relative motion alone, so a held button never
  passes through the off-target point.
- No desktop is detected: on KWin the reading is 1 and nothing extra is sent.

Results, where the GTK window logged the click:

| scale | target | landed |
|---|---|---|
| 1 | 480,300 · 960,600 · 1919,1080 | 479.5,299.5 · 959.5,599.5 · 1918.5,1079.5 |
| 1.25 | 384,240 · 768,480 · 1535,864 | 383.5,239.6 · 767.6,479.6 · 1534.7,863.6 |
| 2 | 240,150 · 480,300 · 959,540 | 239.8,149.8 · 479.8,299.8 · 958.8,539.8 |

A whole `cube click` process, session open included, takes 330–400 ms. KWin
at 1.25 is not measured yet; its landing will read 1 if KWin follows the spec.

**Side finding: Mutter 50.1 sends no frames while a fullscreen window is
direct-scanned-out** (shared-memory casts; fixed upstream in 50.5,
mutter#3903). With a fullscreen probe, every grab said "the screen-sharing
stream sent no frame", at any scale, including with GStreamer's
`pipewiresrc`. The cursor-only buffers kept coming. Closing the fullscreen
window fixed it. Otherwise Mutter sends a full frame ~45 ms after a paused
stream resumes, even on a still screen. Nothing to change in Cube: Ubuntu's
50.x updates carry the fix.

### 9 · GNOME scroll: fixed, wheel clicks

`cube scroll` sent pixels in six continuous steps, with `finish` on the last.
That is a touchpad swipe ending at speed, so apps glide on (kinetic scrolling):

| sent through the portal | GTK4 scrolled window | Firefox |
|---|---|---|
| `cube scroll 100` (old) | 249 | **2,677** |
| `cube scroll 400` (old) | 1,013 | **10,927** |
| 6 × 20 px, no `finish` | 300 (2.5×) | 480 (4×) |
| 6 × 20 px, `finish` right after | 2,507 | 3,297 |
| 6 × 20 px, `finish` after 0.15–0.2 s | 300 | 480 |
| one discrete click | 108 | 114 |

Pixels are scaled by each toolkit: GTK 2.5×, Firefox 4×. A click is ~110 px
in both. On the portal outside KDE, `cube scroll` now sends `round(dy / 110)`
discrete clicks (at least one), one every 16 ms:

| `cube scroll` | Firefox, scale 1 | Firefox, scale 1.25 | GTK, scale 1.25 |
|---|---|---|---|
| 100 | 114 | 115 | 92 |
| 400 | 456 | 460 (−400) | 370 (−400) |
| 1500 | 1,596 | 1,612 | 1,294 |

KDE keeps lab 25's continuous calibration: there, a click scrolled only 27 px
in Firefox. The virtual-pointer branch now divides `dy` as a float.

### GNOME pause shortcut: a custom shortcut

GNOME's GlobalShortcuts portal answers **"An app id is required"** to an app
started from a terminal. On GNOME, setup now looks through the custom shortcuts
(`gsettings`) for one that runs `cube pause`. If there is none, it prints one
bash/zsh command that adds Super+Shift+P. The command keeps existing custom
shortcuts and is safe to run twice. Checked: after running it, setup shows
`✓ Pause shortcut: <Super><Shift>p`, and the key pressed during `cube watch`
reaches Cube.

### 8 · Windows scan codes: done, compile-checked only

`combo_inputs` now fills `wScan` from `MapVirtualKeyW(vk, MAPVK_VK_TO_VSC_EX)`
for every key, modifiers included. An `E0`/`E1` prefix also sets
`KEYEVENTF_EXTENDEDKEY`. Typing stays `KEYEVENTF_UNICODE`.

- `xcheck.sh x86_64-pc-windows-msvc clippy`: clean for `cube-windows`. The
  one warning is an unused import in `cube-cli/src/tui.rs` that was already
  there.
- To check on Windows:
  - `cargo test -p cube-windows`: `combo_events_carry_scan_codes` expects
    Ctrl 0x1D, S 0x1F, and Left = E0 4B.
  - Open `lab/probes/win-scan/code.html` in Chrome or Edge and send
    `cube key --pid <browser> left` and `ctrl+shift+k`. `code` must not be
    empty (red).

### 6 · X11 spare keycode: fixed, measured in Xvfb

`lab/probes/x11/spare.sh` runs a private `Xvfb :77 -noreset` with its own
runtime dir and no session bus. `reader` (in the probe crate) plays its own
EWMH window manager and reads keys like an Xlib app. A `MappingNotify` makes
it refetch the mapping **as the server has it when it handles the event**,
and it can wait a set delay before each event, like a busy app. Text:
`héllo wörld çàü ñ € 中文 ok`, 3 runs each.

| reader's delay per event | old (one spare, remapped per character) | new |
|---|---|---|
| 0 ms, 5 ms | exact | exact |
| 20 ms | `héllo wàrld 中文文 文 文 文文 ok` | exact |
| 50 ms | `höllo w文rld 文文文 文 文 文文 ok` | exact |
| 100 ms | — | exact |

The race isn't about the gap after each character. A busy app falls further
behind with every key, so any remap during typing can be read late. Fix
(`x11::preload`, called by `type_text`):
- Before typing, every character the layout lacks gets a spare keycode of its
  own, in one batch, with a single 20 ms wait.
- Nothing is remapped while typing.
- Lent keycodes stay mapped (no key sends them) and are listed in the root
  property `_CUBE_LENT_KEYCODES`, so later processes lend them again. Before,
  each process used up a free keycode. Measured: the text lends 9, and two
  more processes still leave 9 free.
- A text needing more spares than are free is refused before anything is
  typed, with the count, so the model can type it in parts. Xvfb and this
  box's Xwayland both have **18** free keycodes. Measured: 40 distinct CJK
  characters with remapping during typing, read 30 ms late, came out wrong;
  now they're refused. Accessibility insertion is tried first anyway, and it
  covers most long CJK text in GTK and Qt apps.
- Shortcut keys the layout lacks still lend one spare on the spot
  (`keycode_for`).

### 7 · X11 held modifiers: fixed, measured in Xvfb

With Ctrl held (xdotool `keydown ctrl`), `cube type "abc"` arrived as
Ctrl+A, Ctrl+B and Ctrl+C (state 0x4). Before keys on X11 (`type_text` and
`key_combo`), `x11::wait_modifiers_up` now polls `QueryKeymap` against the
modifier map for up to 1.5 s:
- Ctrl released after 0.5 s: `abc` typed plain, 562 ms in all.
- Ctrl held throughout: refused with `Ctrl is held down on the keyboard, and
  keys sent now would combine with it; nothing was sent`.

The portal merges the seat's modifiers the same way, but it has no
`QueryKeymap`. Not handled there.

### 5 · Streams without `position`: placed, unit-tested only

`cast::open` used (0, 0) for a stream without `position`. Now
`wlcopy::output_places` reads every output's logical place over xdg-output,
on any compositor (screencopy not needed). `place` then uses:
- **the union of the outputs** for a stream that size (KDE's whole-workspace
  stream), starting at the layout's top-left corner, which can be negative;
- **that output** when exactly one output has the stream's size;
- otherwise, the stream is dropped, with a reason ("share the monitors one by
  one") if it was the only one;
- (0, 0) when no outputs are known.

`output_places` was checked live on GNOME: one 1536×960 output at scale 1.25.
Plasma's workspace stream itself needs KDE with two monitors.

### Not done here

- **KWin at 1.25** (#3): the landing check reads 1 there if KWin follows the
  spec, so nothing extra is sent. It's checked by the next run on the KDE box.
- **Active layout group** (#2): decided on 2026-12-19. Take **c, in its
  plainest form**: no new code path. The agent looks at the screen after every
  typing step, so text typed in the wrong layout (` руддщ`) is in front of
  the model, which can switch the layout (Super+Space on GNOME) and type
  again. Telling it the cause would need a new return value in all three
  platform crates. libei (a) and per-desktop readers (b) would add input paths
  to maintain. The note is in `keymap.rs`. Unexplained: on GNOME with `ru`
  active, a physical Ctrl+A selected all, but Cube's Ctrl + keycode 30 didn't.
  GTK matches shortcuts by keycode across layouts, so they should behave the
  same. Not pursued.

### Files

- `cast.rs`: `devices`; `cursor_near`; per-session pixel and landing maps;
  `place`.
- `input.rs`: `portal_motion` and `relative`; `landing_fit`; drag `step`;
  wheel clicks; combo keycodes; X11 preload and modifier wait.
- `x11.rs`: `preload`, lent keycodes, `wait_modifiers_up`.
- `wlcopy.rs`: `output_places`.
- `hypr.rs`: `lua()`, `activate`.
- `shortcuts.rs`: the Hyprland Lua line and the GNOME custom shortcut.
- `keymap.rs`: test helpers are shared with `input.rs`.
- `cube-windows/src/input.rs`: scan codes.
- Probes: `lab/probes/x11/{spare.sh, src/bin/reader.rs}`,
  `lab/probes/win-scan/code.html`. The VM tooling stays in `~/vms`, outside
  the repo.
