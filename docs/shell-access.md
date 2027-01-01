[Cube user guide](README.md)

# Shell access

Turn on **Settings › Tools › shell** to let Cube run commands, edit files, open images and follow project instructions. It’s off by default. Commands use zsh on macOS, Bash or sh on Linux, and PowerShell on Windows.

**Desktop control is a separate permission.** With **computer** on, Cube can type commands into a terminal app without a shell approval prompt. To work without desktop control, turn off **computer** and block **Desktop and services** where available.

## Work with files only

For a first task, try creating an inventory of a folder of photos.

1. Run `cube`. Before your first message, type `/cd` followed by a space and part of the folder name. Use **Tab** to browse and **Enter** to select the folder.
2. Press **Tab** for Settings. Open **Tools**, turn off **computer** and turn on **shell**. Press **Esc** to return to Settings.
3. Check that **YOLO mode** is off. Open **Shell access**. On macOS and Linux, set **Desktop and services** and **Network** to **Block** and check **Allowed hosts** for exceptions. [On Windows](#windows-limits), keep **Run commands** on **Ask** and review every command.
4. Return to chat and send “List the image filenames and sizes in this folder in a new file called inventory.csv. Leave the images unopened.”
5. Open `inventory.csv` to verify the result. Use [`/diff`](using-cube.md#review-file-changes) to inspect changes Cube tracked.

Command output, including filenames, can go to your model. Blocking command network access still lets Cube contact your model provider. Images opened from disk go to the model without redaction. Your settings persist, so turn **shell** off when you’re done if you won’t need it again.

## Choose the work folder

By default, commands can read, edit and delete files in the folder where you started Cube. They can also run installed programs and use temporary files. Choose a dedicated project folder.

- **In a Git repository**, the writable area normally includes the entire repository, even if you start in a subfolder. This includes Git settings and hooks. Review changes before running builds or Git commands.
- **In your home folder**, Cube grants no default work folder. Use `/cd` before your first message. If you’ve already started chatting, use `/clear` first.
- **Between commands**, a shell `cd` changes where the next command starts. It doesn’t expand file permissions. Each command runs in a fresh shell, so variables you set in one don’t carry over.
- **For a background agent**, approving another work folder makes it writable for that agent and its children. A [Git worktree](using-cube.md#give-an-agent-its-own-copy-of-a-repository) lets an agent edit a separate checkout.

For recurring instructions, add `AGENTS.md` to your starting folder. In Git repositories, Cube reads instructions from the repository root down to that folder. Cube includes up to 32 KiB of instructions. More specific instructions take precedence, and your messages come first. Inspect these files before working in an unfamiliar project. Cube normally needs extra permission to change instructions it follows.

## Let Cube edit files

With **shell** enabled, Cube and its agents can create files or replace an exact passage. By default, the passage must occur exactly once. Cube can also request a replacement of every match. If any replacement fails, the file stays unchanged. Review successful edits in **Activity** or `/diff`.

The edit tool follows the shell’s file permissions. In the default macOS and Linux sandbox, Cube can edit writable project files immediately. **Change files** controls extra access. When Cube asks for an edit, review the proposed change. If the file changes while you’re reading, Cube skips the edit. On Windows, **Run commands › Ask** also prompts before each edit.

## Answer a request

Read the command, working directory, requested access and reason. For a new file, the request may cover its containing folder. If that’s too broad, decline and ask Cube to use the work folder.

| Key | Choice | What you grant |
| --- | --- | --- |
| **y** | **Allow once** | Only the access shown for this request. Check for **Full access** before accepting. |
| **n** | **Decline** | Skip the command. For a host request from a running command, block that connection. The command can continue. |
| **s** | **Allow all this session** | **Every permission set to Ask**, for Cube and its agents until the session ends. Blocked permissions remain blocked. Saved settings stay the same. |

**Full access** runs a command outside the sandbox with your permissions. This can happen with **Allow once** if the request says **Full access**, or whenever all permissions Cube can limit are allowed. With default settings, **s** grants that access for the session. Use `/clear` to end the session-wide grant.

- In ongoing conversations, unanswered approvals expire after two minutes.
- A command using a [hidden key or password](privacy.md#paste-keys-and-passwords) always needs individual approval. Only **y** and **n** are offered.
- The command running now shows at the end of **Activity** until it finishes. If its line is cut short, open it to see the whole command. While Cube does something else meanwhile, **Commands** at the top shows **1 background**.
- Cube can plan several commands or edits in a reply. They run in sequence. A failed command can be followed by another. Declining a request or pausing interrupts the remaining steps, and so does sending just `stop`. Cube reads any other message after them. If you change shell access or turn the shell off, that applies to the steps still to come. Check **Activity** for skipped steps.

## Set permissions and exceptions

Open **Settings › Shell access**. Use **↑** or **↓** to select a permission and **←** or **→** to change it. **Ask** prompts for extra access, **Block** refuses it and **Allow** grants it to every command. The work folder stays writable.

| Permission | Extra access | Exception list |
| --- | --- | --- |
| **Change files** | Create, edit or delete files outside the work folder | **Writable paths**, which also grant read access |
| **Read personal files** | Read other personal files | **Readable paths** |
| **Network** | Reach the internet, local network and services on this computer | **Allowed hosts** |
| **Desktop and services** | Use apps or services such as AppleScript and Docker that can run code outside the sandbox | None |
| **Environment variables** | Read additional variables that could contain tokens or passwords | **Shared variables** |

**Saved exceptions still apply with Block.** For example, add `~/Documents/Reference` to **Readable paths** to share that folder. On Windows use `~\Documents\Reference`. Open the list with **Enter**, type comma-separated entries and press **Enter** to save. Highlight the list and press **Del** to clear it.

## If a command is blocked

| Problem | What to try |
| --- | --- |
| Permission denied on a file | Check the work folder. Ask Cube to request only the path it needs. If **Block** prevents the request, add a narrow exception or choose **Ask**. |
| A website won’t connect | On macOS and Linux, **Allowed hosts** accepts names such as `github.com` or `*.crates.io` for public addresses on ports 80 and 443. These hosts can receive uploads. SSH, local services and programs that ignore proxy settings may need broader access. |
| The sandbox won’t start | Cube skips the command. On Linux, check that bubblewrap 0.5 or newer is installed and user namespaces are available. |
| A temporary file fails on macOS | Ask Cube to use the session’s `$TMPDIR` instead of writing directly to `/tmp`. |

## Windows limits

Windows marks **Network** and **Desktop and services** as **Not limited on Windows**. Commands can send readable files over the network. Keep **Run commands** set to **Ask** to review each command. **Allow** skips that routine prompt but still asks about extra permissions.

Files readable by everyone and drives without file permissions may already be accessible. **Allowing Read personal files can also let commands delete files and read saved Cube keys.** Prefer specific readable paths. Some programs, network drives and clipboard operations may fail in the sandbox.

Cube adds permission entries to folders it opens for commands. They remain after you quit. Run `cube permissions` to list them. Close Cube before removing entries. Use `cube permissions --remove "D:\Reports"` for one folder or `cube permissions --remove` for all entries before uninstalling.

## Run without limits (YOLO mode)

**Settings › YOLO mode** removes the shell sandbox and skips ordinary approvals for commands and edits. It overrides **Block** and all other **Shell access** settings. Commands using hidden secrets still ask. YOLO also skips [MCP](using-cube.md#use-apps-through-mcp-servers) approvals, including project servers and sign-in. Blocked servers stay blocked. YOLO applies to future sessions, background agents and `cube agent` with `--code` or `--mcp`. Look for **YOLO** at the top of the screen and turn it off when finished.

A command can change or delete any file your account can access. Content on screen or in files can mislead the model. Check whether a narrower exception would solve the problem first.

- **macOS and Linux** — Even **Full access** normally restricts `sudo`, and on Linux many devices in `/dev` remain unavailable. YOLO mode lifts those restrictions. Commands have no interactive terminal. For a password prompt, `sudo -A` needs an askpass program. Cube looks for `ssh-askpass` or, on Linux, `ksshaskpass`. You can set `SUDO_ASKPASS` before starting Cube.
- **Windows** — Commands inherit your account’s rights. Windows may prompt separately if a program requests administrator privileges.
- **Review and cleanup** — Activity still shows Cube’s own edits but loses command-level file tracking. Detached or privileged programs can outlive the command. Check for programs left running when you quit.
