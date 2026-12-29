# 90: A GUI in the TUI's place

Date: 2026-12-29. Box: macOS 27.2, screen locked. Run with the real binary, a `HOME` of its own and a fake endpoint on loopback.

## Problem
Anyone may build a GUI on `cube ambient`, but the TUI, in Cube's own process, could do more than the socket let an app do. And on macOS Cube took the app in front at its start for its terminal. Started by an app in the background, that is whatever the user works in: Cube would never capture it or act on it.

## What was built
- **What Cube is at home in.** With `--app` it is the process that started Cube. Without, on macOS, too, if Cube has no terminal (`/dev/tty`). In a terminal the app in front is still the guess.
- **On the socket** (`examples/README.md`): `rewind`, `compact`, `folder`, `entry`, `changes`, `agent_log`, `models`; `waits`, `folder`, `context` and `session.new` in `status`.
- **`request`** on any message comes back with its answer.
- **Reasoning** goes only to an app that says `"reasoning": true`. A pet has no use for it.
- **Details on request.** Whole commands and changed lines can be 64 KB for one entry, and every app gets every entry. So a `log` line only says that there are some.

Left to the app: slash commands, lists after `@`, drafts, and pasted images, which go as `@"file"`.

## Results

| | before | now |
|---|---|---|
| `--app`, screen locked, a message sent | "No desktop to work on from here", and a model call | held: "Screen locked" ✅ |
| `pause` while `models` waits 1.5 s for the endpoint | | answered at once ✅ |
| an endpoint that says the key back in its error | | the key is hidden ✅ |

## Not done
- Over the socket: the suggested next message, taking back a hidden secret, asking about commands left running at quit (macOS), and the names of the security rules and tools for a settings page.
- One socket for each user: a second Cube can't be reached by an app.

## Not tested
- The app in front not taken for the terminal: the screen was locked, so none was in front. What was seen is that Cube takes the process that started it instead.
- Windows and Linux: clippy only. A real GUI.
