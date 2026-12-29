# 88: YOLO mode, commands in no sandbox

Date: 2026-12-29. Box: Ubuntu 26.04 (KDE Wayland, sudo-rs 0.2.13). sudo was tried in throwaway containers (Ubuntu 26.04, Debian trixie), as a user with a password and as one without.

## Problem
Sometimes a command has to do what the user can do in the terminal, such as look into a device in `/dev` or run `sudo`. With everything on Allow, commands on Linux still ran in bwrap, only to keep their processes together, and with the record of touched files (lab 71):

- `--dev /dev` is a `/dev` of bwrap's own, with a dozen entries.
- The record's seccomp filter takes `no_new_privs`, and with that sudo refuses: "The "no new privileges" flag is set".

On a Mac they run under `sandbox-exec`, only to be marked as Cube's (lab 63). Programs that are setuid don't start there: `sudo` gives "operation not permitted".

## What sudo does without a terminal

| | sudo 1.9.16 | sudo-rs 0.2.13 |
|---|---|---|
| no password needed | works | works |
| password needed | "a terminal is required" | "A terminal is required to authenticate" |
| `SUDO_ASKPASS` and `DISPLAY` set | asks with it | the same error |
| `SUDO_ASKPASS` and only `WAYLAND_DISPLAY` | "a terminal is required" | the same error |
| `sudo -A` | asks with it, once per shell | asks with it, once per shell |
| `sudo -S` | reads stdin | reads stdin |

So the model has to write `-A`. Cube passes `SUDO_ASKPASS`: the user's own, else `SSH_ASKPASS`, else `ssh-askpass` or `ksshaskpass` from PATH. ksshaskpass doesn't know sudo-rs's prompt, says so on stderr, and takes a password all the same, shown as dots. sudo keeps its ticket by terminal, or by parent process where there is none, so each command asks again.

Giving commands the terminal Cube runs in would let them use a ticket the user already has. But sudo would then write its prompt over the TUI and read the keys meant for it.

## Stopping one
A user may signal their `sudo`, but not what it runs. SIGKILL to the process group, as `stop` did it, ends sudo and leaves its child running as root (`sudo sleep`: 1 left). SIGTERM is passed on, by both sudos (0 left).

## Built
- `yolo` in the settings, **YOLO mode** under Safety. It puts every level on Allow and asks nothing, except for the user's hidden secrets.
- On Linux and macOS the command is a child of Cube's in a session of its own (`Ready::unboxed`): no bwrap, no `sandbox-exec`, no record of touched files.
- Its process group stands in for the PID namespace. Stopping sends SIGTERM, then SIGKILL after 2 s. A shell around the command does the same when Cube is gone, however it went: it reads a socket whose other end is Cube's.
- If processes are left that Cube may not signal, the model is told their group.

## On a Mac
macOS 27.2.1, sudo 1.9.17p2, the same day. The tests pass. When Cube is killed, a command deaf to SIGTERM is gone after 2 s. Without a sandbox `sudo` starts, and without a terminal or askpass it says so instead of waiting.

`sudo -A` needs no `DISPLAY` there, and it is normally not set. Cube looked for an askpass program only with one, so the model wasn't told of `-A` even with `SUDO_ASKPASS` set. Now it looks on a Mac either way. macOS comes with no such program.

## Open
- A process that detaches itself (`setsid`) outlives its command and Cube, as in a terminal.
- Windows was only compiled.
- On the Mac no command ran as root: sudo wants a password there.
- Not tried live with a model.
