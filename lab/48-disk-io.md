# 48: What Cube writes to disk

Date: 2026-12-20. Code: `cube-core` (`agent.rs`, `config.rs`), `cube-cli` (`tui.rs`), `cube-linux` (`screen.rs`, `kwin.rs`, `portal.rs`).

## What it wrote

| Writer | When | Size | Bound |
|---|---|---|---|
| Saved looks (`looks/<id>.jpg` + `.json`) | every model call, both modes | JPEG at 0.8, up to ~1456 px: ~100–250 KB; JSON: the whole conversation again, up to the 60k-char transcript budget | 50 kept, then pruned (a directory listing per look) |
| `audit.jsonl` | every batch, step, tool call, outcome | ~300 B a line; 160 KB after 515 lines here | none |
| `cube.log` | stderr while the TUI runs | small | none |
| `said.json`, `ended.json`, `config.json` | a message, a clear, a settings change | bytes to KB | one file each |
| Linux, spectacle fallback | every capture when KWin refuses ScreenShot2 | uncompressed PPM of the window (1440p: ~11 MB) | deleted after, but in `/tmp`, which is on disk on many distros |
| `--save` folder | `cube agent --save` only | a JPEG a turn | opt-in |

Saved looks wrote far more than everything else combined. Reads: weights are hashed when a model loads (Myna 4.4 MB per process, Whisper 250 MB on the first voice use). The hash pass reads them into the page cache, and ONNX's load reads them from there, so the hash costs CPU, not disk.

## Built

- Saved looks only with `CUBE_SAVE_LOOKS=1` (lab 49 made them on by default again; since 2026-12-25 they are debug mode, `CUBE_DEBUG`: on in builds from source, off in GitHub releases). Without it the conversation isn't even rendered for them. `replay_look` (lab 44) needs looks saved that way.
- `config::open_log`: `audit.jsonl` and `cube.log` move to `<stem>.1.<ext>` past 1 MB (replacing the one before), so each takes at most 2 MB. New logs are 0600. The audit log checks on every line; `cube.log` when the TUI starts.
- spectacle writes to `$XDG_RUNTIME_DIR/cube` (`portal::runtime_dir`, which KWin scripts already used): memory, and only yours.

## Not done

- A delta format for saved looks (only what's new since the last look): pruning the oldest look would break the chain for the next one. Not worth it while saving is opt-in.
- Skipping the weight hash when size and mtime match the last good check: saves CPU, not disk (see above).
