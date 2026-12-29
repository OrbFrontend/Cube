[Cube user guide](README.md)

# Work with Cube

Run `cube` in a terminal. Type a message and press **Enter**. You can ask a question, give Cube a task, or ask it to watch for a change. Try this with a download in progress.

> Let me know when the current download finishes. Leave the file unopened.

Keep Cube running while you work. Turn on **Settings › Desktop notifications** to get replies and approval requests while another app has focus.

## Send a request

| To… | Do this |
| --- | --- |
| Act in a particular app now | Switch to the app and back to Cube. Check the target above the message box, type the request and press **Ctrl+R**. With an empty box, this runs your last instruction. With **Displays**, no target is shown: Cube looks at the display as it is. |
| Ask about a window, such as “sort these files” | With **Active window**, the default [capture scope](privacy.md#choose-what-to-share), send the message, then switch to the window. Cube looks at it right away. |
| Include a file or folder | Type `@` and part of its name, then press **Enter** to choose it. See [Include files](#include-files). |
| Attach an image | Press **Ctrl+V** or **Alt+V**, drop an image file on the terminal, or paste its path. Check the image for private details before sending. |
| Include a key or password | Paste it. Cube hides it from the model and asks you before a command uses it. See [Paste keys and passwords](privacy.md#paste-keys-and-passwords). |
| Use a suggestion | Press **→** in the empty message box after a reply. Edit the suggestion and press **Enter** to send it. |
| Answer a question | Type the answer and press **Enter**. Press **Esc** to cancel the question. |
| See more of an entry | Cube’s replies always show in full. Click any other entry that is cut, or select it with **↑**, to expand it. **Ctrl+O** copies the selected entry, a reply too. **PgUp** and **PgDn** scroll the activity log. |
| See what changed in your files | Open an **edits** entry in **Activity**, or type `/diff`. See [Review file changes](#review-file-changes). |
| Open settings or help | Press **Tab** for Settings or type `/help` for commands and keys. **Esc** goes back. |
| Follow the model’s reasoning | Watch the end of **Activity** while Cube is thinking. See [Follow the model’s reasoning](#follow-the-models-reasoning). |
| Pause or resume | Press **Esc** on the main screen or use the [desktop shortcut](privacy.md#pause-or-take-over). |
| Quit | Press **Ctrl+C** or type `/exit`. If Cube asks about commands left running, review the list: **y** stops them, **l** leaves them running and **n** cancels. |

While it works, Cube can comment and carry on. Once a reply comes without a next step, it’s your turn: Cube gives the screen back and waits for your message. If you asked it to watch something or set a reminder, that goes on until it’s done. To stop one sooner, ask Cube to cancel it.

If you want Cube to switch between apps on its own, choose **Settings › Capture scope › Auto window** or **Displays**. With **Displays**, Cube doesn’t bring back the app you were in. It looks at the display, clicks the app it needs and leaves that app in front. It can’t type into its own terminal, so if the terminal covers the whole display, make room for the other apps first. Check [what each scope shares](privacy.md#choose-what-to-share) first.

## Include files

Name a file with `@` in your message, and Cube gets its contents along with it, without running a command. This works with the shell off too.

1. Type `@` and part of the file’s name, for example `explain @main`. Cube searches the [work folder](shell-access.md#choose-the-work-folder) and lists what fits. In a Git repository, files that Git ignores are left out of the search.
2. Choose a file with **↑** and **↓** and press **Enter** or **Tab**. Choosing a folder looks inside it. Choose the same folder again to include the folder itself.
3. Finish your message and press **Enter**. **Activity** shows what was attached, such as `Attached src/main.rs (120 lines)`, or why it couldn’t be.

You can also type a path, and the list completes it. This finds files that the search leaves out, too.

| To include… | Type |
| --- | --- |
| A file in the work folder | `@src/main.rs` |
| A file elsewhere, from the work folder | `@../plan.md` |
| A file anywhere | `@/etc/hosts` or `@~/notes.txt` (on Windows also `@D:\Reports\may.txt`) |
| A name with spaces | `@"my notes.txt"`. The list adds the quotes. |
| The names of what is in a folder | `@src/` |
| An image | `@photo.png` |

**The contents go to your model provider, wherever the file is**, and stay in the conversation. Check [what to share](privacy.md#files-you-include) first. Cube reads the file when it gets to your message, so it sees the latest version. If you change the file later, name it again.

One message can include about 128 KB of text, or less if the conversation has little room left. A longer file is cut, and Cube is told where. PDFs and other files that aren’t plain text are not attached, but Cube learns their path and can open them with the [shell](shell-access.md) if it’s on. If nothing has that name, the `@` stays ordinary text.

In an answer to a question of Cube’s, `@` works the same but there is no list, so type the whole path. The text after a slash command takes no files.

## Know when Cube looks and acts

Cube only looks at your screen during a desktop task or while it watches something for you. With **Active window**, it also looks once, right away, at [the first window you go to after each message](privacy.md#the-window-you-go-to-after-a-message). **State** on the main screen says what it is waiting for, with a countdown if there is a set time. These settings control the timing.

| Setting | Default | What it does |
| --- | --- | --- |
| **Idle time before desktop actions** | 1.5 s | How long you have to stop typing or using the mouse before Cube acts. If you don’t within 10 seconds, it drops the steps it had planned. A message you send meanwhile drops them at once, and Cube answers it. If Cube wants to go back to an app while you’re busy in its window, it waits the same way, then brings the app to the front. It normally waits as long before it looks, too. |
| **Look interval while you’re busy** | 30 s | If you don’t stop, Cube can still look this often. It still waits for you to stop before it acts. Press **←** until it says **When you pause** to turn these looks off. |
| **Minimum time between looks** | 3 s | The shortest time between two looks. If this is longer than the interval above, it counts for both, and Settings shows it for both. |

Between looks, Cube checks for changes on your computer, without sending anything to the model. If nothing changed, there is usually no look. Once you’re idle, Cube looks right after a step that changed the screen, without waiting for the minimum time. Cube reads your messages right away, whatever these settings say, unless it is paused or on hold. If a request to the model fails, the next try waits for the minimum time.

### Choose how Cube uses your pointer

**Settings › Borrow cursor** has three choices:

- **Off** (default): Cube never moves your pointer. Some apps ignore its clicks, and it can’t drag. On Linux it can’t click a point either.
- **On**: Cube moves your pointer when you’re idle. It jumps straight to its target.
- **Human-like**: the pointer travels there the way a hand would take it. Choose this if an app or game needs to see the pointer arrive.

**Human-like** differs from **On** in a few ways:

- Each click, scroll, hover or drag in a new place takes about half a second to a little over a second longer.
- Clicks always use your pointer. With **On**, Cube presses many buttons through accessibility without moving it.
- The pointer passes over what lies between, so a menu that opens on hover can open or close on the way. If that keeps happening, choose **On**.
- If a dialog or menu comes up at the target on the way, Cube doesn’t click it. It looks again first.
- If you use the mouse or keyboard while the pointer is on its way, it stops and nothing is clicked. Cube can’t notice this on Wayland.

When Cube is done, the pointer travels back to where you had it. If you pause Cube, it jumps back at once. If you used the mouse or keyboard meanwhile, it stays where it is.

While Cube drags something, the pointer keeps to a straight line, so drawn lines stay straight. On Wayland desktops that don’t tell Cube where the pointer is, its first move is a jump.

### Type with an input method on

If you write Chinese, Japanese or another language with an input method, Cube turns it off while it types and on again right after, so the text arrives as written. This works with IBus and Fcitx 5 on X11, Hyprland and Sway, and with the Japanese and Traditional Chinese (Taiwan) input methods on Windows. On KDE and GNOME with Wayland it stays on: switch to a plain keyboard yourself if typed text comes out wrong.

## Follow the model’s reasoning

While the model works on its next step, the newest lines of its reasoning appear at the end of **Activity**, marked **thought**. When it finishes, they shrink to one line. Click that line or select it with **↑** to read all of it, and press **Ctrl+O** to copy it.

Reasoning only shows in the `cube` window. Connected apps don’t receive it, and it isn’t listed again when you reopen a session. For a background agent, open its log in `/agents`.

If nothing appears, the model may not be reasoning, or its provider may keep the text to itself. Try a higher **Reasoning effort** in **Settings › Model**. Many Claude models on the Anthropic endpoint leave the text out unless you ask for a summary. For those that support adaptive thinking, enter this under **Extra fields**.

```json
{"thinking": {"type": "adaptive", "display": "summarized"}}
```

## Review file changes

When Cube changes files in your project, **Activity** shows an **edits** entry with the lines added and removed, such as `changed src/main.rs +12 −3`. Click it, or select it with **↑**, to see the lines themselves: added in green, removed in red. **Ctrl+O** copies them.

Type `/diff` to see all changes of this session in one place, by file, with those of background agents. Scroll with **↑**, **↓**, **PgUp** and **PgDn**, and press **Esc** to go back. A file that is back to how it was before Cube changed it is left out. `/diff` shows each change Cube saw being made, so changes you had already made before the session aren’t in it.

What you see depends on how the file was changed:

- **With Cube’s edit tool:** always shown, on every system, also for files outside the project.
- **By a shell command:** Linux only. On macOS and Windows, Cube can’t see which files a command changes, so check with a tool such as `git diff`. Changes you or another program make to the same file while the command runs can show up too.

Commands’ changes are shown only for files in the project. What Git ignores, such as build output, is left out. Without a Git repository, Cube can’t tell your files from downloaded ones, so if a command changes more than five files, you only see their names and counts.

Some files show their name and why there are no lines: binary files, files over 1 MB, files that usually hold secrets, such as `.env`, and, after commands, lock files, minified and generated code. Long diffs stop after 200 lines per file and 800 per command, and say how many changed lines are left out.

If sessions are saved, these lines are saved with them. See [Manage saved data](privacy.md#manage-saved-data).

## Speak to Cube

Press **Ctrl+T** and allow microphone access if prompted. The first use downloads about 250 MB for speech recognition. Wait until Cube is listening, then speak. Pause or press **Ctrl+T** again to finish. Cube transcribes your speech locally and sends the text as your message.

Turn on **Settings › Speak replies** to hear replies and questions aloud. To test the microphone and voice separately, use [the voice commands](command-line.md#check-voice-and-desktop-access).

## Manage sessions

Each time you start `cube`, you get a new conversation. By default Cube saves it on this computer once you send a message.

- **Continue a conversation.** Type `/resume` or press **Ctrl+S**. Type to search, use **↑** and **↓** to choose a session, then press **Enter**. Opening a session in use by another Cube moves it here.
- **Rename or delete a session.** In that list, press **Ctrl+R** to rename or **Del** to delete. Cube asks first: press **y** to delete the session with its files, or **k**, offered if it has any, to keep them. **n** or **Esc** cancels.
- **Start over.** Type `/clear` or press **Ctrl+L**. Previously saved sessions remain available. With **Settings › Save sessions** off, the conversation would be lost, so Cube asks before you clear it, rewind it or open another.
- **Try a different instruction.** Type `/rewind`, choose one of your messages and press **Enter**. Cube starts a new conversation just before that message and puts it back in the box for editing. **Rewinding leaves changes to apps and files in place.** The model is told that you went back only if something may have been changed since that message. Cube also warns the model if a command had unrestricted network or desktop access, connected through Cube’s proxy, or left changes Cube couldn’t rule out.
- **Make room in a long conversation.** Type `/compact` and optionally say what to keep, for example `/compact keep the filenames and decisions`. You can only rewind to messages that haven't already been summarized.

Before the first message, use `/cd` to choose a [work folder](shell-access.md#choose-the-work-folder). Use `/model` to [switch models](models.md). Type `/` to browse all commands. Start a message with a space to send a slash command as plain text.

## Use background agents

You can ask Cube to divide a job among background agents. For example, ask one to summarize a folder of notes while another checks a draft against a checklist. Agents can start agents of their own for parts of their task. Cube decides how many to start. At most 128 run at once, counting all of them, whoever started them. An agent that can’t start another is told why, and carries on without it. More agents can cost more, so if you want fewer, say so in your message: “Use at most three agents.”

1. Press **Tab** and open **Tools**. Turn on **agents** with **Enter**.
2. Give the agents something they can use. Enable [shell](shell-access.md) for files and commands. For desktop work, enable **computer** and choose **Auto window** or **Displays** under **Capture scope**. With **Active window**, only the main Cube can use the screen.
3. Return to chat and describe what to delegate. Shell commands can run at the same time. Agents take turns on the desktop, with you and then the main Cube getting priority.
4. Type `/agents` to see what each one is doing, how full its context is, and its turns and cost. The main **Activity** panel shows only when agents start, finish, send a message or hit an error. Select an agent and press **Enter** for its log or **Ctrl+D** to stop it. The log counts the files each command touched, and lists them if there are 20 or fewer. Cube reports the results in chat.

An agent’s result goes to whoever started it, and the main Cube reports to you. If that agent ends before reading a result, the result goes to the next agent above it that is still working, or to the main Cube. If you stop an agent, those it started stop too.

### Give an agent its own copy of a repository

Agents share your work folder, so two that change the same files can get in each other’s way. In a Git repository, Cube can give an agent a [worktree](https://git-scm.com/docs/git-worktree) instead: a separate checkout on a new branch. Cube decides when that’s worth it and picks the name. You can ask for it: “Give each agent its own worktree.” This needs the [shell](shell-access.md).

- The worktree is in `.cube/worktrees/NAME` at the top of the repository, on a branch called `NAME`. Git ignores the `.cube` folder.
- It starts from your last commit. **Changes you haven’t committed aren’t in it.**
- The agent can change its worktree and commit there. In the sandbox, it can read your own checkout but not change it without asking. Agents it starts work in the same worktree.
- If the worktree is deleted or damaged, or you reopen the session with Cube in another folder, the sandbox lets the agent change nothing without asking. It never opens your own checkout instead.
- If you pause while Cube makes a worktree, an incomplete one can stay behind, with files that look deleted. Ask Cube to remove it.
- Your files stay as they are until the branch is merged. Ask Cube to merge it, or do it yourself.
- Cube doesn’t remove worktrees by itself. Ask it to, or run `git worktree remove .cube/worktrees/NAME`, then `git branch -d NAME`.

Quitting or switching sessions stops the agents. They share the session’s shell approvals and make their own [model requests](models.md#manage-costs).
