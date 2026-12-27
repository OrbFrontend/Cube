# 82 · Shell access on Windows

2026-12-27, on Windows 10 21H2 (19044, x64, not as administrator). Question: how much of the plan that bubblewrap and `sandbox-exec` carry out ([lab 80](80-shell-access.md), [lab 81](81-shell-access-macos.md), SANDBOX.md) can Windows hold commands to without an administrator, and does PowerShell 5.1 still work, which the AppContainer broke (labs 22 and 56)?

## Which token

`CreateRestrictedToken` makes Windows check each access twice: as you, and for a list of SIDs. An access needs both.

- **`WRITE_RESTRICTED`, as planned, isn't enough.** The second check is then for writing only, and Windows doesn't count `DELETE` as writing. A command could delete, move away or replace any file of yours.
- **Without that flag, all access is checked twice**, deleting and reading included. So reading is limited as well, which the plan had ruled out without an administrator. It takes more entries: programs, toolchains and the folders on the way to them have to be opened.
- `WRITE_RESTRICTED` is left for when you allow reading everything. The setting says that commands can then delete.

The list has a SID for each folder the plan opens, one for the command itself, the logon session's, and Everyone, Users and RESTRICTED. The last three are why what every user may read stays open.

## What gets around it

Each tried with a harmless marker file, and with an unlimited command as the control.

| A command asks | Control | Sandbox |
|---|---|---|
| Explorer's folder window (`ShellWindows`) to start a program | started | **started**, until `INTERACTIVE` was made deny-only; then refused |
| `explorer.exe FILE` | started | nothing |
| WMI, `Win32_Process.Create` | started | access denied |
| WSL | started | access denied |
| Task scheduler | not tried | refused |

COM looks for `INTERACTIVE` before it lets a caller use a running server. The network, and any program that takes orders through a local port, stay within reach.

## Time

Release build, 15 runs each, stand-in home with real toolchains.

| Median (p90) | nothing | `git status --short` | `Set-Content` |
|---|---|---|---|
| Everything on Allow | 177 ms (179) | 197 ms (197) | 201 ms (203) |
| Everything on Ask | **221 ms (226)** | **235 ms (243)** | **246 ms (253)** |

- **45 ms per command**, 2 of them for the plan. It was 200 at first.
- **PowerShell's list of modules** made the difference. It keeps in your profile which module has which cmdlet. A command that can't read that looks through all modules at the first cmdlet that is in one: 0.2 s, each time, as PowerShell writes the list only after some seconds. Now the private folder has a copy.
- Cube's own `Get-Location` at the end of each command loaded a module for nothing: 20 ms, without the sandbox too. It asks PowerShell directly now.
- The first command opens the folders: 0.2 s more here. 52,550 files took 3 to 5 s once, and 0.23 s when it was done already.

## What programs need

- **A temporary folder that can be written.** Without one PowerShell 5.1 starts in Constrained Language Mode, where little works.
- **The names in each folder on the way.** `cd` lists them. They have an entry of their own that isn't passed on.
- Work: cargo builds and tests, git (https too), npm, Node, Python with pip and venv, Java, `Add-Type`.
- Fail: Windows' own TLS with `SEC_E_NO_CREDENTIALS` (`curl.exe`, `Invoke-WebRequest`, cargo's downloads); no SID in the list changed that. Named pipes, which Windows lets others only read unless a program says otherwise (Node's piped child processes, Python's `multiprocessing`). `Start-Job`, WMI, WSL, Docker, the clipboard. Git Bash, while another MSYS program runs outside.

## The entries

They stay in the permissions of your folders, so what matters is that they can go. Adding and removing them left the other entries of 189 paths as they were. New ones stay out of files that don't inherit, such as ssh keys, and links aren't followed.

A test run of this work did what it shouldn't: older tests ran commands with the real home, and so put entries on a real profile. They were removed with `cube permissions --remove`. `access.rs` now panics if a test would do that.

## Also found

The loopback tests of `cube-core` crashed now and then, in 3 of 54 runs of the code before this work: a notification used COM from a thread that hadn't started it, and Windows took COM away when the thread that had ended. Cube now keeps it (`notify` in `cube-windows/src/session.rs`): 0 crashes in 72 runs.

## Not tried

Windows 11, a domain account, an elevated Cube, a profile with OneDrive folders, network drives. The day of ordinary work that SANDBOX.md asks for.
