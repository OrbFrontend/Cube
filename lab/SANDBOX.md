# Shell access design notes

December 2026. These notes accompany labs 80–82. For current instructions, see [Shell access](../docs/shell-access.md).

## Summary

Cube runs shell commands in a sandbox by default. You can choose **Block**, **Ask** or **Allow** for each permission in **Settings › Shell access**. On Windows, two of the five can't be limited without an administrator: **Network** and **Desktop and services** say **Not limited on Windows**. There, Cube also asks before each command, unless you set **Run commands** to **Allow**.

- By default, commands can read and edit files in the work folder, run installed programs and save temporary files. Inside a Git repository, the work folder covers the whole repository. Starting Cube in your home folder gives commands no work folder.
- **Allow once** grants the permissions shown in the prompt for that request. **Allow all this session** grants every permission set to Ask for Cube and its background agents until the session ends.
- When every permission that your system can limit is allowed, commands run outside the sandbox with your permissions.

**Desktop actions run outside the sandbox, and don't ask.** Cube can use the `computer` tool to open a terminal and type commands there. See [What this doesn't stop](#what-this-doesnt-stop).

## Before the sandbox

The original Linux shell used `bwrap --bind / /`, which gave commands access to your files, network and sockets. The macOS profile tracked processes without restricting them. See [lab 80](80-shell-access.md), [lab 81](81-shell-access-macos.md) and [lab 82](82-shell-access-windows.md) for the December 2026 measurements and [What changed while building](#what-changed-while-building) for implementation details. The design also drew on [openai/codex](https://github.com/openai/codex) at `2c3aa99`.

| From a command | Before | Prototype |
|---|---|---|
| List `~/.ssh` | yes | no: not there |
| Write in home | yes | yes, but to a private home |
| Connect to a server | yes | no |
| Reach the session bus | yes | no |
| `systemd-run --user true` | **yes** | no |
| See the Wayland socket and Cube's own socket | yes | no |
| See the Docker socket; connect to X11's abstract socket | not tried | no |
| Commit | not tried | yes, in the work folder |
| `sudo` | not tried | no (`no_new_privs`) |

Two of these matter most:

- **`systemd-run --user` starts a process outside the sandbox.** It is outside the PID namespace too, so it isn't tied to Cube's lifetime. While the session bus is reachable, no other limit holds.
- **Cube's socket answers approvals** (`examples/README.md`). A command that reaches it could approve the next one.

Commands also inherited Cube's whole environment, including tokens and `SSH_AUTH_SOCK`, and could read the API keys in `config.json`.

## The five permissions

| Setting | Available by default | What the setting controls |
|---|---|---|
| **Change files** | Work folder, session files and temporary files | Creating, editing and deleting files elsewhere |
| **Read personal files** | Work folder, system folders and installed programs. On Windows, also whatever every user of the computer can read | Reading other personal files, including those on other drives |
| **Network** | Private loopback within a command on Linux. Everything on Windows | Connections to the internet, your local network and services on this computer |
| **Desktop and services** | No desktop access. On Windows, no clipboard and few services | Apps and services such as AppleScript and Keychain on macOS, D-Bus and systemd on Linux, and Docker on both |
| **Environment variables** | Basic variables such as PATH and HOME | Additional variables that may contain passwords or tokens |

**Block** denies extra access. **Ask** lets you decide when a command requests it. **Allow** grants that permission to every command.

Use **Writable paths**, **Readable paths**, **Allowed hosts** and **Shared variables** to grant specific exceptions, even when the corresponding permission is set to Block. Separate entries with commas. Writable paths also grant read access. Allowed hosts cover connections to public addresses on ports 80 and 443.

### How permissions interact

| When you allow | What a command could do |
|---|---|
| Desktop and services | Ask an app or service to run code outside the sandbox |
| Change files | Edit startup files to run code when you log in or open a terminal |
| Read personal files and Network | Upload your personal files |

### What the sandbox protects

While the sandbox is active, Cube blocks access to the following resources even if you approve a specific file or folder.

- Cube's settings folder, including keys, sessions and the audit log. Commands can still use this session's work directory.
- Cube's socket.
- Variables that hold Cube's own model keys.
- Write access to Cube's executable.

## How a command asks

`shell` gets two optional arguments:

```json
{
  "command": "cargo add serde_yaml -p cube-core",
  "needs": ["network index.crates.io", "network static.crates.io"],
  "why": "Download the new dependency"
}
```

A need is one string: `write PATH`, `read PATH`, `network HOST` (or `network *`), `desktop`, `env NAME`, `everything`. Strings rather than an object, because constrained decoders mangle optional nested keys (lab 50). Needs are checked before you are asked: one that is misspelled or blocked is an error to the model, not a prompt. The schema lists only needs that are on Ask.

Cube shows the requested access, the model’s reason and the command you’re about to approve.

```
Grant extra access to this command?
Network · index.crates.io, static.crates.io
Model’s reason · Download the new dependency
Working directory · /projects/cube

cargo add serde_yaml -p cube-core
```

- `y` **Allow once** grants the listed permissions for this command.
- `s` **Allow all this session** grants every permission set to Ask across all paths, commands and background agents in this session. Blocked permissions stay blocked. If none are blocked, commands run outside the sandbox. Your saved settings stay the same.
- `n` **Decline** skips the command. If a running command asks to connect to a host, declining blocks that connection and the command can continue. No answer within two minutes does the same.

A request for `everything` appears as **Full access**. Approving it runs the command outside the sandbox with your permissions. Cube offers this option only when no permission is set to Block.

### When something is blocked

The model has to know that it was the sandbox, or it will try `sudo` or `chmod`:

- The tool description says what is closed, and what programs say of it.
- A command that failed in the sandbox gets one line that says so.
- Hosts are named, as the proxy knows which ones it refused: `Blocked by Cube's sandbox: network github.com. Ask for it with needs if the task requires it.`

Nothing reruns by itself. Cube used to name the paths and services as well, from the words in a command's errors. That was a guess, more so on macOS, and a file's text could end up as Cube's own words.

## The rules in detail

**The work folder** is the repository around the folder Cube works in, or that folder if there is none. If that is home, a folder above home, `/` or Cube's settings folder, there is no work folder: only the session's work dir is writable, and the rest is asked for. `cd` never widens it. `/cd` moves it.

**Not only for code.** Most people start Cube from a launcher, in home, and ask about documents, photos or downloads. For them:

- **Closed folders look closed, not absent.** `ls ~/Documents` must fail with "Permission denied". If it said "No such file", the model would tell you that you have no documents. So each entry at the top of home is there by name, empty and unreadable. The names do reach the model; what is inside doesn't. Files whose name starts with a dot are the exception and are absent: a program that may not read its `~/.npmrc` stops, and one that has none goes on.
- **Nothing you asked for lands in a hidden place.** A file written to `~/Report.xlsx` must not end up in a private home where you never find it. The top of home is read-only, so that write fails and the model asks. Only places programs keep their own files (`~/.cache`, `~/.config`, `~/.local`) are private and writable.
- **A need names a file or a folder.** For a file that doesn't exist yet, its folder is opened, and the prompt shows the folder. If that folder is home itself, the model is told to name one inside it. `write ~/Reports/`, with the slash, asks you for a new folder there, and Cube makes it once you agree.
- **Prompts name things as you know them**: `Read · Documents` with the full path, not flags or mount points.
- A background agent's `folder` must be inside the work folder, or you are asked.

**Git data** is part of the work folder, so commits don't ask. It had a permission of its own, which is gone: it asked at every commit, and took a lookup of every repository in reach. What that costs: a command can leave a hook or a setting in `.git` that runs outside the sandbox the next time you use Git there, as it can with a build script. Closing only `config` and `hooks` doesn't help: `.git` can be renamed away with them in it, and a new `.git/commondir` names another config.

The data of a worktree or a submodule is in another folder, which is open too if it names the worktree back: the `.git` file comes with the project and could name any folder.

**`AGENTS.md`.** The ones Cube follows are read-only and need `write PATH`: they are instructions for every later session. New ones are reported in the log. One that is a link leading to something commands can't read isn't followed.

**Installed programs** are readable without asking: the files in folders on `PATH` inside home, not the folders in those, and known toolchains, wherever a variable such as `PYENV_ROOT` puts them. Of a toolchain only the parts that programs need (`KITS` in `access.rs`): `~/.cargo` holds `credentials.toml`, `~/.dotnet` certificates, `~/.local/share/uv` logins, a conda environment its variables, and `~/.npm` logs. Only `~/.rustup`, `~/.nvm`, `~/.local/share/pnpm` and `~/.nix-profile` are open as a whole: as far as we know they hold programs alone, and each part would be another mount. You can add folders.

**`/tmp` and the private parts of home** are folders next to the session's work dir (`work-private`), not in it: Cube mounts them, and other commands of the session could swap what is in the work dir for a link meanwhile. The model is told where its `/tmp` really is. They have to last between commands: files that vanish with their command were a problem before (lab 56).

**Package caches** stay read-only, because code planted in one would run in your other projects. With the network approved, downloads need somewhere to go: an overlay whose changes stay in the session (tested with bwrap 0.11), or a session cache on older versions.

**Git identity.** `~/.gitconfig` and `~/.config/git` are readable, or no commit would have an author.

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
2. **Extra model calls.** The tool description says what is open, so the first command can already name its needs. A blocked host is named in the result, so one more call is enough. Unnamed hosts are asked about while the connection waits.
3. **Start-up.** The prototype adds about 15 ms to each command. Measure what each argument costs, and keep what commands have in common. Target: at most 10 ms over today, at the median. **Not met** on Windows: 45 ms, on top of the 0.2 s that PowerShell takes to start. On Linux, **met** for commands that change nothing in the project: about 9 ms over the same code without a sandbox, of which 1 ms is the plan. **Not met** for those that do: 14 ms, as the git that Cube then asks what is ignored has a sandbox of its own. The plan is made for each command, since what is in your folders changes; what is kept is the empty folders and names that it mounts everything on. And Cube used to notice the end of a command up to 20 ms late: without that, a command in the sandbox now takes less time than one without did before.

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
--bind FOLDER FOLDER
--seccomp GUARD   (--info-fd, --block-fd with a network by host)
```

| Measured with the prototype | Result |
|---|---|
| Start-up, mean of 30 | 5 ms today, 20 ms built from an empty root |
| Offline `cargo test -p cube-dirs` from an empty root; `cargo check -p cube-core` with the whole system read-only instead | pass |
| Commit | works; `~/.ssh` and the network stay closed |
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
| Change files | Yes: restricted token and folder permissions | Yes |
| Environment | Yes | Yes |
| Read personal files | Yes, except what every user of the computer can read | Yes: separate local users |
| Network | No: variables only, easily bypassed | Yes: firewall rules for those users |
| Desktop and services | Partly: private desktop, no clipboard, few services | Partly |

The first column is built (`cube-windows/src/sandbox.rs`, `grants.rs`). Windows checks each file twice for a command: once for you, and once for the identifiers (SIDs) that Cube put in the command's token. Cube makes one up for each folder it opens and adds an entry with it to the folder's permissions.

- **The plan was a write-restricted token, which leaves reading alone. It doesn't stop deleting**: Windows doesn't count that as writing, so a command could delete or move away anything of yours. The token is fully restricted instead, and so limits reading too. With **Read personal files** on Allow it can only be the write-restricted one. The setting warns you.
- **A privilege that can't be enforced shows as Not limited on Windows**, never as Block or Ask. So commands still ask one by one, unless you turn that off.
- **What every user may read or change stays open**: Windows, installed programs, and often whole folders on other drives, whose permissions are usually wide. Commands don't run at all if Cube's settings folder is among them. Disks without permissions (FAT, exFAT) are open too.
- **The entries stay on your folders after Cube quits.** They give nothing to anyone but Cube's commands. Cube notes the paths in `opened-to-commands.txt` in its settings folder before it adds any. `cube permissions` lists them and `cube permissions --remove` takes them off.
- **The first command in a folder waits for the entries**: 3 to 5 s for 50,000 files, then 0.2 s for each new run of Cube.
- **A file moved into the work folder stays closed**, as it keeps its old permissions. The command has to ask for it.
- **Some things fail in the sandbox**: programs that use Windows' own TLS (`curl.exe`, `Invoke-WebRequest`, cargo's downloads), named pipes (Node's `exec`, Python's `multiprocessing`), `Start-Job`, WMI, WSL, Docker and the clipboard. The tool description says so, and a command can ask for `everything`. Git, npm, Node, Python, Java and cargo builds work.
- Network drives take `everything`.
- Cube's sandbox can't run inside itself.

Codex's setup for the second column is about 5,800 lines for users and setup alone. Decide on it after the first column is in use.

## Settings

In **Settings › Shell access**, one row per privilege, each with its help and any warning from the table above. In `config.json`:

```json
"shell_access": { "write": "ask", "read": "ask", "network": "ask", "desktop": "ask", "env": "ask" },
"shell_also": { "write": [], "read": ["~/datasets"], "hosts": ["github.com"], "env": ["JAVA_HOME"] }
```

On Windows, `network`, `desktop` and `hosts` have no effect, and there is one more row, **Run commands**: Ask or Allow (`"ask_commands": false`).

- A value Cube can't read counts as Block, with a line in the log.
- Only the TUI and the file change these. The socket gets no message for it.
- A project can't widen its own access: nothing is read from the repository.
- `cube agent --code` gets `--allow network,read`. Without it, needs are asked in the terminal.
- `s` at a prompt changes nothing here.

## Code

| Where | What |
|---|---|
| `cube-core/src/access.rs` (new) | Levels, needs, the work folder's bounds, path mapping, `may_read`, `may_write`. No OS code |
| `cube-platform/src/contract.rs` | `sandbox::limits()`: for each privilege, enforced or why not. `sandbox::command(&Plan)` |
| `cube-linux`, `cube-mac`, `cube-windows`: `sandbox.rs` (new) | Turn a `Plan` into a process. `sandbox_args` and `profile` move out of `tools.rs` |
| `cube-windows/src/grants.rs` (new) | The entries in the permissions of folders: add, find and remove them |
| `cube-core/src/tools.rs` | `needs`, `why`, the approval text, what a result says of the sandbox, `view_image` through `access` |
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
- **What is mounted is what was looked at.** Another command could swap a folder for a link between Cube's check and the mount. So the work folder and approved paths are opened first, checked, and mounted by descriptor (`--bind-fd`, bubblewrap 0.10). Before 0.10 they are checked right before the start, and that moment stays.
- **Of `/sys`** only what describes the computer is there: a dozen kernel mounts lie in the rest.

- **Cube's own writes** (`edit_file`, 2026-12-28) are made in Cube's process, not in the sandbox: that would need a program there for each OS. The plan says where a command would find the file and whether it may change it. If not, the need is asked for as `write PATH` is, for that file alone. The file is then opened by the resolved path, and refused if what opened is somewhere else (Linux: `/proc/self/fd`, macOS: `O_NOFOLLOW_ANY` and `F_GETPATH`, Windows: the handle's final path). New files and folders are made in the handle of the folder before. A hard link to a file the plan keeps read-only is refused, by its number on the disk, on Linux and macOS.

## Order of work

1. (Done) **Linux, files and services.** `access.rs`, the arguments above, environment, seccomp, `needs`, `view_image`. Network is all or nothing: `network *` or none. This closes every hole in the first table.
2. (Done) **macOS**, the same.
3. (Done) **Network by host**, on both.
4. (Done) **Windows**, first column.
5. Decide on the Windows setup.

Default to Ask on each OS as its step lands.

### Tests that decide whether it works

Each runs a real command and checks from outside:

- Every row of the first table, plus: commit in the work folder and in a worktree, a `.git` file that names `~/.ssh`, follow a link out of the project, start Cube in home.
- For each need: it opens its own thing, and the others stay closed.
- A need that is on Block: refused, and nobody is asked.
- After `s`: a command that needs anything runs without asking, a background agent's too; what is on Block is still refused; a new session asks again.
- Started in home: `ls ~/Documents` says "Permission denied" ("Operation not permitted" on macOS), a write to `~/x` fails, and both work once approved.
- A sandbox that can't start: the command doesn't run.
- `view_image` on a hidden path, and on a link to one.

They are in `cube-core/src/sandbox_tests.rs`, for Linux and macOS; what only a Mac has is in its module `mac`. Those for Windows are in `sandbox_tests_windows.rs`, with a stand-in home: entries would stay on your own. CI now installs bubblewrap, and the tests fail there without it instead of returning early (lab 62).

Then a day of ordinary work, counting prompts and blocked commands: in this repository, and from home with documents, pictures and downloads. If needs are asked for more than a few times an hour, the defaults are wrong.

## What this doesn't stop

- **The `computer` tool.** It acts as you, in your apps, and doesn't ask first. Your click or key press and the pause key stop it. For real containment, run Cube in a VM or as another user.
- **Code you run later.** A command can change a build script, a test, a `Makefile` or a Git hook in the project, and you run it outside. Review the diff, which doesn't show hooks.
- **Sending data to an approved host.** `github.com` accepts uploads from anyone with an account.
- **Your model provider.** It sees everything a command prints. Security rules redact known patterns only.
- **The network on Windows.** A command can send whatever it can read. Reading is limited, the network isn't.
- **Other programs on Windows.** Explorer, WMI, WSL and the task scheduler refused to start something for a command. Any program of yours that takes orders from others, through a local port for example, could still do it.
- **Kernel bugs.** Commands share your kernel. On macOS, Apple calls `sandbox-exec` deprecated and doesn't document its rules: the tests are what tells if an update changes them.

## Decided

1. Contained commands run without asking. Latency comes first.
2. Reading outside the work folder asks. One option at the prompt stops all asking for that session: everywhere and everything, not per command.
3. There is no approval of desktop actions, and no setting for approvals beside the permissions. It asked when the model declared a lasting effect, or for a click on one of 22 English words. The word list didn't cover typing, keys or menus, and the model's own labels couldn't be trusted (lab 7: it paid under the label `none`). Whoever turns on `computer` wants it to act.
4. Git has no setting of its own: in the work folder, commits don't ask. The design must serve everyday computer use as well as code.
