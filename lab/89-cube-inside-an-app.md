# 89: Cube inside another app

Date: 2026-12-29. Box: Ubuntu 26.04. Run with the real binary, folders of its own (`XDG_CONFIG_HOME`, `XDG_RUNTIME_DIR`), no desktop, and a fake model on loopback.

## Problem
A GUI that talks over the socket needs a Cube, and its user shouldn't have to start two programs. The GUI can carry `cube` and start it. Five things were in the way: nothing ended Cube with the GUI, `cube ambient` ended without a key, the socket had no settings or sessions, macOS grants go to the responsible process, and `cube update` would change a file inside a signed app.

The other way, the engine inside the GUI's own process, was left: the engine and the GUI toolkit both want the main thread on macOS, and a crash of one would take the other along.

## What was built
- **`cube ambient --app`** quits when stdin closes, which the system sees to however the GUI ends. A message to quit over the socket would miss a crash. It stays up without a key, and ends if another Cube has the socket. stderr is moved to the log file before quitting: the GUI that read it is gone too, and a write to a closed pipe ends Cube before it has saved.
- **One place for the settings** (`cube_host::Settings`). The TUI kept its own copy and sent that to the engine whole, so an app's change would have been undone by the next one in the TUI. Now each changes what is there, and the engine is sent the result under the same lock.
- **`settings`, `sessions`, `open`, `rename`, `delete`, `history`, `permissions`** on the socket (`examples/README.md`). Keys go in and never come out: not in answers, not in errors, and a refused line about settings isn't said back.
- **`cube update`** refuses inside `NAME.app/Contents`.

A plain `cube ambient` whose settings an app breaks (its key removed) now waits for new ones instead of ending.

## Results

| | |
|---|---|
| no model: `unavailable`; set over the socket: the engine starts | ✅ |
| say, new session, list, rename, open, history, delete | ✅ |
| endpoint without a key, then back: same process | ✅ |
| stdin and stderr closed: exit 0 in 0.06 s, saved, socket gone | ✅ |
| a second `--app` | ends, "Another Cube has the app socket" ✅ |

## Not tested
- macOS: that grants to a signed app reach the `cube` it starts. It follows from the rule in lab/README.md (the responsible process), but only a signed build shows it.
- Windows and macOS were checked with clippy only, `--app` ran on neither.
- A real GUI. The client was a script.
