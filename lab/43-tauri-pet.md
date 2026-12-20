# 43: A Tauri pet window on Linux

Date: 2026-12-20. Box: Ubuntu 26.04, KDE Plasma (KWin) on Wayland, one 1920×1080 display at scale 1. Probe: `lab/probes/pet-tauri` (Tauri 2.13.1, gtk 0.19, WebKitGTK 2.52). KWin's own view comes from `kwin-dump.sh`, which loads a KWin script once and reads its output from the journal.

## Why
Lab 41 gave apps a socket. A pet is the first real app for it, and `examples/README.md` asks three things of one: it never takes focus when it shows or animates, it stays above other windows, and it lets clicks through while Cube is `acting`. A Wayland client controls none of these itself, so this spike checks what Tauri can do here before any pet code is written.

## Build
- Building needs the `-dev` packages (`libwebkit2gtk-4.1-dev`, `librsvg2-dev`, `libxdo-dev`, `libssl-dev`, `libayatana-appindicator3-dev`). The finished binary loads WebKitGTK at runtime. Plasma doesn't pull it in, so a KDE user needs `libwebkit2gtk-4.1-0`, which a .deb declares as a dependency and an AppImage bundles.
- No Node is needed: `frontendDist` is a plain folder, and `cargo build` is the whole build.
- Tauri 2.13 needs **gtk 0.19**. Asking for gtk 0.18 makes Cargo fall back to tauri 2.11.6, and that release doesn't compile (`Error::UnexpectedMenuKind` missing).

## Native Wayland: none of it works
`transparent`, `decorations(false)`, `always_on_top`, `skip_taskbar`, `focused(false)`, `set_position`. KWin's answer:

| Asked | Got |
|---|---|
| keep above | `keepAbove: false`, normal layer |
| skip taskbar | `skipTaskbar: false` |
| position bottom-right (1700,820) | placed by KWin at 860,418; Tauri reports 0,0 |
| don't focus | **active**; Konsole lost focus |

This matches the protocol: xdg-shell has no position, no keep-above and no "don't activate". Doing it natively needs wlr-layer-shell (`gtk-layer-shell`). KWin, Hyprland and Sway support that; GNOME doesn't. It also isn't installed here (`libgtk-layer-shell-dev` 0.10 is in the archive).

## XWayland (`GDK_BACKEND=x11`): works
Same window, same calls:

| Asked | Got |
|---|---|
| keep above | `keepAbove: true`, layer 3 (`_NET_WM_STATE_ABOVE`) |
| skip taskbar / pager | yes |
| position | 1700,820 exactly; Tauri reads it back |
| don't focus (`focused(false)`, `focusable(false)`) | **still activated**: `WM_HINTS input: False`, yet KWin made it active and Konsole lost focus. Tao sets no `_NET_WM_USER_TIME` |

Not taking focus needs GTK settings made before the window first shows: build with `visible(false)`, call `gtk_window()`, set `focus_on_map(false)` and `accept_focus(false)`, set the type hint, then `show()`.

| Type hint (with focus-on-map off) | Activated | Other |
|---|---|---|
| normal | no | `_NET_WM_STATE_DEMANDS_ATTENTION` set |
| utility | **yes**: GTK sets a real user time for it | |
| dock | no | none: layer 3, sticky |
| notification | no | layer 4, above other keep-above windows |
| tooltip | no | demands attention |

**Dock is the clean one.** Notification works too, but it sits above full-screen windows.

- The window's pid in KWin is the probe's own pid, the process that will hold the socket. So the `SO_PEERCRED` pid from lab 41 is the pid KWin reports for the window, and Cube's own-window rules apply as they are.
- It has a 32-bit ARGB visual, so it is transparent.
- **Size floor 200×200.** An inner size of 120 or 160 still gives 200×200; 260 gives 260. Without an input shape, the transparent margin eats clicks. `gdk::Window::input_shape_combine_region` on realize limits clicks to the sprite, and runs without error. Tao's `set_ignore_cursor_events(false)` resets the input shape to the whole window, so the pet should manage the shape itself rather than mix the two.

## Hand test (`manual.sh`, the user's clicks on KWin)
- Clicks on the body arrive with the pet a dock that never takes focus ✅. With click-through on, clicks pass through the body ✅.
- The corner check didn't hold up: after the first switch, Tao's `set_ignore_cursor_events(false)` reset the shape to the whole window (as noted above), so a click at 123,107 reached the page. The built pet never mixes the two.
- GTK's `focused` events followed the click-through switches, not the clicks: that is GTK's pointer focus, not KWin activating the window.

## Built: `pet/`
Later replaced by `examples/pet` ([lab 45](45-pet-stub.md), [lab 46](46-pet-on-kde.md)); `pet/` was never committed.

A stub to build on: a Rust shell for what's hard and has to hold for Cube, and a web page anyone can restyle. `pet/README.md` is the contract.

- **Shell** (`pet/src`): `window.rs` holds the lab's Linux recipe (XWayland unless `GDK_BACKEND` is set; dock hint, focus-on-map and accept-focus off before the first show) and the input shape from the page's rectangles, applied on the main thread. While a status says `acting`, the shell empties the input shape itself, whatever the page asked for. `link.rs` connects before the window opens, reconnects with a backoff (0.5 to 5 s), sends `hello {name: "Pet", shows: [reply, question, approval]}`, marks the 100 log entries Cube replays before `welcome` as `backlog`, and hangs up on a protocol it doesn't know. Only connecting differs by OS. `place.rs` puts the pet in the window corner nearest the screen's edge, so the bubble has room; dragging follows the cursor, and the spot is saved to `pet.json`. The typing box (`ask.html`) is a normal window that takes focus, opened by a click.
- **Page API** (`pet/ui/cube.js`): `on(status|log|error|link|corner)`, the protocol's messages, `clickable(...els)` (checked every 150 ms, sent only when it changes), `draggable`, `ask`, `quit`.
- **Default look** (`look.css`, `look.js`): a CSS cube with a pose per state, a bubble (replies, errors, approvals with their choices, questions with Answer/Speak/Dismiss), and a right-click menu (talk, speak, pause/resume, stop talking, forget, quit). A refused `listen` offers the 250 MB download, chosen by which line failed, not by the error's words.
- Outside the Cargo workspace: CI and `cargo clippy --workspace` don't need WebKitGTK. AGENTS.md lists its own clippy and test lines.
- Cube's KWin window list keeps only normal windows and dialogs, so it doesn't see the dock-type pet. That's consistent: while Cube acts, clicks pass through the pet to the app below, as Cube assumes. The typing box is a normal window with the pet's pid, so Cube holds while you type in it.

## Tests
| Test | Result |
|---|---|
| Unit: corners, clamping, second screen; protocol check | ✅ 5 |
| `cargo clippy -D warnings`: Linux; Windows (from Linux, with a stand-in `llvm-rc`, since only checking) | Clean ✅. macOS can't be checked here (objc2's C helper needs clang) |
| KWin live: pet window | Dock, `keepAbove`, layer 3, bottom-right at 1528,704, **not active**: Konsole kept focus ✅ |
| Xvfb (`:77`, own runtime dir) with a scripted fake Cube: input shape | Pet and bubble only; **empty while acting**; back after ✅ |
| Same: approval click, Answer → typing box (takes focus) → Enter, Esc closes, right-click menu, pause/resume, speak → download offer, say → reply bubble | All sent as the protocol says ✅ |
| Same: backlog reply on connect | Not shown ✅. A question isn't shown twice (it is also logged as a reply) ✅ |
| Same: drag to the top-left | Moved, corner flipped, `pet.json` saved ✅ |
| Same: start before Cube, Cube restarts | Grey, then connects; reconnects after the restart ✅ |

## Not tested yet
- With a real Cube (only the scripted one, which follows `examples/README.md`).
- On KWin by hand: the typing box taking focus from a real click (focus-stealing prevention), dragging a dock window, the input shape passing clicks to the app below.
- Fractional scaling: XWayland windows are blurry at 125%/150% unless KWin's "apply scaling themselves" is on. This display is at 100%.
- GNOME, Hyprland, Sway (all should go through XWayland the same way). macOS: plain Tauri window for now. Windows: no Cube socket yet.
- Layer-shell as a native Wayland upgrade (`libgtk-layer-shell-dev` 0.10 is in the archive).
