# 41: Apps talk to Cube over a socket

Date: 2026-12-20. Code: `crates/cube-host/src/serve.rs`, `crates/cube-core/src/ambient.rs` (`Handle`). Protocol: `examples/README.md`; smallest client: `examples/client.py`.

## Why
A desktop pet, a voice loop or a script should see and steer Cube as the TUI does, without its own Screen Recording, Accessibility or Input Monitoring grants. macOS gives permissions to the process that launched Cube, so a pet that launched `cube` would need them all again, and again after each re-sign. Instead Cube keeps them, and apps connect to it.

## How it works
- **One socket.** `cube` and `cube ambient` listen on `cube.sock` in Cube's settings folder (Linux: `$XDG_RUNTIME_DIR/cube` when set; the settings folder is made 0700 at start either way): JSON lines both ways. The socket's folder is made 0700 before the socket is bound, and the socket 0600: anything that connects can act as you. A second Cube leaves the first's socket alone, and quitting removes only the socket this Cube made (same inode). A stale one from a killed Cube is replaced. Windows: not yet.
- **Out: what `Shared` holds.** A `status` line (state, approval, what you said, spend, wake) whenever it changes, and each new activity entry as a `log` line with its sequence number. A new client gets the status and the last 100 entries as it connects, before anything else. The server checks `Board::version` every 50 ms and builds lines only when it moved, as the TUI, the voice and `cube ambient`'s printer do; the engine doesn't know who is watching. Each client has its own writer and a queue of 256 lines: one that stops reading is dropped, never holding up the rest. `status` and the `welcome` that answers `hello` carry `protocol` (1).
- **In: the TUI's commands.** `say`, `reply`, `answer`, `pause`, `resume`, `forget`, and `hello` (`name`, `shows`, and `pid` when the windows belong to another process). A `reply` with no question open is refused, as an answer to an approval that isn't open is. These rules live in `ambient::Handle`, which the TUI, `cube ambient`'s stdin and the voice use too.
- **Approvals have ids.** `Cmd::Answer(id, key)`. An answer to an approval that has closed is dropped by the engine. The server also refuses an answer to an approval that isn't open yet (one queued during a model call would otherwise approve the next one) and a key the approval doesn't offer (`"stop"` read as `s` would allow shell for the session).
- **A connected app is Cube's own** from the moment it connects: Cube asks the socket for the process at the other end (`LOCAL_PEERPID` on macOS, `SO_PEERCRED` on Linux), so a pet that never says `hello` is covered too. Its pid joins the terminal's: pointer actions on it are refused, Cube holds while it has focus ("An app connected to Cube has focus"), and on macOS display captures leave it out. Linux and Windows can't leave a window out of a display capture.
- **Notifications** skip what a connected app `shows` (`reply`, `question`, `approval`), and still go out for the rest. Only Cube's terminal in front counts as "in view" for the others.
- With stdin closed (`cube ambient </dev/null`), a question waits for an answer while an app is connected, instead of expiring at once.
- An approval's two minutes now run out even while other commands keep arriving.
- With no app connected, the server reads nothing: Cube runs for hours.
- On Linux and Windows the screen-mode prompt names apps connected to Cube among its own windows, next to the terminal.

## Tests
| Test | Result |
|---|---|
| Unit: stale answer dropped and not kept; connected apps' pids and notices; `hello` replaces itself (name too, pid back to the socket's); answers checked against the open approval and its keys; a reply needs an open question; status carries the approval; the socket names this process | ✅ 6 new, 149 in all |
| Live headless (scratch HOME, model endpoint a dead local port): connect, hello, say, pause, resume, bad lines | Snapshot then live status and log; "paused (probe)"; an error for each bad line; folder 0700, socket 0600 ✅ |
| Live: stale socket from a killed Cube; a second Cube while one runs | Replaced; "Another Cube has the app socket" ✅ |
| `xcheck.sh x86_64-pc-windows-msvc clippy` | Clean ✅. Linux: `xcheck.sh` can't build there now (`cube-ocr`'s aws-lc-rs needs a Linux C toolchain) |
| Codex (gpt-6.3-astra) review of the diff | 9 findings, all fixed above; the Linux capture one corrected the README |

## Not tested yet
- An approval answered from an app while the TUI shows it (the screen was locked).
- A pet window: focus hold, hiding from captures, notifications skipped.
