# 80 · Shell access: what the sandbox costs, and what it holds

2026-12-27, on Ubuntu 26.04 (KDE Wayland, bubblewrap 0.11.1). Questions: can every command run in a sandbox that starts from nothing (SANDBOX.md) for at most 10 ms more, and does it hold against commands that try to get out? macOS and Windows weren't run: commands aren't limited there yet.

## Time

Wall time from the plan to the result as Cube has it, the record of touched files included. 200 runs each, one after the other, release build, started in this repository: `cargo test --release -p cube-core latency -- --ignored --nocapture`. "Before" is commit `e0e8bf7` with the same loop.

| Median (p90) | `true` | `git status --short` | `echo $RANDOM > FILE`, ignored by git |
|---|---|---|---|
| Before, no sandbox | 51.4 ms (52.0) | 60.9 ms (61.5) | 51.5 ms (52.0) |
| Now, everything on Allow | 12.4 ms (12.9) | 21.8 ms (22.5) | 14.0 ms (14.5) |
| Now, everything on Ask | **21.1 ms (21.7)** | **29.6 ms (30.5)** | **27.8 ms (28.5)** |
| The same, and may ask about hosts | 21.2 ms (21.8) | 29.6 ms (30.2) | 27.8 ms (28.5) |

- **The sandbox costs 8.7 ms** for `true`, 7.8 for `git status`, and 13.8 for a command that changes a file in the project, which is over the 10 ms (see Git below). About 1 ms of it is making the plan. "Before" wrote the same text each time in the last column, so git wasn't asked: it is a little low.
- **Mounts add up.** Closing the logins and certificates that some toolchains keep, by naming only the parts that programs need, first took `true` from 20.5 to 24.7 ms, with 38 mounts. Four toolchain folders that, as far as I know, hold only programs are now mounted whole, `/var/tmp` is a link to `/tmp`, and of `/sys` only six folders are there, without the kernel's own mounts in it. Mounting by descriptor cost 0.7 ms for all of them; now it is used only for what a command could swap.
- **Git, to tell edits from build output**, ran outside the sandbox in 1.6 ms, and could be held up for good by a pipe named `.gitignore`. With the command's plan it took 18 ms, and with a plan of its own (`/usr`, the repository) 6.7. Only commands that changed files in the project pay that. After a second it is stopped. In the sandbox it is PID 1 in a session of its own, so killing its process group leaves it behind: it has to be killed itself. A leftover one showed only in that `cargo test` ended with an error after all tests had passed.
- **Waiting cost more than the sandbox does.** Cube looked every 20 ms whether a command had ended, up to two times over. It now waits for the end itself (`pidfd`). That is why commands in the sandbox are faster than those without were. "Before" varies with where the end falls between two looks: another run, started in an empty folder, gave 32.3 ms for `true`.
- **Names in home cost 3 ms** when bwrap made each one: every one is a call that the record's filter hands to Cube. They are now made once, in a folder that is mounted as the root (23.4 to 20.1 ms).
- **bwrap alone** (medians, no record): 5.5 ms with the arguments of before, 7.4 with a full plan, 8.7 with 80 closed names, and 3.6 more for each overlay. So caches get overlays only when there is a network to download from.
- **The proxy costs nothing measurable** until it is used.

## A socket in another namespace

The command's network has only a loopback, and something has to answer there. Codex runs a bridge program inside. Cube makes the socket itself: `bwrap --info-fd` says which process it started and `--block-fd` holds that back; a short-lived child of Cube's, which shares its memory and descriptors, enters the user and network namespaces, opens the listener and is gone. Cube then accepts connections as on any socket of its own. A thread can't do it: Linux refuses `setns` into a user namespace to a process with several threads.

## What holds

`crates/cube-core/src/sandbox_tests.rs` runs real commands in a made-up home folder and checks from outside: 27 tests, one of them with this computer's session bus. Among what is tried: reading and writing hidden and closed folders, `systemd-run --user`, Cube's socket, a listener on this computer, a socket without a path (with `network *` too), the kernel's key store, `io_uring`, x32 calls, new user namespaces, seven ways to change `.git`, a `.git` file that names `~/.ssh`, links out of the work folder, a folder of the work folder swapped for a link, a false note about the next folder, and each need by itself with the other five still closed.

By hand: `github.com` approved and `example.com` not gave 200 and a refusal, `git ls-remote` worked, and going around the proxy found no route (`real_hosts`). In this repository with the real home folder, `git`, an offline `cargo test -p cube-dirs`, `python3`, `node` and `man` worked, and `ls ~/Documents` said "Permission denied" (`ordinary_work`).

## Not tried

- bubblewrap older than 0.11, where caches have no overlays, and Linux before 6.12, where `network *` gives up Unix sockets instead of being kept from some by Landlock. The code for both is there and hasn't run.
- 32-bit calls: no 32-bit program was at hand. The filter ends the process at the first one.
- Access by host behind a company proxy: what the result says there is tested, a real one wasn't at hand.
- A day of ordinary work with a model, counting prompts.
