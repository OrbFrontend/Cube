# 71: Which files a shell command touches

Date: 2026-12-25. Spike, then built, on Linux only. Probe: `probes/file-trace`. Code: `cube-linux` (`files.rs`), `cube-core` (`files.rs`, `tools.rs`, `agent.rs`, `ambient.rs`), `cube-frame` (`files.rs`), `cube-platform` (`contract.rs`). Machine: Ubuntu 26.04, Linux 7.0, bubblewrap 0.11.1, strace 6.19.

## Question

Cube's only file tool is `shell`, so the log has the command and not what it did. Can Cube say which files a command changed, and which it read, without slowing it or changing how it runs?

Claude Code (from its docs) knows the path when its own Read, Edit and Write run. For Bash it lists what changed in the Git repository meanwhile, best effort. I found nothing that lists what Bash read. Cube's commands write anywhere (lab 56), often outside a repository.

## Two routes

Both ran inside Cube's own `bwrap` arguments and PID 1 script, copied from `tools.rs`.

- **strace**: inside the namespace, around `bwrap`, or detached (`-D`). Its log is read afterwards.
- **notify**: a seccomp filter put on `bwrap` before it starts (`SECCOMP_RET_USER_NOTIF`). Each open for a file, rename, delete, link, mkdir and truncate waits while a thread in Cube reads the path and looks at the file, then goes on. No root, no new dependency. Because the call waits, Cube sees a file as it was before the write.

## 26 cases with known answers

Files right, and exit status, output and leftovers the same as without tracing:

| Route | Right | What it got wrong |
|---|---|---|
| strace inside | 16 | waits for background processes until the timeout; `gdb` and `strace` fail under it; temporary files listed as deleted |
| strace detached | 18 | `gdb` and `strace` fail; temporary files |
| strace around bwrap | 19 | the same |
| **notify** | **24** | the two blind spots below |

strace got credit for "wrote" where notify had to say created, changed or the same after. One of strace's misses is only the program name in bash's "Segmentation fault" line.

notify's blind spots:
- **io_uring**: opens made through it pass no filter. Setting it up is seen, but Node does that on every start, so a warning would mean nothing. Answering "not supported" makes programs fall back, and then the file is seen (`notify-noring`; its three misses are the two io_uring cases, where the output differs because it's off, and the one below).
- **Work done by another process** (`systemd-run`, by the same logic Docker or anything over D-Bus). No tracer of the command sees that.

Also checked: 8 processes at once, symlinks and `..`, odd names, a static binary, Go's signals, the timeout. Cube killed with SIGKILL while a command was opening files: nothing was left running.

## Cost

Median, one at a time.

| Command | Plain | notify | strace |
|---|---|---|---|
| `true` | 18 ms | 20 | 22 |
| `git status` here | 23 ms | 28 | 34 |
| `grep -r` over `crates/` | 21 ms | 26 | 31 |
| Python with a few imports | 72 ms | 79 | 84 |
| Clean `cargo build` of the probe | 1,194 ms | 1,268 | 1,330 |
| 200 files copied, 8 at once | 44 ms | 103 | 76 |
| 50,000 opens in a loop | 199 ms | 732 | 1,898 |

Many processes at once is notify's weak spot: one thread looks at every call.

## Noise

System folders aside, what a command touched: `git status` 17 files, `git commit` 19, `go build` 163, a clean `cargo build` 179, `grep -r` 106. Leaving out `.git`, tool caches (`~/.cache`, `~/.cargo`, `~/.nvm`, ...) and temp folders brings the first three to 6, 3 and 3. The build's 48 new files were in a target folder outside the repository; in one, Git ignores `target/`. Real reads such as the 106 need one line by folder.

Changed files came with line counts (`f +1 -1`), from a copy of files up to 1 MB taken before the write. `sed -i` works too.

## Built

- notify, with io_uring answered "not supported" inside the shell.
- Under a command in the activity log, in both modes: `changed old.txt +1 -1 · created hid · read in`. More than three are counted by folder: `created src/new.rs, 60 in target/`. Nothing touched, no line. The model isn't told.
- After the first live run (8 commands, all reads, all recorded) the line got shorter. 5 of the 8 only repeated names already in the command, and the broad searches said `50 in crates/` and no more. Now a file that was only read is left out when the command names it, the line opens to the whole list (200 of each kind), paths are seen from the folder the command ended in (lab 72), and reads of git's own config aren't shown.
- After the second live run (9 commands, one that edited code) edits got a line of their own. That one changed 3 source files, and showed them as part of 25 changed files, 22 of them in `target/`, next to 8 new ones in `/tmp`, 50 deleted and the reads. Now `edits` has what changed in the repository the command worked in (without one: in its folder), and a dim line below has the rest: other places, what git ignores, reads. `git check-ignore` tells which is which, 8 ms for 5,000 paths; in a folder that is ignored itself, everything there counts as an edit. Reads of `.gitignore` and `.gitattributes` aren't shown either.
- The audit log has the paths, edits first, 50 of each kind, how many it leaves out, and the folder the command started in.
- Changes in `.git` and in tool caches are only counted; git's hooks and config are named, since they decide what runs. Reads there, and of system folders (`/usr`, `/etc`, ...), aren't shown. A script on PATH is, when it runs: it is read. Files in `/tmp` are shown.
- It is a record, not a guard: approval stays the guard. "Read" means opened for reading.
- A command runs whether or not it can be followed; if not, the line says why. That is when `bwrap` is setuid (the filter would take that away; not tested), the kernel is older than 5.19, or Cube itself is followed this way (tested).
- At most 10,000 files read and 20,000 in all, 1 MB per file and 16 MB per command for line counts. Cube waits 2 s at most for the result once the command has ended.

The same commands in Cube, dev build, last commit against this one (Cube checks on a command every 20 ms, so small differences are lost in that):

| Command | Before | After |
|---|---|---|
| `git status` here | 53 ms | 58 |
| Python with a few imports | 83 ms | 88 |
| 200 files copied, 8 at once | 55 ms | 108 |
| 50,000 opens in a loop | 218 ms | 691 |

## Tests

- `tools::files_tests`, through the real `bwrap`: what came of each file, a script in another language, 8 processes at once, a process left in the background, io_uring off, and a command that can't be followed. CI doesn't install `bwrap`, so there they return early.
- `stop_left` (lab 63) passes with the filter on: Cube killed, nothing left running.
- Clippy for macOS, Windows and Linux on arm64 through `xcheck`.

## Not tested

- Any live run in task mode.
- arm64 beyond compiling, though releases are built for it: it has its own list of calls.
- Other distributions and kernels. 32-bit programs aren't followed at all.
- chmod, chown, and writes to a file that was already open when the command started aren't seen.
- macOS and Windows have nothing like it yet.
