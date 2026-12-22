# 63: What commands leave running when Cube ends

Date: 2026-12-22. Measured on macOS and in a Debian container with bubblewrap 0.12. Code: `cube-mac` (`left.rs`), `cube-core` (`tools.rs`), `cube-cli` (`main.rs`, `tui.rs`), `cube-platform` (`contract.rs`).

## What survived

Lab 62 said that stopping Cube stops everything it started. On macOS it didn't.

| | macOS | Linux | Windows (from the code) |
|---|---|---|---|
| Cube quits while a command runs | stopped | stopped | stopped |
| Cube gets SIGTERM, SIGHUP or SIGKILL while a command runs | **kept running** | stopped by `--die-with-parent`, which Ubuntu's AppArmor profile for bwrap clears | stopped: the job closes with Cube |
| A process that detached itself, after its command ended | **kept running**, after Cube too | stopped with the PID namespace | stopped with the job |

## Telling whose a process is (macOS)

- **An environment variable** is inherited, but `ps -E` doesn't show it for system programs (`/bin/sleep`), and an app started with `open` inherits it too: cleaning up would have ended the user's own apps.
- **The sandbox** works. Commands already run under `sandbox-exec`; every descendant is in it and can't leave. Each Cube's profile now denies one Mach service name of its own, and `sandbox_check` asks each process about that name and a second one the profile allows (an app with a sandbox of its own is denied both). It found a detached `sleep` and a detached Python, and not an app started with `open`, nor another Cube's. 970 processes take about 10 ms. `sandbox_check` is undocumented, like the `sandbox-exec` profiles it goes with.

## What changed

- **Quitting asks.** Ctrl+C with something left running lists it: `s` stops it and quits, `l` leaves it and quits, Esc goes back, Ctrl+C again stops it. `cube agent` asks when the task ends. With nothing left, nothing is asked.
- **Any other end stops it** (macOS). With its first command Cube starts a shell that waits on a pipe. When Cube is gone the pipe closes, and the shell runs `cube stop_left`: SIGTERM, then SIGKILL after 2 s. The shell ignores SIGTERM and isn't called `cube`, so `killall cube` doesn't take it along.
- **Linux**: the namespace's PID 1 starts a lifeline that reads a socket to Cube and ends everyone when it closes.
- **Windows**: nothing to do.

A detached process still outlives its command on macOS, as before.

## Tests

- `stop_left` starts itself as Cube and ends it with SIGKILL, with SIGTERM, and by quitting after "leave them". The detached process ignores SIGTERM.
- Linux: the same test passes without `--die-with-parent`, with bash and with sh, and fails without the lifeline as well.
- `cube stop_left` by hand, on a process marked by hand: another Cube's token leaves it alone, its own stops it.
- Not run: Windows, an Ubuntu machine with the AppArmor profile, and the question at the end of a live `cube agent` task.
