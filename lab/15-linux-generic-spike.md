# 15 · Linux beyond KDE: a generic tier, desktop routes as bonuses (spike)

2026-12-17 · Ubuntu 26.04, KDE Plasma 6.6 Wayland (the only desktop installed) · probes in `lab/probes/generic/`, `lab/probes/pwgrab/`, `lab/probes/x11/`

The user wants Cube to run on any Linux desktop (GNOME, Hyprland/Omarchy,
Sway, niri, COSMIC, Xfce/MATE/Cinnamon on X11, …), not only KDE. The goal is a
**generic frame** built on cross-desktop standards, with desktop-specific
routes (KWin today) as optional upgrades.

Today `cube-linux` is KDE-only in one place, `screen::desk()`. Everything that
asks "which windows, where, which is in front, where's the pointer, activate
this" goes through a KWin script, and capture goes through KWin ScreenShot2 or
spectacle. Without KWin, Cube does nothing useful. AT-SPI, tesseract, bwrap,
the portals and ext-idle-notify are already cross-desktop.

## Measured on this box

| probe | result |
|---|---|
| **ScreenCast portal → PipeWire, consumed in Rust via `dlopen("libpipewire-0.3.so.0")`** (`pwgrab`) | ✅ **no headers, no bindgen, no clang**. SPA pods built by hand (~40 lines). 1920×1080 BGRx in a memfd, **first frame 18 ms** after connect |
| same, stream paused with `pw_stream_set_active(false)` between grabs | ✅ **0 frames, 0 cost while paused**; **resume → frame in 5–7 ms**; at one grab per 0.7 s: KWin +1% of a core, Cube ~0.1% |
| same, streaming continuously | 1 fps: KWin +0.5% · 5 fps: +3% · 30 fps: +13% (GStreamer run). Reading a frame (every 64th byte) costs ~0.12 ms |
| cursor position from the stream (`cursor_mode` = metadata, `SPA_META_Cursor`) | ✅ (1741, 343) vs KWin's `cursorPos` (1742, 343), off by the cursor hotspot. Needs the Meta param's size as a **range**: a fixed Int isn't negotiated |
| portal session restore | ✅ the restore token saved in lab 12 still starts RemoteDesktop+ScreenCast **silently**, in 20–30 ms |
| front app via AT-SPI (frame with state ACTIVE) | ✅ 19 apps scanned in **36 ms**, same pid as KWin's active window |
| AT-SPI window position | ⚠️ Qt6 Konsole reports its true screen position. Lab 12 found Dolphin's child extents window-relative, and as far as I know GTK always says (0, 0). **Not trustworthy on Wayland** without a desktop route |
| X11 through pure-Rust `x11rb` (no libX11), Xvfb + `kwin_x11` on a private D-Bus | ✅ EWMH list with pid and position **0.1 ms** · root `GetImage` 1600×900 **6.8 ms** · XTest motion lands · XScreenSaver idle · **XI2 raw key events (Esc seen)** and buttons, without grabbing |
| X11 from inside this Wayland session (XWayland, `DISPLAY=:0`) | ⚠️ the window list answers, but root `GetImage` fails (`BadMatch`). On Wayland, Cube must use the Wayland routes even though `DISPLAY` is set |
| logind `LockedHint` / `IdleHint` | readable (`LockedHint=no`, `IdleHint=no`). Didn't lock the screen to see whether Plasma flips it |
| `/dev/uinput` | `crw------- root`: a uinput route would need a udev rule (copy-paste command) |

### Gotchas found

- **PipeWire direction**: `SPA_DIRECTION_INPUT` is **0**. Passing 1 registers the stream as `Stream/Output/Video`, and WirePlumber answers "no target node available". The message doesn't point at the cause.
- Without a `video/x-raw` format, linking also fails, as "target not found". The working combination: `target_id` = the portal's node id (PipeWire turns it into `node.target`), plus `media.type=Video media.category=Capture`, and no `media.role`.
- GStreamer's `pipewiresrc` can't pause and resume a live stream (PAUSED→PLAYING never delivered a frame). The raw `pw_stream_set_active` can.
- **KDE posts a desktop notification for every new portal session.** The probes hit "Created too many similar notifications". Cube must keep **one long-lived session** per run, not one per capture.

## From documentation, not tested here

Sources: [wayland.app protocol tables](https://wayland.app/protocols/ext-idle-notify-v1) and xdg-desktop-portal-hyprland's [`hyprland.portal`](https://github.com/hyprwm/xdg-desktop-portal-hyprland/blob/main/hyprland.portal).

| | GNOME (Mutter) | KDE (KWin) | Hyprland / Omarchy | Sway, niri | COSMIC | X11 |
|---|---|---|---|---|---|---|
| ScreenCast portal | ✅ | ✅ measured | ✅ xdph | ✅ xdpw (wlr) | ✅ | n/a (XGetImage) |
| RemoteDesktop portal (input) | ✅ | ✅ | ❌ not in xdph | ❌ | ? | n/a (XTest) |
| `wlr-virtual-pointer` + `virtual-keyboard` | ❌ | ❌ | ✅ ✅ | ✅ ✅ | ❌ / ✅ | n/a |
| ext-idle-notify | ❌ (Mutter has `org.gnome.Mutter.IdleMonitor` on D-Bus) | ✅ | ✅ | ✅ | ✅ | XScreenSaver ✅ |
| GlobalShortcuts portal | ✅ recent GNOME | ✅ | ✅ | ❌ | ? | XI2 raw keys ✅ |
| window list with positions | extension only | KWin script (done) | `hyprctl clients -j` / IPC socket | sway IPC `get_tree`; `niri msg --json` | ? | EWMH ✅ |
| `ext-foreign-toplevel-list` (titles, no positions) | ❌ | ❌ | ✅ | ✅ | ✅ | n/a |

Hyprland's portal keeps a restore token only if the share picker's "allow restore token" box is ticked, or with `allow_token_by_default` in `~/.config/hypr/xdph.conf`. Omarchy is Hyprland, so it falls in that column.

## Proposed frame

Cube picks one route per capability at startup, from `XDG_SESSION_TYPE`,
`XDG_CURRENT_DESKTOP`, `HYPRLAND_INSTANCE_SIGNATURE`, `SWAYSOCK` and
`NIRI_SOCKET`, plus what answers on the bus. `CUBE_DESK=generic|x11|kwin`
forces a route for testing. `cube setup` lists the route each capability got,
what's missing, and a copy-paste command where one helps, as `grant-capture`
does now.

| capability | generic Wayland (any compositor with portals) | X11 | bonuses |
|---|---|---|---|
| capture | **ScreenCast portal, one long-lived session, stream paused between grabs** (5–7 ms per grab), the monitor under the front window/pointer | `GetImage` / MIT-SHM | KWin ScreenShot2: one window, even when covered |
| front app | AT-SPI ACTIVE frame | `_NET_ACTIVE_WINDOW` + `_NET_WM_PID` | KWin, Hyprland, Sway, niri IPC |
| window geometry | **unknown → "screen mode"**: the monitor is the working area; AT-SPI marks used only when a route gives the window origin | EWMH + `TranslateCoordinates` | KWin, Hyprland, Sway IPC |
| activate a window | `open_app` (desktop-file launch usually raises the running instance); otherwise ask | `_NET_ACTIVE_WINDOW` client message | KWin, `hyprctl dispatch focuswindow`, swaymsg |
| pointer position | ScreenCast cursor metadata | `QueryPointer` | KWin, `hyprctl cursorpos` |
| input | RemoteDesktop portal (shares the capture session: one consent); else wlr virtual pointer/keyboard; else AT-SPI actions only (press, set text) | XTest | uinput with a printed udev rule (maybe) |
| busy / idle | ext-idle-notify; GNOME: Mutter IdleMonitor; else stream activity (frames + cursor moves) | XScreenSaver + XI2 raw events (keys, **Esc works again**) | |
| locked | logind `LockedHint`, then `org.freedesktop.ScreenSaver` | same | |
| pause shortcut | GlobalShortcuts portal; else the TUI key | XI2 raw keys | |
| controls, OCR, shell sandbox | AT-SPI, tesseract, bwrap (already generic) | same | |

Screen mode costs: covered windows can't be seen (the user's screen is what's
seen), and on generic Wayland, AT-SPI coordinates can't be placed, so pointing
works from pixels (vision, OCR) while AT-SPI actions still work by element.
That matches watching the user's screen, but agent tasks in a background
window need a desktop route.

On GNOME, the screen-sharing indicator stays in the top bar while the session
is open. For an always-on watcher that's arguably honest, but it is visible.

## Build order (for go-ahead)

1. `cube-linux`: split `desk()` into routes (`kwin` as today, `generic`, `x11`) behind one internal interface (list, front, geometry, activate, pointer, capture), with `CUBE_DESK` to force one.
2. `pw.rs`: the dlopen PipeWire consumer from `pwgrab` (pause/resume, cursor meta). `cast.rs`: one portal session per run, RemoteDesktop+ScreenCast when offered, else ScreenCast only. Input moves onto that session.
3. Generic Wayland route: AT-SPI front app, screen mode, cursor meta. Test it on this box with `CUBE_DESK=generic`, KWin left alone.
4. X11 route on `x11rb` (pure Rust, MIT/Apache). Tested in Xvfb + `kwin_x11` on a private bus, as in this spike.
5. wlroots virtual pointer/keyboard (Hyprland, Sway, niri) and the Hyprland IPC bonus (Omarchy).
6. Later bonuses: Sway/niri IPC, Mutter IdleMonitor, a GNOME Shell extension for window geometry.

Verification beyond this box needs other desktops: nested `sway` or Hyprland in
a window (needs `sudo apt install sway` or similar), or VMs (`virt-install` is
available) for GNOME and Omarchy.

## Implementation (steps 1–4), same day

The user said go for steps 1–4. What landed in `cube-linux`:

| file | role |
|---|---|
| `desk.rs` | picks the route once (`CUBE_DESK`, else Wayland + KWin on the bus → `kwin`, Wayland → `generic`, `DISPLAY` → `x11`). Holds the one window model (`Win`, with `exact`: are the bounds the window's own?), the cache, and the activate and pointer dispatch |
| `kwin.rs` | the KDE route: the KWin script window list and activation moved here from `screen`/`ax` |
| `generic.rs` | the generic Wayland route: AT-SPI's ACTIVE window says which app; every window's bounds are the monitor (screen mode); activation only succeeds if the app is already in front |
| `x11.rs` | the X11 route on `x11rb`: EWMH, `GetImage`, XTest (keysyms the layout lacks go on a spare keycode), and an XI2 raw-event thread that also grabs Meta+Shift+P |
| `cast.rs` | the one portal session per run: RemoteDesktop+ScreenCast where offered, else ScreenCast only. Restore token as before (same file name, so old grants still restore). Capture, the pointer, and the session for input |
| `pw.rs` | the dlopen PipeWire consumer from `pwgrab`: streams connect inactive and are resumed for one frame per grab, cursor metadata, pod unit tests |
| `ax.rs` | `top_frames` (the AT-SPI scan: it asks only the last active window while it stays active, rescans when focus moved, at most once a second while nothing accessible is active). Positions are placed only on `exact` windows |
| `input.rs` | portal calls go through `cast`'s session (a failed call drops it). X11 uses XTest. The pointer is put back only if Cube knew where it was |
| `watch.rs` | X11 user events (key, Esc, click with position) and, on Wayland without ext-idle-notify, Mutter's `IdleMonitor` (GNOME) |
| `session.rs` | lock from logind `LockedHint` (any desktop), then `org.freedesktop.ScreenSaver`. `cube setup` lists what the route offers |

In cube-cli: the wording is desktop-neutral, and pid 0 ("the app in front", when the generic route can't tell) never counts as Cube's own window.

### Checks

| check | result |
|---|---|
| `cargo clippy --all-targets`, `cargo test` | clean; cube-linux 19 tests (pods, format parsing, crop/swizzle added) + 1 ignored live test |
| macOS cross-check (`cargo check --target aarch64-apple-darwin`, cube-llm stubbed) | ✅ no warnings |
| KDE route, regression | `cube windows` and `cube shot` as before (ScreenShot2, 62 ms) |
| generic route on this KDE box (`CUBE_DESK=generic`) | the portal session restored **silently**. Grabs 22–37 ms (1920×1080 incl. RGBA conversion). **Frames after a pause are fresh** (`cast::tests::live_grabs_are_fresh`: 3 of 3 pairs differ). Always-on mode for 30 s: Cube ~1.3% of a core with 4 looks, KWin at baseline. `cube setup` lists screen sharing ✓, window positions ✗ (explained), input ✓ |
| X11 route (Xvfb + `kwin_x11` + kcalc + xterm, private D-Bus and runtime dir) | window list ✓. Capture 6 ms. AT-SPI frames are global and right: a click placed from kcalc's "Seven" frame typed 7. `cube type` + Return ran a command in xterm. xdotool's XTest input is **not** counted as the user's. The Meta+Shift+P grab fires. `cube setup` all ✓. Always-on: 2 CPU ticks in 18 s |

### Findings

1. **KWin sends cursor metadata only when the cursor changed** (id 0 = "no news"), and apparently not while it is hidden. The spike saw positions because the pointer was moving. A fresh stream on a still pointer says nothing. So on the generic route the pointer is best effort: the last metadata or Cube's own last motion. After a click, Cube puts the pointer back only if it knew where it was, rather than sending it to (0, 0).
2. **Unknown front app = pid 0.** Apps without AT-SPI (some terminals, games, Firefox as a snap here) leave the generic route unable to name the app in front. Cube still watches the screen as "the app in front". pid 0 must never count as Cube's own window, or always-on holds forever (it did, until fixed).
3. **The X11 test broke this session's accessibility bus.** The first Xvfb run used `dbus-run-session` with the user's `XDG_RUNTIME_DIR` and `DISPLAY=:0` inherited. The private session's at-spi-bus-launcher took `/run/user/1000/at-spi/bus_0` and deleted it on exit. The real launcher still runs, but new clients can't connect until it restarts (`systemctl --user restart at-spi-dbus-bus.service`, then restart apps; or log out and in). The later X11 runs use their own `XDG_RUNTIME_DIR`. Any future nested-session test must too.

### Not tested (no such desktop here)

- GNOME: Mutter `IdleMonitor`, its ScreenCast cursor metadata, the RemoteDesktop dialog, the top-bar indicator.
- Hyprland, Sway, niri: capture should work through their portals. **Input doesn't** (no RemoteDesktop); that's step 5 (wlr virtual pointer/keyboard).
- Multi-monitor in screen mode: Cube uses the monitor the pointer was last seen on.
- HiDPI: the crop scales logical to stream pixels, but it was only seen at scale 1.

## Cleanup

The probes start portal sessions with the lab-12 restore token
(`~/.cache/cube-probe-rd-token`) and close them. The X11 probe ran its own
Xvfb `:77` and a private D-Bus session; both stopped.

## Step 5, part 1 (in progress)

Tested in a headless Sway 1.11 run from unpacked Ubuntu packages (`apt-get download`, nothing installed). Everything was isolated: private D-Bus, PipeWire and WirePlumber with every device monitor off, and `XDG_RUNTIME_DIR`/`XDG_CONFIG_HOME` set **outside** `dbus-run-session`. (Set inside it, the bus daemon and the services it starts still see `/run/user/1000`; that's how the AT-SPI socket was lost earlier.)

What landed:
- `vinput.rs`: wlr-virtual-pointer and virtual-keyboard. The keyboard carries its own XKB keymap: named keys at evdev+8, and each character gets a key from 200 up (as wtype does).
- `input::via()` picks the input path: XTest on X11; on Wayland the virtual devices if the compositor has them (no dialog), else the RemoteDesktop portal. `CUBE_INPUT` forces one.
- Pause: `cube pause` sends SIGUSR1 to running Cubes, but only to those that catch it, so nothing else gets killed. `cube setup` prints the exact config line for Hyprland/Omarchy, Sway or niri and detects when it's there.
- `pw.rs`: accepts packed RGB/BGR, no longer states `maxFramerate`, and maps memfd buffers itself when they aren't marked readable.

Results on Sway (with `foot` and a logger that records mouse and key events):

| check | result |
|---|---|
| `cube type "hello Wörld ✓ é~"`, Return, Shift+Tab, Ctrl+C | exact (`\x03` for Ctrl+C after the preload fix) |
| `cube click --global` at the centre | left down/up in the expected cell |
| `cube shot` through xdg-desktop-portal-wlr | 1280×720, 67 ms. Grabs after a pause take 30 ms and are fresh |
| `cube setup` | screen sharing ✓, input "virtual pointer and keyboard" ✓, pause shows the Sway line |

Findings:
1. xdpw offers BGRx only as DMA-BUF. In shared memory it offers only 24-bit `RGB` here, and its `maxFramerate` range is empty (1/1..0/1), so any stated range fails ("no more output formats").
2. xdpw marks its memfd buffers MAPPABLE but not READABLE, so PipeWire maps them `PROT_NONE`. The copy segfaulted until Cube mapped them itself.
3. A modifier held across a keymap change is lost in the app. Combos and text now load their keys first.
4. **Open:** xdpw 0.8.1 crashes with "ext_image_copy_capture_session_v1: session already has a frame object" when a stream goes streaming → paused → streaming within milliseconds. That happens in `cube click` (two grabs back to back). Spaced grabs (1.5 s apart) work. Fix candidates: don't pause again until the frame after a resume has arrived, keep the stream running briefly after a grab, or use wlr-screencopy directly on wlroots compositors (also no portal dialog).

Not done yet: the Hyprland IPC route (`hypr.rs`: `j/clients`, `j/activewindow`, `j/cursorpos`, `dispatch focuswindow`) and testing in Hyprland nested in the headless Sway. Hyprland has no headless-only mode: run bare, it would try to take the GPU and seat.

## Step 5, part 2: screencopy, the Hyprland route, real compositors

Tested in a VMware Fusion VM (`~/Virtual Machines.localized/cube-wlr.vmwarevm`,
Ubuntu 26.04 arm64, 4 vCPU, 4 GB, the virtual GPU's 3D on), with **real** Sway
1.11 and Hyprland 0.53.3 on the VM's seat, not nested. tty1 logs in as `cube`
by itself and starts whatever `~/.session` names (`sway`, `hyprland`, `none`).
SSH: `ssh -i <vm>/ssh/id_ed25519 cube@$(vmrun getGuestIPAddress <vm>/cube-wlr.vmx)`
(password `cube`, sudo without one). The console is on VNC at
`127.0.0.1:5977` (no password, localhost only), which is how keys reach the
VM's "physical" keyboard. Test apps: foot, gnome-calculator and zenity
(GTK4 needs `GSK_RENDERER=cairo` here), qt6-wayland for xdph's picker. kitty
doesn't start on this virtual GPU.

What landed:
- `wlcopy.rs`: capture through **wlr-screencopy**, no portal: one Wayland
  connection per process, `capture_output_region` for just the region, shared
  memory, XRGB/XBGR8888, y-invert handled. `cast` uses it whenever the
  compositor offers it (Sway, Hyprland, niri, river, Wayfire, labwc);
  `CUBE_CAPTURE=portal` forces the portal.
- `hypr.rs`: the Hyprland route (`CUBE_DESK=hypr`, picked when
  `HYPRLAND_INSTANCE_SIGNATURE` is set and the socket answers). `j/clients`,
  `j/monitors`, `j/activewindow`, `j/cursorpos`; windows on the shown
  workspaces (plus the special one), ordered special > fullscreen >
  floating/pinned > tiled, then by `focusHistoryID`. Activation is
  `focuswindow`, wrapped in `cursor:no_warps 1` … `0` in one batch so your
  pointer doesn't jump to the window.
- `pw.rs`: streams of xdg-desktop-portal-wlr and -hyprland **never pause**;
  every frame is copied and a grab returns the newest at once.
- `cast.rs`: SelectSources may take 120 s (Hyprland's picker asks there, not
  at Start); a session left half-open by a failed step is closed.

| check | Sway 1.11 | Hyprland 0.53.3 |
|---|---|---|
| route | generic (screen mode) | **Hyprland**: 3 windows with positions, front to back (floating zenity first), 20 ms for `cube windows` |
| `cube shot` (screencopy) | 13–26 ms, correct colours | 21–36 ms |
| `cube click` (two grabs back to back) | ✅ no portal, nothing crashes | ✅ "7" typed in gnome-calculator, pointer put back (Hyprland's `cursorpos` agrees) |
| type + key | ✅ | ✅ `+2`, Return → 9 |
| activation | n/a | ✅ `--borrow-focus`: foot focused, clicked, zenity focused again; **pointer stayed at (700, 350)** throughout, `no_warps` back to 0 |
| scale 1.6 (asked 1.5; Hyprland rounds to a divisor) | — | ✅ bounds logical (800×500 screen), click by pixel typed "7" |
| `cube setup` | screencopy ✓, input ✓, pause line ✓ once added | all ✓; pause ✓ once the printed `bind = SUPER SHIFT, P, …` is in hyprland.conf |
| pause key | (part 1) | ✅ Super+Shift+P on the VM keyboard (via VNC) resumed, then paused, `cube ambient` |
| portal forced (`CUBE_CAPTURE=portal`) | xdpw: before, **crashed on every click**; now 0 crashes, grabs 7–10 ms, fresh | xdph: before, **stale frames after the first**; now fresh, 7–9 ms |
| cost of a running portal stream (screen changing twice a second) | — | Cube 1% of a core, Hyprland 0.75% (0.1% without the stream), xdph 0 |

Findings:
1. **xdpw's crash isn't a timing problem.** With the bar hidden (nothing
   changing on screen), grabs 1.5 s apart still crashed it: the frame xdpw asks
   for before a pause only arrives with the next change on screen, and
   resuming before that kills it. Part 1's 1.5 s grabs worked because the bar
   clock ticks. So spacing or delaying grabs can't fix it; never pausing can.
2. **xdph 1.3 sends nothing after a resume** (`pw_stream_set_active` false →
   true): the first grab worked, the rest returned the first frame for 410 ms
   each. Both wlroots-family portals also send their **first** frame only
   when something on screen changes. On a still screen the first portal grab
   waits its 3 s and fails. Screencopy has neither problem.
3. **Hyprland's `follow_mouse` (default 1) gives focus to the window under the
   pointer.** After a click Cube puts the pointer back, so focus returns to
   whatever is under your pointer. In use that's the window you work in.
   Typing into a window you aren't pointing at is refused ("isn't focused"),
   as it should be.
4. **`focuswindow` moves the pointer** (`cursor:no_warps` is off by default):
   hence the batch above.
5. **GTK4 AT-SPI positions inside nested stack pages are off by the page's
   margin.** In gnome-calculator, `AXTabPanel` is right (22, 542) but
   everything under `BasicButtonPanel` is 12 px further right and down. The
   window origin from Hyprland is right; this is GTK's, and it would show on
   KDE too. Pointing by pixels (vision, OCR) is unaffected.
6. In the VM Hyprland draws a **software cursor**, so captures show the
   pointer even though Cube asks screencopy not to overlay it.
7. `/proc/PID/comm` is cut at 15 characters (`gnome-calculato`), so
   `--app gnome-calculator` only finds it through AT-SPI's name.
8. Rust 1.100 puts test binaries under `target/debug/build/<crate>/<hash>/out/`,
   no longer `target/debug/deps/`.

Not done: Sway and niri IPC routes (window positions there are still screen
mode); Hyprland's `hyprland-toplevel-export` to capture one window even when
covered (as KWin's ScreenShot2 does); `ext-image-copy-capture` in `wlcopy`
for compositors that drop wlr-screencopy; GNOME.
