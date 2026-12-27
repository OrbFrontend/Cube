# Shell privileges

**Built on Linux and macOS on 2026-12-27** (steps 1 to 3 below; measurements in [lab 80](lab/80-shell-access.md) for Linux and [lab 81](lab/81-shell-access-macos.md) for macOS). Windows doesn't limit commands yet: it says so in Settings and asks about each command, as before. Where the build differs from the design, the text below was changed, and [What changed while building](#what-changed-while-building) lists it.

Design, 2026-12-27, with your decisions of the same day in it. Reference: [openai/codex](https://github.com/openai/codex) `2c3aa99`, read but not run. Measured on Ubuntu 26.04 (KDE Wayland, bubblewrap 0.11.1), and later on macOS 27.2; nothing was run on Windows.

## Summary

Today a shell command can do anything you can, and approval is the only guard. This design contains every command, and gives each privilege a setting of its own: **Block**, **Ask** or **Allow**.

- With everything on Ask (the default), a command can read and change the work folder, use your installed programs and write temporary files, and it runs without asking. For anything more, the model names what it needs, and you approve exactly that.
- An approval opens one thing, once. Or you choose **Don't ask again this session**, which opens everything that is on Ask, everywhere, until the session ends.
- With everything on Allow, commands run as they do today.
- Linux can enforce all six privileges with `bwrap`, which Cube already requires. macOS can with `sandbox-exec`, with the differences [below](#macos-sandbox-exec). Windows can limit writes without an administrator, but not reads or the network.

**This covers commands, not the `computer` tool.** A model that may click and type can open a terminal and type there, outside any sandbox. See [What this doesn't stop](#what-this-doesnt-stop).

## Where we are

`Ready::sandbox_args` (`cube-core/src/tools.rs`) runs `bwrap --bind / /`: its own PIDs and session, but your files, network and sockets. macOS uses a profile that allows everything and only marks the process. Windows has a job object. We had limits and took them out in lab 56, because a model asked to write elsewhere had no way to. So a sandbox needs a way to ask, or it will be turned off again.

What a command could do, with today's arguments and with the prototype's:

| From a command | Today | Prototype |
|---|---|---|
| List `~/.ssh` | yes | no: not there |
| Write in home | yes | yes, but to a private home |
| Connect to a server | yes | no |
| Reach the session bus | yes | no |
| `systemd-run --user true` | **yes** | no |
| See the Wayland socket and Cube's own socket | yes | no |
| See the Docker socket; connect to X11's abstract socket | not tried | no |
| Commit | not tried | only with `git` approved |
| `sudo` | not tried | no (`no_new_privs`) |

Two of these matter most:

- **`systemd-run --user` starts a process outside the sandbox.** It is outside the PID namespace too, so it isn't tied to Cube's lifetime. While the session bus is reachable, no other limit holds.
- **Cube's socket answers approvals** (`examples/README.md`). A command that reaches it could approve the next one.

Commands also inherit Cube's whole environment, tokens and `SSH_AUTH_SOCK` included, and can read the API keys in `config.json`.

## The six privileges

| Setting | Always allowed | What the setting governs |
|---|---|---|
| **Change files** | The work folder, `/tmp`, the session's work dir | Writing anywhere else |
| **Change Git data** | Reading it: `status`, `log`, `diff` | Writing the `.git` of the work folder: commit, checkout, fetch |
| **Read personal files** | The work folder, system folders, installed programs | Everything else in home, other disks |
| **Network** | Its own loopback, within one command | Every other connection |
| **Desktop and services** | Nothing | D-Bus, display, audio, SSH and GPG agents, Docker, systemd |
| **Environment variables** | A short fixed list | Any other variable, by name |

Levels:

- **Block**: refused. The model is told it is off and isn't offered it.
- **Ask**: refused unless the command asks for it and you agree.
- **Allow**: open for every command.

### They aren't independent

The settings screen has to say this next to the choice that causes it:

| Choice | What it undoes |
|---|---|
| Desktop and services: Allow | Everything, at once (`systemd-run`, Docker) |
| Change files: Allow | Everything, later: a command can edit `~/.bashrc` or an autostart entry |
| Change Git data: Allow | Everything, the next time you run Git: a command can plant a hook or a config entry |
| Read personal files and Network: both Allow | Privacy: whatever can be read can be sent |

### Always closed

Unless all six are on Allow, no setting or approval short of `everything` (below) opens these:

- Cube's settings folder, except this session's work dir: settings, keys, sessions, audit log.
- Cube's socket.
- Variables that hold Cube's own model keys.
- Writing Cube's executable.

## How a command asks

`shell` gets two optional arguments:

```json
{
  "command": "cargo add serde_yaml -p cube-core",
  "needs": ["network index.crates.io", "network static.crates.io"],
  "why": "Download the new dependency"
}
```

A need is one string: `write PATH`, `read PATH`, `git`, `network HOST` (or `network *`), `desktop`, `env NAME`, `everything`. Strings rather than an object, because constrained decoders mangle optional nested keys (lab 50). Needs are checked before you are asked: one that is misspelled or blocked is an error to the model, not a prompt. The schema lists only needs that are on Ask.

The prompt shows the need first, since that is the decision:

```
Allow this command more access?
Network · index.crates.io, static.crates.io
Why (from the model) · Download the new dependency

cargo add serde_yaml -p cube-core
```

- `y`: this command only.
- `s`: **Don't ask again this session**. Every privilege on Ask acts as Allow, for every command, every path and the background agents too, until the session ends. It isn't per command or per need, and it isn't saved. What is on Block stays blocked. With nothing on Block, commands then run as they do today.
- `n`: declined.

`everything` runs the command as today, without a sandbox. It is offered only if nothing is on Block, and the prompt names what it is. It is the way out for cases the needs don't cover, such as `git push` over SSH.

**Difference from Codex:** there, an approved escalation removes the sandbox and the network proxy together (denied reads stay). Here only `everything` does.

### With the Approval setting

| Approval | Command inside its limits | Command with a need |
|---|---|---|
| Always | asks | asks |
| Changes only | runs | asks |
| Off | runs | refused |

- "Changes only" stops asking about contained commands. Fewer, more meaningful prompts are much of the reason to have a sandbox. This applies only where the OS enforces every privilege you haven't set to Allow; elsewhere each command still asks.
- "Off" never turns Ask into Allow. Full auto means choosing Allow yourself.

### When something is blocked

The model has to know that it was the sandbox, or it will try `sudo` or `chmod`:

- **Network**: the proxy knows which hosts it refused.
- **Files, Linux**: the record of touched files (`cube-linux/src/files.rs`) already sees each path a command opens, so attempts outside the limits can be named. It sees no reads that stop at `stat` (`cat` on Ubuntu 26.04 looks before it opens), and no folder that is only listed. So a path in the command's errors counts too, if it is a folder or the command itself names it. The output never counts: `cat` prints whatever a file says, and Cube would repeat it in its own voice. What your OK couldn't change, such as `/usr/bin/bash`, isn't named. The record doesn't exist before Linux 5.19; there, the errors are all there is.
- **Files, macOS**: only the errors, as nothing records what a command tried. "Operation not permitted" is said of reading and writing alike, so which it was is a guess: from the program that complains, a `>` before the path, or that the file isn't there. A refused `/tmp` path is answered with `$TMPDIR`. Of programs that need the desktop, such as `pbpaste` and `osascript`, the name is enough: some say nothing at all.

The result gets a line such as `Blocked by Cube's sandbox: network github.com. Ask for it with needs if the task requires it.` Nothing reruns by itself.

## The rules in detail

**The work folder** is the repository around the folder Cube works in, or that folder if there is none. If that is home, a folder above home, `/` or Cube's settings folder, there is no work folder: only the session's work dir is writable, and the rest is asked for. `cd` never widens it. `/cd` moves it.

**Not only for code.** Most people start Cube from a launcher, in home, and ask about documents, photos or downloads. For them:

- **Closed folders look closed, not absent.** `ls ~/Documents` must fail with "Permission denied". If it said "No such file", the model would tell you that you have no documents. So each entry at the top of home is there by name, empty and unreadable. The names do reach the model; what is inside doesn't. Files whose name starts with a dot are the exception and are absent: a program that may not read its `~/.npmrc` stops, and one that has none goes on.
- **Nothing you asked for lands in a hidden place.** A file written to `~/Report.xlsx` must not end up in a private home where you never find it. The top of home is read-only, so that write fails and the model asks. Only places programs keep their own files (`~/.cache`, `~/.config`, `~/.local`) are private and writable.
- **A need names a file or a folder.** For a file that doesn't exist yet, its folder is opened, and the prompt shows the folder. If that folder is home itself, the model is told to name one inside it. `write ~/Reports/`, with the slash, asks you for a new folder there, and Cube makes it once you agree.
- **Prompts name things as you know them**: `Read · Documents` with the full path, not flags or mount points.
- The Git setting only matters where there is a repository, and no Git need is listed to the model where there is none. A background agent's `folder` must be inside it, or you are asked.

**Git data.** All of `.git` is read-only, not just `config` and `hooks`. I tried protecting only those two, and it failed twice: `.git` could be renamed away with the protected files in it, and a new `.git/commondir` file pointed Git at another config, so a plain `git status` outside the sandbox ran the planted command. With the whole folder mounted read-only, both failed. Codex protects the whole folder too. A worktree's real Git folder gets the same, if it names the worktree back: the `.git` file comes with the project and could name any folder. Where `.git` is a link, nothing can be mounted on it, so the whole work folder is read-only until `git` is approved.

`git` is about the work folder's repository, `git PATH` about another one, and the prompt says which. `write ~/other` doesn't open the Git data of a repository at, around or directly in that folder: a hook could be planted there with a prompt that speaks only of files. `write` on Git data itself, a bare repository included, counts as `git PATH`. Repositories deeper inside an approved folder aren't looked for.

**`AGENTS.md`.** The ones Cube follows are read-only and need `write PATH`: they are instructions for every later session. New ones are reported in the log. One that is a link leading to something commands can't read isn't followed.

**Installed programs** are readable without asking: the files in folders on `PATH` inside home, not the folders in those, and known toolchains, wherever a variable such as `PYENV_ROOT` puts them. Of a toolchain only the parts that programs need (`KITS` in `access.rs`): `~/.cargo` holds `credentials.toml`, `~/.dotnet` certificates, `~/.local/share/uv` logins, a conda environment its variables, and `~/.npm` logs. Only `~/.rustup`, `~/.nvm`, `~/.local/share/pnpm` and `~/.nix-profile` are open as a whole: as far as we know they hold programs alone, and each part would be another mount. You can add folders.

**`/tmp` and the private parts of home** are folders next to the session's work dir (`work-private`), not in it: Cube mounts them, and other commands of the session could swap what is in the work dir for a link meanwhile. The model is told where its `/tmp` really is. They have to last between commands: files that vanish with their command were a problem before (lab 56).

**Package caches** stay read-only, because code planted in one would run in your other projects. With the network approved, downloads need somewhere to go: an overlay whose changes stay in the session (tested with bwrap 0.11), or a session cache on older versions.

**Git identity.** With `git` approved, `~/.gitconfig` and `~/.config/git` are readable, or no commit would have an author.

**Environment.** Start empty, then `HOME`, `PATH`, `LANG`, `LC_*`, `TERM`, `TZ`, `USER`, `SHELL`, `TMPDIR` and toolchain locations such as `JAVA_HOME`. Codex passes everything by default; an allowlist can't miss a secret with an unusual name.

**Network.** The command has no network of its own, only a bridge to a small proxy in Cube:

- `CONNECT` and plain HTTP to approved hosts, on ports 80 and 443. No TLS interception.
- Cube resolves the name itself and refuses private and loopback addresses at the moment it connects.
- Hosts are best named up front. For one that wasn't, the connection waits while you are asked, as in Codex: a refusal would cost another model call and another run. The command's time limit stands still meanwhile. If you decline, that connection fails and the command goes on.
- A command has at most 128 connections at a time, and each has 10 s to say what it wants. The rest wait.
- Behind a proxy of your own (`https_proxy` set for Cube), access by host goes around that proxy, and so fails where there is no other way out. The result says that this is why, and that `network *` uses your proxy. Going through it was left out: it would look up the name itself, and Cube couldn't check that the address isn't a private one.
- Programs that ignore proxy variables (`ssh`, database clients) fail. They need `network *`, which shares your real network, services on localhost included.

**Cube's own reads must follow the same rules**, or they are a way around them. `view_image` opens files in Cube's process, and so do the touched-files record and `AGENTS.md` reading. One policy type answers for all of them. It must also map `/tmp` and home to where they really are.

**A file in a place that commands can write may be anything**, a pipe that never ends included. Cube opens such files without waiting, reads only real ones, and only so much of them. To tell edits from build output it asks git what is ignored. That git runs in a sandbox of its own, read-only, with little more than the repository in it, and is stopped after a second: its settings and `.gitignore` may be a command's.

## Latency

A sandbox that makes Cube slower gets turned off. In order of what they cost:

1. **Waiting for you.** Commands inside their limits never ask. One question covers all of a command's needs.
2. **Extra model calls.** The tool description says what is open, so the first command can already name its needs. A blocked command says what to ask for, so one more call is enough. Unnamed hosts are asked about while the connection waits.
3. **Start-up.** The prototype adds about 15 ms to each command. Measure what each argument costs, and keep what commands have in common. Target: at most 10 ms over today, at the median. **Met** for commands that change nothing in the project: about 9 ms over the same code without a sandbox, of which 1 ms is the plan. **Not met** for those that do: 14 ms, as the git that Cube then asks what is ignored has a sandbox of its own. The plan is made for each command, since what is in your folders changes; what is kept is the empty folders and names that it mounts everything on. And Cube used to notice the end of a command up to 20 ms late: without that, a command in the sandbox now takes less time than one without did before.

## Per OS

### Linux: `bwrap`

Build the root from nothing, so an unknown disk or folder is hidden by default:

```
--unshare-user --unshare-pid --unshare-ipc --unshare-uts --unshare-net
--die-with-parent --new-session --as-pid-1
--ro-bind FRAME /  --proc /proc  --dev /dev      (FRAME: empty folders, names and links, made once)
--ro-bind /usr /usr  --ro-bind /etc /etc  (/bin, /lib… as links; /opt, /nix if there)
--bind PRIVATE/home/.cache $HOME/.cache  (.config, .local)   --bind PRIVATE/tmp /tmp   --bind WORK WORK
--ro-bind TOOLCHAIN TOOLCHAIN …
--bind FOLDER FOLDER   --ro-bind FOLDER/.git FOLDER/.git
--seccomp GUARD   (--info-fd, --block-fd with a network by host)
```

| Measured with the prototype | Result |
|---|---|
| Start-up, mean of 30 | 5 ms today, 20 ms built from an empty root |
| Offline `cargo test -p cube-dirs` from an empty root; `cargo check -p cube-core` with the whole system read-only instead | pass |
| Commit with `git` approved | works; `~/.ssh` and the network stay closed |
| Proxy prototype: `github.com` listed, `example.com` and `192.168.1.1` not | 200; refused; refused. Going around it: no route. `git ls-remote` works |
| Touched-files record together with the new arguments | works, with the faults below |

To handle (all done, but older `bwrap` versions weren't run):

- **The record looks at your files, not the sandbox's.** It missed a write to the private `/tmp`, and listed a hidden file as read when the attempt had failed. It needs the path mapping.
- **Its seccomp filter is not a guard**: it lets 32-bit calls through and is skipped before Linux 5.19. The sandbox needs a second filter, always on: refuse `keyctl`, `add_key`, `request_key`, `AF_VSOCK`, `io_uring`, and 32-bit and x32 calls. It also refuses new user namespaces, in place of `--disable-userns`, which bubblewrap 0.6 of Ubuntu 22.04 doesn't have. `bwrap` puts it on last, after its own work.
- **The next folder may be hidden.** `bwrap` fails if it can't enter the start folder, so `can_enter` must ask the policy.
- **Missing or old `bwrap`, or no user namespaces:** refuse to run and say why, as now. Older versions may lack `--disable-userns`; check what each distribution ships.
- **`network *`** shares the host's network namespace, so X11's abstract socket is within reach again. Landlock keeps commands from sockets without a path (Linux 6.12); before that, `network *` without `desktop` has no Unix sockets at all.

### macOS: `sandbox-exec`

`(deny default)`, then what programs need to run at all, the rules for files from the plan, and one port for the network (`cube-mac/src/sandbox.rs`). The kernel applies the rules to the path a file really has, so links, letter case and other names for a disk don't get around them. What differs from Linux:

- **Nothing can be mounted**, so a path is itself or closed. `HOME` is a folder of links instead: private folders for what programs keep, and a link for each name in your home, which leads to something open or something that says "Operation not permitted". `TMPDIR` is private too. Both are in your temporary folder (`access::private`), not next to the session: that path has a space in it, which breaks scripts, and is too long for a socket. macOS clears what nobody used there for some days. A hard-coded `/tmp` is refused.
- **A rule doesn't move with its folder.** `mv sub sub2` freed `sub/AGENTS.md`, and moving the whole work folder into another open one freed `.git`. So no folder above a closed path in it can be renamed, nor a folder that is open itself.
- **`(deny default)` isn't all.** Another process's environment stayed readable, Cube's with its model keys included, until `process-info*` and one `sysctl` were denied by name. With `desktop`, where the rest is allowed, both matter as well.
- **The loopback is the computer's**, your own services with it. A command reaches one port there, where Cube answers. A development server or a test that listens on localhost needs `network *`.
- **Certificates.** The service that checks them (`trustd`) fetches addresses that a certificate names, for any program that asks: a command without a network could send data with it. So it is open only with `network *`. For the rest there is a file with macOS's root certificates, which `curl`, `git` and `cargo` are told of. Programs in Go ask the service, and need `network *`.
- **Nothing runs as root**: no `sudo`, and no `ps` or `crontab` either.
- **No overlays**: with a network approved, downloads go to a cache of the session's, and what you already have is fetched again.
- **`platform::left`** finds Cube's processes by a service name they are denied and another they are allowed, so the profile allows that one by name.
- `osascript` drives other apps, so it needs `desktop`. The tool description says so, or doesn't offer it when that is on Block.

### Windows

| Privilege | Without an administrator | With a one-time setup, as Codex does |
|---|---|---|
| Change files, Git data | Yes: write-restricted token and folder permissions | Yes |
| Environment | Yes | Yes |
| Read personal files | No | Yes: separate local users |
| Network | No: variables only, easily bypassed | Yes: firewall rules for those users |
| Desktop and services | Partly: private desktop; clipboard and services remain | Partly |

Start with the first column. It should avoid what broke the AppContainer (labs 22 and 56), since reads stay yours. That needs testing with PowerShell 5.1.

- A privilege that can't be enforced shows as **Not limited on Windows**, never as Block or Ask. Commands therefore keep asking one by one there.
- Codex's no-administrator version ignores errors when it sets the deny rule on `.git`. Ours must be fatal.
- The permissions stay on your folders after Cube quits, so Cube has to record them and be able to remove them.
- Folders that anyone may write to stay writable.

Codex's setup for the second column is about 5,800 lines for users and setup alone. Decide on it after the first column is in use.

## Settings

In **Settings › Shell access**, one row per privilege, each with its help and any warning from the table above. In `config.json`:

```json
"shell_access": { "write": "ask", "git": "ask", "read": "ask", "network": "ask", "desktop": "ask", "env": "ask" },
"shell_also": { "write": [], "read": ["~/datasets"], "hosts": ["github.com"], "env": ["JAVA_HOME"] }
```

- A value Cube can't read counts as Block, with a line in the log.
- Only the TUI and the file change these. The socket gets no message for it.
- A project can't widen its own access: nothing is read from the repository.
- `cube agent --code` gets `--allow network,git`. Without it, needs are asked in the terminal.
- `s` at a prompt changes nothing here.
- **Existing users get the new defaults**, with one line in the log saying so. For those with Approval Off this is a real change: needs are refused until they choose Allow.

## Code

| Where | What |
|---|---|
| `cube-core/src/access.rs` (new) | Levels, needs, the work folder's bounds, path mapping, `may_read`, `may_write`. No OS code |
| `cube-platform/src/contract.rs` | `sandbox::limits()`: for each privilege, enforced or why not. `sandbox::command(&Plan)` |
| `cube-linux`, `cube-mac`, `cube-windows`: `sandbox.rs` (new) | Turn a `Plan` into a process. `sandbox_args` and `profile` move out of `tools.rs` |
| `cube-core/src/tools.rs` | `needs`, `why`, the approval text, the "blocked" line, `view_image` through `access` |
| `cube-core/src/ambient.rs`, `examples/README.md` | An approval scope for access, with its choices. New choices for an existing field, so `PROTOCOL` stays |
| `cube-core/src/subagent.rs` | Agents share the session's settings and its `s`; `folder` is checked |
| `cube-core/src/proxy.rs` (new) | The network proxy |
| `cube-frame/src/sandbox.rs` (new) | The `Plan`: what is at each path as the command sees it. Links are followed in it, not outside |

The tool description states facts only ("Can change files in /path. No network."), as lab 77 took safety wording out of the prompts. "Can read and write user files anywhere and access the network" goes, and so does README's "YOLO" line.

## What changed while building

- **No bridge program.** Cube opens a socket in the command's own network namespace and answers it itself (`Door` in `cube-linux/src/sandbox.rs`). So no program of Cube's has to be in the sandbox, where the command could find or stop it.
- **The work folder is settled once** for the folder Cube started in. A command can move a folder inside its work folder away and leave a link to `~/Documents` in its place.
- **Sockets under an opened folder are closed one by one.** Reading a folder must not mean talking to the services in it. One that starts to listen while a command runs isn't covered.
- **After `s`, `/tmp` is the computer's**, as nothing is limited any more. The model is told where its earlier files are.
- **A background agent's folder** outside the work folder is asked about before the agent starts, and is then its work folder. After a restart of Cube it isn't any more, and the agent is told.
- **The result says "Blocked by" only when it matters**: programs try many paths that they do without. So only a command's errors count, and what the record saw refused if it failed.
- **What is mounted is what was looked at.** Another command could swap a folder for a link between Cube's check and the mount. So the work folder, approved paths and Git data are opened first, checked, and mounted by descriptor (`--bind-fd`, bubblewrap 0.10). Before 0.10 they are checked right before the start, and that moment stays.
- **Of `/sys`** only what describes the computer is there: a dozen kernel mounts lie in the rest.

## Order of work

1. (Done) **Linux, files and services.** `access.rs`, the arguments above, environment, seccomp, `needs`, `view_image`. Network is all or nothing: `network *` or none. This closes every hole in the first table.
2. (Done) **macOS**, the same.
3. (Done) **Network by host**, on both.
4. **Windows**, first column.
5. Decide on the Windows setup.

Default to Ask on each OS as its step lands.

### Tests that decide whether it works

Each runs a real command and checks from outside:

- Every row of the first table, plus: rename `.git`, write `.git/commondir`, follow a link out of the project, start Cube in home.
- For each need: it opens its own thing, and the other five stay closed.
- Approval Off with a need: refused.
- After `s`: a command that needs anything runs without asking, a background agent's too; what is on Block is still refused; a new session asks again.
- Started in home: `ls ~/Documents` says "Permission denied" ("Operation not permitted" on macOS), a write to `~/x` fails, and both work once approved.
- A sandbox that can't start: the command doesn't run.
- `view_image` on a hidden path, and on a link to one.

They are in `cube-core/src/sandbox_tests.rs`, for both systems; what only a Mac has is in its module `mac`. CI now installs bubblewrap, and the tests fail there without it instead of returning early (lab 62).

Then a day of ordinary work, counting prompts and blocked commands: in this repository, and from home with documents, pictures and downloads. If needs are asked for more than a few times an hour, the defaults are wrong.

## What this doesn't stop

- **The `computer` tool.** It acts as you, in your apps. Approval is its only guard, and "Changes only" relies on the model to declare effects, plus risky words on click targets. Cube could ask before typing into known terminal apps, but a list of apps is never complete. For real containment, run Cube in a VM or as another user.
- **Code you run later.** A command can change a build script, a test or a `Makefile` in the project, and you run it outside. Review the diff.
- **Repositories inside the project**, and a new `.git` where there was none: not protected.
- **Sending data to an approved host.** `github.com` accepts uploads from anyone with an account.
- **Your model provider.** It sees everything a command prints. Security rules redact known patterns only.
- **Kernel bugs.** Commands share your kernel. On macOS, Apple calls `sandbox-exec` deprecated and doesn't document its rules: the tests are what tells if an update changes them.

## Decided

1. "Changes only" runs contained commands without asking. Latency comes first.
2. Reading outside the work folder asks. One option at the prompt stops all asking for that session: everywhere and everything, not per command.
3. Git keeps its own setting. The design must serve everyday computer use as well as code.
