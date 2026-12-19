# 14 · Always-on mode ran the box hot (Linux)

2026-12-17 · Ubuntu 26.04, KDE Plasma 6.6 Wayland, 16 threads · debug build (`cargo run`)

The user reported fans and heat while `cube` watched. Cause: the ambient loop
kept the macOS capture pace (every 0.7 s), and on Linux each capture started
`spectacle`.

## What was measured

| what | cost |
|---|---|
| `spectacle -b -n -a -e -S -o x.ppm` (the fallback, since KWin refuses ScreenShot2 without a grant) | 0.41 s wall, **1.5–1.6 s CPU**, 180 MB RSS, a full Qt app start (it even loads Tesseract) |
| capture + scale + JPEG in Cube, unoptimized debug build | ~0.16 s CPU a frame |
| same with `opt-level = 2` for deps and `cube-linux` | ~0.03 s CPU a frame |
| old loop simulated (`cube shot`, 0.7 s pause), 15 s | 12 shots, **20.7 s CPU ≈ 1.4 cores**, KWin +4% |
| KWin window list (`kwin::eval` script round trip) | ~1.5–10 ms KWin CPU each |
| new loop, held (terminal in front), 30 s | Cube 0.05 s CPU; KWin 1.00 s vs 0.88 s baseline (+0.4%) |

The model was not involved: always-on calls OpenRouter; the local `llama-server`
on the box is another project.

## Changes

1. **Capture only when a look could follow** (`ambient.rs::tick`). A look needs
   `min_look_secs` since the last one and you quiet (or a busy look due). Before
   that, Cube doesn't capture at all.
2. **Small frames to watch, a full frame to look.** Change detection compares
   720 px captures; the 1440 px frame (and its JPEG) is taken only when a look
   is due. Same platform API, so macOS gets it too.
3. **Back off while nothing changes:** 0.7 s → ×1.5 → 3 s; back to 0.7 s after
   your input or a change. And never capture more than 1/12 of the time: a
   0.45 s spectacle shot means at most one every ~5.5 s.
4. **Cheap checks (lock, password field, front window, budget) at most every 0.3 s**
   instead of every 0.1 s.
5. **`[profile.dev.package]` opt-level 2** for dependencies, `cube-linux` and
   `cube-mac`: `cargo run` is how Cube runs here.
6. **KWin's screenshot grant from the app.** `cube grant-capture [--force]`
   writes `~/.local/share/applications/cube.desktop` with
   `Exec=<this binary>` and `X-KDE-DBUS-Restricted-Interfaces=org.kde.KWin.ScreenShot2`,
   runs `kbuildsycoca6`, then asks KWin for a capture to confirm. Cube never
   runs it itself; it prints the exact command (with this binary's path) where
   you'll see it: the TUI log at start, Settings › Permissions, `cube setup`,
   and `cube.log` when KWin refuses. A refusal is retried every 60 s, so a
   running Cube switches to KWin without a restart.
   - KWin matches the D-Bus caller's `/proc/PID/exe` against desktop files'
     `Exec=` (KService), so starting Cube *through* the desktop file shouldn't
     be needed, contrary to what lab 13 assumed. **Confirmed** (below): `cube shot`
     run from a plain shell is allowed once the file exists.
   - The file is per binary path: a release build needs its own run (the file
     says so). It refuses to overwrite a `cube.desktop` it didn't write unless `--force`.

Expected result while watching a static window: with spectacle, ~0.3 cores at
worst (down from 1.4); with the grant, a few percent.

## After `cube grant-capture` (run by the user, same day)

| capture | wall | CPU |
|---|---|---|
| Konsole 1423×747, in front | 34–37 ms | Cube 0.02 s (whole `cube shot` process) |
| Firefox 1859×1035 → 1440×802, **covered** by Konsole | 63 ms | Cube 0.04 s; KWin ~20 ms (390 ms for 20) |

No spectacle process; the covered window's capture is the real page, not black.
At the loop's pace (0.7 s while changing, 3 s when still): ~2–8% of a core.

## Checks

- `cargo build`, `cargo clippy` clean; `cargo test` passes (new: `Exec=` quoting round trip).
- macOS: `cargo check --target aarch64-apple-darwin --workspace --all-targets`
  with `cube-llm` stubbed, in a scratch copy: passes.
- `cube ambient` with `CUBE_LLM_URL` pointed at a closed port (nothing sent): starts,
  shows the grant command, holds in the terminal.

## Open

- Watch `top` during a long always-on session with the grant.
- Continuous capture over PipeWire would make watching nearly free; not needed if 6 lands.
