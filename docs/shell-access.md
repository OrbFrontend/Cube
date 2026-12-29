[Cube user guide](README.md)

# Shell access

Turn on **Settings › Tools › shell** to let Cube run commands, edit files, open images and follow project instructions. It’s off by default. Use **Settings › Shell access** to decide when commands need your permission.

**The sandbox applies to shell commands.** With **computer** enabled, Cube can open a terminal and type commands there without an approval prompt. For shell work without desktop control, turn off **computer** and keep **Desktop and services** blocked where available.

## Work with files only

Suppose you want an inventory of a folder of photos.

1. Run `cube`. Before sending a message, type `/cd` and part of the folder name. Use **Tab** to look inside a folder and **Enter** to select it.
2. Press **Tab** for Settings. Open **Tools**, turn off **computer** and turn on **shell**. Press **Esc** to go back.
3. Open **Shell access**. On macOS and Linux, set **Desktop and services** and **Network** to **Block**. Check **Allowed hosts** for any saved exceptions. [On Windows](#windows-limits), keep **Run commands** at **Ask** and review each command.
4. Return to chat and ask, “List the image filenames and sizes in this folder in a new file called inventory.csv. Leave the images unopened.”
5. Check the new file in the folder. On Linux, expand the command in the activity log to see which files it read or changed.

The model can see command output, including filenames. If Cube opens an image, it sends the image to the model without redaction. These settings carry over to later conversations. When you’re done, turn **shell** off and restore any settings you changed for this exercise.

## Choose the work folder

By default, commands can read, edit and delete files in the folder where you started Cube. They can run installed programs and use temporary files. **Inside a Git repository, the entire repository is writable**, even if you started in a subfolder. This includes Git settings and hooks. Review changes before running builds or Git commands yourself.

Starting in your home folder gives commands no work folder. Choose a specific folder with `/cd` before your first message. If you’ve already started chatting, use `/clear` first. A command that changes directories gains no extra access. If Cube asks to start a background agent in another folder, approving makes that folder writable for the agent and those it starts. An agent with [its own worktree](using-cube.md#give-an-agent-its-own-copy-of-a-repository) can change that worktree and the repository’s Git data, but only read the rest of the work folder.

For recurring instructions, put an `AGENTS.md` in the folder where Cube starts work. In a Git repository, Cube also reads instructions from the repository root down to that folder. More specific instructions take precedence, and your messages come first. Review those files in unfamiliar projects. Cube normally needs extra permission to change instructions it follows.

## Let Cube edit files

With the shell on, Cube and its background agents also have an edit tool. It replaces exact text in a file or creates a new one. If the text isn’t there, or is there more than once, nothing changes and Cube is told why. You can see each edit in **Activity** and with [`/diff`](using-cube.md#review-file-changes).

The edit tool follows the same permissions as commands. Files a command may change are edited without a prompt. For any other file, such as one outside the work folder or an `AGENTS.md` Cube follows, **Change files** decides, and the request shows the change before it is made. If the file changes while you read the request, Cube leaves it alone. Cube’s own settings stay closed. If **Run commands** is on **Ask**, as it is by default on Windows, Cube asks before each edit too.

## Answer a request

On macOS and Linux, commands within the default permissions run without a prompt. **Ask** applies to extra access. When Cube asks, read the command, working directory, requested access and reason. For a new file, the request may cover its containing folder. If that’s too broad, decline and ask Cube to save the file in the work folder instead.

| Key | Choice | Effect |
| --- | --- | --- |
| **y** | **Allow once** | Grant the access shown for this request. |
| **n** | **Decline** | Skip the command. If it’s already running and asks about a host, block that connection. The command can continue. |
| **s** | **Allow all this session** | Grant **every** permission set to **Ask** for all commands and background agents until the session ends. Blocked permissions stay blocked. Saved settings stay the same. |

Cube may plan several commands and edits in one go, which saves time and model requests. They run one after the other, and each that needs your permission asks for itself. If one fails, those after it still run. If you decline one, they don’t. The same goes when you pause, use `/clear` or write to Cube meanwhile: it reads your message first. **Activity** lists what was left out as **Not run from the same reply**, and Cube is told why.

If a command uses a [key or password you pasted](privacy.md#paste-keys-and-passwords), the request names it and offers only **y** and **n**. Cube asks each time, whatever you allowed for the session.

In always-on mode, unanswered requests expire after two minutes. Start a new session with `/clear` to end a session-wide grant.

**Full access** runs a command outside the sandbox with your permissions. Even **Allow once** does this if the request says **Full access**. Commands also run outside the sandbox when every permission Cube can limit is allowed. With the default settings, pressing **s** has that effect for the session. On macOS and Linux, `sudo` still doesn’t work then, and on Linux most of `/dev` is missing: that takes [YOLO mode](#run-without-limits-yolo-mode).

## Set permissions and exceptions

Use **↑** and **↓** to select a permission and **←** or **→** to change it. **Ask** prompts for extra access. **Block** refuses extra access without asking. **Allow** grants it to every command. These choices leave default work folder access in place.

| Permission | Extra access | Narrower exception |
| --- | --- | --- |
| **Change files** | Create, edit or delete files outside the work folder | **Writable paths** (includes read access) |
| **Read personal files** | Read other personal files beyond what’s already available | **Readable paths** |
| **Network** | Reach the internet, local network and services on this computer | **Allowed hosts** |
| **Desktop and services** | Use apps and services such as AppleScript or Docker, which can run code outside the sandbox | No list |
| **Environment variables** | Read additional variables that might hold tokens or passwords | **Shared variables** |

To save an exception, select its list, press **Enter**, type comma-separated entries and press **Enter** again. Exceptions apply even with **Block**. For example, add `~/Documents/Reference` to **Readable paths** to let commands consult that folder without opening all your personal files. On Windows use `~\Documents\Reference`. Select the list and press **Del** to clear it.

## Run without limits (YOLO mode)

Some work can’t be done in a sandbox, such as finding out why a device in `/dev` doesn’t respond, or anything that takes `sudo`. For that, turn on **Settings › YOLO mode**. Commands then run as if you had typed them in the terminal where you started Cube, and Cube doesn’t ask before commands or edits. **Shell access** isn’t used, not even what you set to **Block**. The mode also applies to background agents and to `cube agent --code`, and stays on until you turn it off. While it’s on, the top of the screen shows **YOLO**.

**A mistake can cost you any file you own, and with `sudo` the whole system.** Text on your screen or in a file can also mislead the model. Turn the mode off when you’re done.

- **`sudo` with a password** — Commands have no terminal to ask in. With an askpass program, the model can use `sudo -A`: Cube finds `ssh-askpass` or `ksshaskpass` on a Linux desktop, and `ssh-askpass` on a Mac if you installed one. To use another, set `SUDO_ASKPASS` to its path before you start Cube. Then a dialog asks you, and neither Cube nor the model gets the password. sudo asks again for each command. Without such a program, [paste the password in a message](privacy.md#paste-keys-and-passwords). Cube hides it from the model and asks you before each command that uses it.
- **Administrator rights on Windows** — Commands have your rights, not an administrator’s. One can start a program as administrator, and Windows then asks you in its own dialog. Such a program ends with its command, like any other.
- **Activity** doesn’t list the files a command read or changed. Cube’s own edits still appear.
- Commands and what they start in the background end as usual. A program that detaches itself keeps running, and so can one that runs as root and ignores the request to stop. Cube then tells the model.

## If a command is blocked

- **Permission denied on a file** — Check the work folder. Ask Cube to request just the file or folder it needs. If the permission is set to **Block**, add a narrow exception or switch it to **Ask**.
- **A website won’t connect** — On macOS and Linux, **Allowed hosts** accepts names like `github.com` or `*.crates.io` for public addresses on ports 80 and 443. Approved hosts can receive uploads. SSH, local services and programs that ignore proxy settings may need unrestricted network access.
- **The sandbox won’t start** — Cube skips the command. On Linux, check that bubblewrap 0.5 or newer is installed and user namespaces are available.
- **A temporary file fails on macOS** — Ask Cube to use the session’s temporary folder (`$TMPDIR`) instead of writing directly to `/tmp`.

## Windows limits

Windows leaves **Network** and **Desktop and services** marked **Not limited on Windows**. Commands can send files they can read over the network. Keep **Run commands** on **Ask** to review each command. **Allow** on that row skips the routine prompt but still asks about extra permissions.

Files accessible to everyone and drives without file permissions may already be open. **Setting Read personal files to Allow can also let commands delete your files and read saved Cube keys.** Prefer specific readable paths. Some programs, network drives and clipboard operations may fail in the sandbox.

Cube adds permission entries to folders it opens for commands. They remain after you quit. Run `cube permissions` to list them. After closing Cube, run `cube permissions --remove` to remove them all before uninstalling, or `cube permissions --remove "D:\Reports"` for one folder.
