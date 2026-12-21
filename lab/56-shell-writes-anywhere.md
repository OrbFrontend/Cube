# 56: Shell commands write anywhere

Date: 2026-12-21. Spike on Windows, then built on all three OSes. Code: `cube-windows` (`sandbox.rs` → `shell.rs`, `session.rs`), `cube-core` (`tools.rs`, `os.rs`), `cube-host` (`sock.rs`, `serve.rs`), `cube-platform` (`contract.rs`), `cube-cli` (`main.rs`).

## Question

A model complained that the shell tool couldn't write where it needed to. Writes stopped at the work dir (`config/work/<ts>` in always-on mode) plus temp. On Windows the AppContainer (lab 20) was narrower: it couldn't even list the user's home. Approval already guards every command (once, for the session, or Approval Off). What breaks if the shell runs as the user?

## Spike (Windows 10 LTSC 19044, Windows PowerShell 5.1)

A throwaway test ran the same commands through `sandbox::run`, then through the new `shell::run`, in a work dir under `%TEMP%`. Paths are shown with `~` for the home folder.

| Command | AppContainer | Plain process in a job |
|---|---|---|
| `'ok'` | exit 0, 694 ms (first call), then ~350–450 ms each | exit 0, ~145–200 ms each |
| `(Get-Location).Path` | `Work:\` (the drive lab 22 added) | the work dir |
| `$env:TEMP` | `~\AppData\Local\Packages\cube.shell\AC\Temp` (not the `.tmp` Cube set) | `~\AppData\Local\Temp` |
| Make a folder and a file in `~` | Access to the path 'C:\Users' is denied | written |
| Write a sibling of the work dir in `%TEMP%` | Access to `…\AppData\Local\Temp` is denied | written |
| List `~` | Access is denied | 39 entries |
| List the Desktop | 1 entry (the container's own view) | 18 entries |
| `Start-Process` a hidden `ping -n 37` | n/a | running during the command, gone after it: the job still ends the tree |
| Open Cube's named pipe | refused (`UnauthorizedAccessException`, lab 45) | **connected** |

## What changes

- **Windows**: no AppContainer, no write grant, no `Work:` drive, no TEMP override. PowerShell runs as the user, in the work dir, in a kill-on-close job, with the same `-EncodedCommand` line and CLIXML stderr handling. The module is `shell` now (`platform::shell::run`, which loses its `allow_net` argument).
- **Network on Windows is always on.** Only an AppContainer (or a firewall rule, which needs an administrator) keeps one process off the network. The tool description tells the model "Network access enabled." on Windows whatever `--net` says; `--net`'s help says so too.
- **macOS**: the `sandbox-exec` profile is `(allow default)` plus the network denial unless `--net`. No `file-write*` rules.
- **Linux**: `bwrap --bind / /` instead of `--ro-bind`, and no private `/tmp` (a file written there would have vanished with the command). Still its own network (unless `--net`), its own PIDs, a new session.
- **The shell can reach the socket.** Anything that connects can answer approvals, `s` included. Lab 45 kept the shell out of the pipe on Windows only; macOS and Linux had no such test. A command that can write Cube's settings (Approval Off) gets nothing more from the socket, so the Windows test is gone. Approving each command is the guard: an approved command can do anything the user can.
- Wording: the tool description ("Run a … command. It starts in the working directory and can read and write the user's files anywhere."), Code help in Settings, `--code`, `cube setup` ("Shell commands · Windows PowerShell"), README.

## Tests

- Windows: `runs_in_the_work_dir_and_writes_anywhere` (PowerShell and `cmd /c cd` start in the work dir; a write in `%TEMP%` outside it lands), `a_halt_stops_the_command`, the CLIXML and encoding tests.
- macOS and Linux: `writes_anywhere` writes a file in `$HOME` and in the real temp dir from inside the shell, then removes both. Linux keeps the no-network check (`starts_in_the_work_dir_without_network`). Neither was run here: clippy through `xcheck` only.

## Left

- Run `writes_anywhere` on a Mac and a Linux box with bwrap (CI will).
- Apps the shell starts are in the job (Windows), the PID namespace (Linux) or the process group (macOS, except via `open`), so they close when the command ends. `open_app` is the route for apps; unchanged here.
- A live task where the model writes outside the work dir, on each OS.
