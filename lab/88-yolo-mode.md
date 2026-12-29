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

## On Windows
Windows 10 21H2 (19044, x64, not as administrator), the same day. The real `cube ambient` ran against a scripted model on loopback, with settings of its own and all of Shell access on Block. Nothing was asked.

There was nothing to build: without a plan a command never had a restricted token there, only the job that ends its processes. So YOLO mode is the same as everything on Allow.

| | YOLO mode |
|---|---|
| Groups, environment, language mode | as in a terminal |
| `Start-Job`, WMI, `curl.exe` and `Invoke-WebRequest` over HTTPS, the clipboard, Git Bash (all but the last always fail in the sandbox, lab 82) | work |
| `HKLM`, `\\.\PhysicalDrive0` | refused, as in a terminal |
| `Start-Process -Verb RunAs` | Windows asks, and it runs as administrator. It is in the job all the same: Cube ended it with its command, 40 s early |
| What a command leaves running, at its end, at the timeout, and with Cube killed | gone |
| `Read-Host` | fails at once |
| `set /p`, `pause` | **wait for the timeout**: the command has a console, only a hidden one (open since lab 62) |

Found and fixed: only on Linux and macOS did the model hear that background processes were stopped. Now it does on Windows, in the sandbox too. The console of a command (`conhost.exe`) is in its job and can outlive it for a moment (2 of 15 times), so it doesn't count.

**Microsoft Defender ended Cube**, as `Behavior:Win32/PFAppMultiStepRem.A`, severe. It ends the process and leaves the file. Each row is Cubes of their own, one at a time but for the first find:

| Commands | Ended |
|---|---|
| `curl.exe` and `Invoke-WebRequest` to example.com in one command | 1 of 1, in about a second |
| The same, before or after others | 5 of 5 |
| Only one of the two, or none | 0 of 20 |

This was an unsigned debug build in a temporary folder. The command lines are what Cube always uses (`-EncodedCommand`, no window), so it isn't about YOLO mode as such, but in the sandbox these downloads fail.

## Open
- A process that detaches itself (`setsid`) outlives its command and Cube, as in a terminal.
- Whether Defender does that to a release build, installed or signed. If so, it is for Microsoft to be told of (their form for false detections), not for Cube to hide what it does.
- The model isn't told of `-Verb RunAs` on Windows, as it is of `sudo -A` elsewhere.
- On the Mac no command ran as root: sudo wants a password there.
- Not tried live with a model.
