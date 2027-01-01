[Cube user guide](README.md)

# Work with Cube

Run `cube` to start a conversation. **Enter** sends a message. **Ctrl+R** starts a desktop task in the app named above the message box. **Esc** on the main screen pauses or resumes Cube.

[Send a request](#send-a-request) · [Include files](#include-files) · [Use voice](#speak-to-cube) · [MCP servers](#use-apps-through-mcp-servers) · [Skills](#give-cube-skills) · [Settings](#change-settings-by-asking) · [Review edits](#review-file-changes) · [Manage sessions](#manage-sessions) · [Background agents](#use-background-agents)

## Send a request

### Ask a question

Type your message and press **Enter**. Cube can answer directly or use its enabled tools. If it asks you a question, type your answer and press **Enter**. Press **Esc** to dismiss the question.

**With the default Active window setting, the first window you switch to after a message can go to the model**, even if you only asked a question. For chat without screen access, turn off **Settings › Tools › computer**. [Check what each capture scope shares](privacy.md#choose-what-to-share).

### Work in a specific app

1. Switch to the app and back to Cube. Check the app name above the message box.
2. Type an instruction such as “Add a heading called Trip notes at the top of this document.”
3. Press **Ctrl+R** and let go of the keyboard and mouse. Cube brings the app forward and looks at it. With an empty message box, **Ctrl+R** repeats your last instruction.

With **Active window**, you can also press **Enter** and then switch to the window you mean. To let Cube switch among windows, choose **Auto window**. With **Displays**, Cube looks at the display as it is, so there’s no target app above the box. Move the terminal aside so Cube can reach the app it needs.

### Watch for a change

With **computer** and **idle** enabled, try sending this while a download is running, then switch to the download window.

> Let me know when this download finishes. Leave the file unopened.

Keep Cube running. Check **State** to see whether it’s watching, waiting or ready for your next message. **Desktop notifications** can show replies and approval requests while you work in another app. To end a watch early, ask Cube to stop. Cube can schedule one timed check at a time. A new one replaces the previous one.

## Everyday shortcuts

| Action | Keys |
| --- | --- |
| Open Settings or go back | **Tab** from chat, **Esc** to go back |
| Browse commands or open help | Type `/` or send `/help` |
| Edit a suggested follow-up | Press **→** in the empty message box, then **Enter** when ready |
| Paste an image | **Ctrl+V** or **Alt+V**. You can also drop an image file on the terminal or paste its path. |
| Undo an edit | **Ctrl+Z**. After a [masked paste](privacy.md#paste-keys-and-passwords), this can reveal the original text. |
| Expand an Activity entry | Click it or select it with **↑**. Use **PgUp** and **PgDn** to scroll. |
| Copy text | Drag over the text, or press **Ctrl+O** to copy a selected entry |
| Pause or resume | **Esc** on the main screen or your [desktop shortcut](privacy.md#pause-or-take-over) |
| Quit | **Ctrl+C** or `/exit`. If commands left programs running, **y** stops them, **l** leaves them running and **n** cancels quitting. |

To send a slash command as ordinary text, put a space before the slash.

## Include files

Try `Summarize @notes.txt in three bullets`. Cube reads the file when it processes the message. If you change the file later, mention it again.

**Review the contents first.** An `@` reference can send a file to the model even when **shell** is off or the file is outside your work folder. Images go without redaction. [See how Cube handles attachments](privacy.md#files-you-include).

1. Type `@` and part of a name to search your [work folder](shell-access.md#choose-the-work-folder). In a Git repository, search skips ignored files. You can still type their paths.
2. Choose a result with **↑** or **↓** and press **Tab** to insert it. If the path is already complete, **Enter** sends the message. Selecting a folder opens it. Select it again to include its listing.
3. Finish the message and press **Enter**. Check **Activity** for attachments, truncation or errors.

| What to share | Example |
| --- | --- |
| Text file in the work folder | `@src/main.rs` |
| File with spaces in its name | `@"my notes.txt"` |
| File elsewhere | `@../plan.md`, `@~/notes.txt` or `@D:\Reports\may.txt` on Windows |
| Names of up to 500 items in a folder | `@src/` |
| Image | `@photo.png` |

Cube includes up to 128 KiB of file text per request, less if the conversation has little room left. It marks where text was cut. For non-text files such as PDFs, the model may receive the path and a reason the attachment failed. With **shell** on, it can try to read the file another way.

A path that doesn’t exist stays ordinary text. In answers to Cube’s questions, type the full reference because there’s no picker. Slash commands don’t attach files.

## Speak to Cube

Press **Ctrl+T** and allow microphone access if prompted. The first use downloads about 250 MB for local speech recognition. Wait until Cube is listening, then speak. Pause or press **Ctrl+T** again to finish. Cube sends the transcription as a message or as the answer to an open question. Saying just “stop” while Cube is working pauses it.

Turn on **Settings › Speak replies** to hear replies and questions aloud. Cube uses the system voice by default. If you’ve configured a speech server, it receives the text to read aloud. You can [test the microphone and voice separately](command-line.md#check-voice-and-desktop-access).

## Know when Cube looks and acts

A “look” is a screen check that sends the model a screenshot and available screen details. Cube can check for changes locally between looks. It normally waits for you to stop typing or using the mouse before it acts.

| Setting | Default | When to change it |
| --- | --- | --- |
| **Idle time before desktop actions** | 1.5 s | Increase it if Cube takes over during brief pauses. After 10 seconds of continued activity, Cube drops its planned steps. |
| **Look interval while you’re busy** | 30 s | Increase it for fewer screen checks while you work. Press **←** until **When you pause** to disable periodic looks while busy. |
| **Minimum time between looks** | 3 s | Increase it to space out routine checks. This also sets a lower bound on the busy interval. |

Messages and immediate desktop requests can trigger a check sooner. Once you’re idle, Cube can look right after an action that changed the screen. A new message is queued: Cube finishes the steps it has planned, then reads it. To stop the steps, pause Cube or send just `stop`. Changed settings apply from the next step on. If a shell command is the last thing Cube planned, it keeps running while Cube answers.

### Choose how Cube uses your pointer

Open **Settings › Borrow cursor**.

| Choice | What to expect |
| --- | --- |
| **Off** (default) | Cube leaves your pointer alone. Some apps ignore clicks. Dragging requires pointer access, as do coordinate clicks on Linux. |
| **On** | Cube can move the pointer directly to a target when you’re idle. It can still press accessible controls without moving it. |
| **Human-like** | The pointer travels gradually to each target. Use this when an app needs to see the pointer approach. This takes longer and may trigger menus along the way. |

In **Human-like** mode, a new dialog over a target can prompt another look before the click. Your input can interrupt movement, though Cube may miss it on Wayland. Drags follow straight lines. If Wayland doesn’t report the pointer’s position, the first move can be a jump.

Cube normally returns the pointer when it finishes. Pausing sends it back immediately. If you’ve taken over, Cube leaves it where it is.

### Type with an input method on

Cube temporarily switches off supported input methods while typing. These include IBus and Fcitx 5 on X11, Hyprland and Sway, and Japanese and Traditional Chinese (Taiwan) input methods on Windows. On KDE and GNOME with Wayland, switch to a plain keyboard layout yourself if text comes out wrong.

## Use apps through MCP servers

[Model Context Protocol](https://modelcontextprotocol.io) (MCP) lets Cube call tools provided by apps and services.

1. Turn on **mcp** in **Settings › Tools**. It’s off by default.
2. Select a server or choose **Add a server** and paste its URL, launch command or JSON configuration. Cube also detects servers in your project and in Claude Code, Claude Desktop, Codex, Cursor, VS Code, Windsurf, Gemini CLI and LM Studio.
3. Press **Enter** to test the connection. Testing a local server runs its command. For services that require sign-in, Cube opens your browser.
4. Describe your task in a message. Review any requests to connect or run a tool.

You can also give Cube a server for the current session in a message, such as “Start my MCP server with `python3 server.py` and list its tools.” Ask Cube to save it for future sessions. Signing in also saves the server.

**Local servers run outside the sandbox with your permissions.** Check the command and its source before approving it, especially for project servers. Remote servers receive the arguments Cube sends.

| Server setting | What Cube can do |
| --- | --- |
| **Ask** (default) | Ask before connecting and before each tool call. Approving a connection alone grants no tool access. |
| **Allow** | Connect and run tools without asking. Browser sign-in still requires approval. |
| **Block** | Hide the server from the model and reject its calls. |

When approving a tool call, press **y** for one call, **t** for this tool for the session, or **s** for all tools on this server for the session. Press **n** to decline. Cube and its background agents share these permissions.

Project permissions apply only to that project. If the command, URL or a script named in the command changes, Cube asks again. Cube can’t detect changes to other files the script loads. [YOLO mode](shell-access.md#run-without-limits-yolo-mode) skips MCP approvals, including sign-in. Blocked servers stay blocked.

Track progress in **Activity**. Open a call to inspect its arguments and any saved image paths. You can keep writing while a call runs. Pause Cube to stop it.

### Fix a server that doesn’t work

- **Check the error.** Press **Enter** on the server in **Settings › Tools** or [test it from the terminal](command-line.md#inspect-or-run-mcp-tools).
- **Set the working folder.** By default, servers you add start outside the project. If a server needs project files, add `"cwd": "${workspaceFolder}"` to its configuration.
- **Supply an API key.** In `mcp.json` in Cube’s settings folder, use `env` for commands or `headers` for URLs.

## Change settings by asking

Ask for what you want, such as “Read your replies aloud” or “Raise the budget to $2 an hour.” Cube shows the old and new values. Press **y** to apply them or **n** to decline. Changes take effect right away, apply to later conversations and appear in Settings.

- **Every change asks**, even in [YOLO mode](shell-access.md#run-without-limits-yolo-mode). There’s no session-wide choice.
- **Any setting can change**, including **Shell access**, **YOLO mode** and **Security**. Read those requests carefully.
- **API keys stay hidden.** You can paste a key into your message and ask Cube to save it. The model sees only a placeholder.
- **Some things need Settings.** Delete skills there, and edit security rules there if Cube says a rule hid part of their text.

To turn this off, turn off **settings** in **Settings › Tools**. Background agents and `cube agent` can’t change settings this way. With **Full access** or YOLO mode, shell commands can still edit Cube’s files without this request.

## Give Cube skills

Skills are reusable instructions. Type `/` to pick a skill, then add your own request after its name, as in `/code-review the last commit`. Your request takes priority over the skill. Add a space before `/` to send plain text.

Choose when each skill applies in **Settings › Skills**.

| Mode | What the model receives |
| --- | --- |
| **Off** | Nothing from this skill. |
| **When needed** | The name and description. Cube loads the instructions when the task matches or you use `/name`. |
| **Always** | Up to 8 kB of instructions in every request, including background agents and `cube agent`. |

**safety** defaults to **Always**. **code-review**, **cube-settings**, **research** and **agent-swarm** default to **When needed**. Skills require their tools to be enabled. For example, **code-review** requires **shell** and **agent-swarm** requires **agents**.

The **safety** skill guides the model. [Shell permissions](shell-access.md) and approvals enforce access limits.

### Add or change a skill

- **Create or edit.** Choose **Add a skill** or press **Enter** on an existing skill. Describe when to use it, then write the steps. **Tab** moves between fields, **PgUp** and **PgDn** scroll, and **Ctrl+S** saves. New skills default to **When needed**.
- **Ask Cube.** Send “Make a skill for my weekly report.” Cube shows the whole file, or what changes in it, and saves it [once you approve](#change-settings-by-asking).
- **Import.** Copy an [Agent Skills](https://agentskills.io) folder containing `SKILL.md` into `skills` in Cube’s settings folder. Imported skills start disabled. Read the instructions before enabling them. Cube picks up file edits on your next message.
- **Delete.** Press **Del** to remove the skill folder and all its files. Cube updates preserve edits, renames and deletions of bundled skills.

With **shell** enabled, loading a skill copies its supporting files to the session’s scratch folder. **Shell access** still applies, regardless of the skill’s `allowed-tools` field.

In the YAML header of `SKILL.md`, separate required tools with commas and alternatives with `or`. This example requires **agents** plus either **shell** or **computer**.

```yaml
metadata:
  cube-needs: agents, shell or computer
```

## Follow the model’s reasoning

If the provider shares reasoning, Cube shows it in **Activity** under **thought**. Click the collapsed entry or select it with **↑** to expand it. For a background agent, open its log in `/agents`.

Connected apps can [opt in to reasoning](../examples/README.md#what-cube-sends). Reopening a saved session doesn’t restore the live thought entries. [Reasoning effort](models.md#set-the-reasoning-effort) affects model requests, but a provider can still withhold the text.

## Review file changes

An **edits** entry in **Activity** shows the added and removed lines. Click a long one to see the rest. Use `/diff` to review changes across the session, including background agents. Scroll with **↑**, **↓**, **PgUp** and **PgDn**. Press **Esc** to return.

**Check the coverage before relying on the list.**

- Cube’s own edit tool reports changes on all three systems, including edits outside the project.
- Shell command changes appear only on Linux when tracking is available. Cube skips Git-ignored files and files outside the project. Concurrent edits by you or other programs may appear. Without Git, a command that changes more than five files gets a summary.
- Desktop edits can fall outside this view. Use your editor or version control to check the actual files. In a Git repository, `git status` also shows untracked files.

Files restored to their original state drop out of `/diff`. Cube can omit lines for binary files, files over 1 MiB or sensitive files and for generated files changed by commands. It limits long diffs to 200 lines per file and 800 per command. [Saved sessions](privacy.md#manage-saved-data) can include these lines.

## Manage sessions

Running `cube` starts a new conversation. By default, Cube saves it on this computer after the first message. Use `/cd` **before** that message to pick a work folder.

| Goal | How |
| --- | --- |
| Continue a session | Type `/resume` or press **Ctrl+S**. Search by typing, choose with **↑** or **↓** and press **Enter**. Press **Esc** on the main screen to resume if paused. |
| Rename or delete | In the session list, press **Ctrl+R** to rename or **Del** to delete. **y** deletes the session and its scratch files. **k**, when offered, keeps those files. **n** or **Esc** cancels. |
| Start fresh | Type `/clear` or press **Ctrl+L**. Saved sessions remain available. With **Save sessions** off, switching away can lose the current conversation. |
| Retry a message | Type `/rewind`, select your message and press **Enter**. Cube starts a new session just before that message and puts it back in the box to edit. |
| Shorten a long conversation | Use `/compact` with an optional focus, such as `/compact keep the filenames and decisions`. You can’t rewind to messages already summarized. |

**Rewinding or deleting a session doesn’t undo changes to files or apps.** Opening a session already in use moves it here. The other instance stops work on that session, including any running command.

## Use background agents

1. Open **Settings › Tools** and turn on **agents**. It’s off by default.
2. Enable [**shell**](shell-access.md) for commands and file edits. For desktop work, enable **computer** and choose **Auto window** or **Displays**. With **Active window**, only the main Cube can use the screen.
3. Describe the split. For example, “Have one agent summarize the notes and another check the draft against the checklist. Use at most two agents.”
4. Type `/agents` to see progress, context use, turns and reported cost. Select an agent and press **Enter** for its log or **Ctrl+D** to stop it.

Agents share shell approvals and make [separate model requests](models.md#manage-costs). Commands can run concurrently. Agents take turns on the desktop, with you and then the main Cube getting priority.

An agent can start other agents, up to 128 running at once across the group. Results go back to the agent that requested them or to the next active parent. Cube reports back to you. Stopping an agent also stops its children. Quitting or switching sessions stops them all.

If an agent spends about 3 minutes only waiting, such as for another agent’s file, Cube tells the agent it works for and notes it in **Activity**. It isn’t stopped automatically, because a slow download can look the same. On macOS and Windows, Cube notices only agents that wait for a reply.

### Give an agent its own copy of a repository

Agents normally share your work folder. For overlapping edits in Git, ask “Give each agent its own worktree.” This requires **shell**. A [worktree](https://git-scm.com/docs/git-worktree) gives the agent a separate checkout and branch.

- Cube creates `.cube/worktrees/NAME` at the repository root on branch `NAME`. It starts at your last commit. **Uncommitted changes won’t be there.**
- Under the default sandbox, the agent can edit its worktree and Git data and read your checkout. Its child agents use the same worktree. If the worktree is missing or damaged, the agent loses default write access.
- Review and merge the branch to bring the changes into your checkout. If you interrupted setup, check for an incomplete worktree first.
- Worktrees remain after the session. After merging, ask Cube to clean up or run `git worktree remove .cube/worktrees/NAME` followed by `git branch -d NAME`, replacing `NAME` with the actual branch name.
