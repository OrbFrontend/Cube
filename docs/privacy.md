[Cube user guide](README.md)

# Privacy and desktop control

**Cube can click, type and submit forms without asking first.** Stay nearby while it works. Close private windows and sign out of accounts you don’t want it to use. For a separate desktop and files, run Cube in a virtual machine or under another user account.

## Pause or take over

Click or press a key to interrupt desktop actions. Cube can act again once you’re idle. To keep it paused, press **Esc** on Cube’s main screen. Press **Esc** there again to resume. An open menu or question takes **Esc** first.

| System | Pause or resume from another app | Cancel a single `cube agent` task |
| --- | --- | --- |
| macOS | Tap **right Option** twice | **Esc** |
| Linux | Use the desktop shortcut configured by `cube setup`, or run `cube pause` | Use the desktop shortcut. **Esc** also works on X11. |
| Windows | Tap **right Ctrl** twice | **Esc** |

Pausing closes open requests and stops desktop actions before the next step. It won’t undo actions already taken. Verify what happened in the app before resuming. To give yourself more time between typing and Cube taking over, increase **Settings › Idle time before desktop actions**.

## Choose what to share

In always-on mode, a new conversation starts without a screenshot or window title. Cube can start looking when the model requests the **computer** tool or you run a desktop action with **Ctrl+R**. With **Active window**, Cube also looks once at [the first window you go to after each message](#the-window-you-go-to-after-a-message). A single [`cube agent` task](command-line.md#run-one-task) starts with a screenshot.

When Cube looks, your chosen model receives a screenshot, text read from it, available controls and recent context. Choose **Settings › Capture scope** before you start.

| Scope | What the model can see |
| --- | --- |
| **Active window** (default) | One app window at a time, including the first one you go to after each message. Background agents have no screen access. |
| **Auto window** | One window at a time and the titles of other open windows while using the screen. Before looking, Cube or a background agent can request a list of app names and window IDs to choose a window. Switching windows yourself stops automatic switching until you write again. |
| **Displays** | A full display at a time, starting with the active window’s display. Other apps and notifications on that display can appear too. Cube looks even while its own terminal is in front. On Linux and Windows the terminal is in the picture too, with whatever it shows. |

On some Linux Wayland desktops, sharing a window supplies the whole display. Check the sharing prompt. On GNOME, Auto window behaves like Active window for switching apps.

### The window you go to after a message

With **Active window**, you can write “sort these files” and then switch to your file manager. Cube sends that window to the model as soon as you switch, so it knows which files you mean.

This happens once for each message or answer you send, **even if the message has nothing to do with the screen**. If an app is already in front when you write, for example when you speak to Cube, that app’s window is sent. Other windows you go to afterwards aren’t.

Before you switch to a private window, pause Cube with **Esc**, and leave that window before you resume: the look comes then. To prevent these looks, choose another scope or turn off **computer** in **Tools**. On GNOME, **Auto window** makes them too. If the text on screen matches a **Hold** rule, Cube skips this look and tells the model why.

For chat without desktop control, press **Tab**, open **Tools** and turn off **computer**. Leave **shell** off too if you don't want commands accessing files or apps. For file work, see [Work with files only](shell-access.md#work-with-files-only).

While **computer** is off, Cube omits earlier automatic screenshots, window listings and computer calls from new model requests. Switching it back on can make retained views available again. Messages, attachments, summaries and other tool results can still contain information from earlier work. Start a new conversation to leave that history behind.

With **Suggest messages** enabled, Cube sends the latest chat message and the visible reply in a separate request to draft a follow-up. It leaves out the rest of the conversation, attached files, images and tool definitions for desktop and shell actions. You decide whether to send the draft.

**Borrow cursor** is off by default. Enable it if an app ignores clicks or Cube needs to drag something. Cube may move your real pointer when you’re idle. On macOS and Windows, a separate pointer also shows where Cube is aiming.

**Human-like** also moves your real pointer, [the way a hand would](using-cube.md#choose-how-cube-uses-your-pointer).

## Hide sensitive text

In **Settings › Security**, highlight a rule and use **←** or **→** to choose what happens when Cube detects a match on screen.

| Action | Result |
| --- | --- |
| **Redact** | Black out the matching text and continue. |
| **Hold** | Withhold the screen until you hide the matching text, then continue. |
| **Stop** | Pause always-on mode or end a single task. |
| **Off** | Ignore this rule. |

To add a rule, choose **+ Add a rule**. Enter a name, then a regular expression such as `(?i)confidential`. Press **Enter** after each field. Leave **Until** blank for one match, or enter an ending pattern to cover multiple lines. Choose the action for your new rule.

Cube also masks matches from enabled rules in window titles and shell output sent to the model, and [hides them in your messages](#paste-keys-and-passwords). Small or stylized text can slip through. **Images you attach or ask Cube to open from disk go to the model without redaction.** Check them yourself before sharing.

## Files you include

When you [name a file with `@`](using-cube.md#include-files), its text goes to the model as part of your message, even if it is outside the work folder and shell access is off. Matches of your enabled security rules are masked, but Cube can’t recognize every secret, so check files such as `.env` before you include them. Images go without redaction. Cube never sends its own settings this way, as they can hold your keys.

If sessions are saved, the contents are saved with them.

## Paste keys and passwords

When you paste or type a secret in a message, Cube replaces it with a name such as `$CUBE_SECRET_GITHUB_TOKEN_7F3K` before saving or sending the message. The model and the saved session get the name. This is automatic, and also covers answers to Cube’s questions, drafts, `/compact` instructions, session names and `cube agent` goals.

Cube hides:

- Text matching a rule in **Settings › Security** that isn’t **Off**, including your own rules. The built-in rules cover private keys and tokens from common services.
- Values that the text around them identifies, such as `DB_PASSWORD=…`, `Authorization: Bearer …`, `postgres://user:…@host` or “my password is …”.
- Long random-looking text. Commit hashes, UUIDs and other hexadecimal text stay visible unless a word such as `token` or `password` introduces them.

**Check the message before you send it.** After a paste, the message box shows what was hidden. Press **Ctrl+Z** once to show the text again and send it as it is. A secret you type is hidden when you press **Enter**.

If a command needs the secret, Cube asks you first and shows the command. **Allow once** gives the value to that command only. Cube asks every time, even after **Allow all this session** or with every permission on **Allow**. Cube then removes the value from the output the model reads, including parts of it and common encodings such as Base64.

Know the limits:

- **A command you allow can do anything with the secret**, including saving it to a file or sending it to a website. Read the command before you press **y**.
- Detection can miss a secret, especially a short password with nothing around it that identifies it. Write it as `password="…"`, with quotes, so Cube recognizes it. It needs at least four characters.
- Cube keeps the values in memory until it quits. After a restart, paste the secret again. A command that uses an old name won’t run.
- Pasted images aren’t checked. Cube can’t type a hidden secret into an app for you.
- A goal passed to `cube agent` can stay in your terminal’s own history.
- Sessions saved by earlier versions can still contain secrets. Delete those sessions with `/resume` and replace the keys.

## Manage saved data

- **Settings › Save sessions** is on by default. Saved conversations can include messages, replies, pasted images, [files you included](#files-you-include), window titles, command output and the lines Cube [changed in your files](using-cube.md#review-file-changes). In those lines, Cube hides what your security rules find and the secrets you pasted, but it can’t recognize every secret. Cube’s automatic screenshots are excluded. Turn this setting off before a private conversation. Use [`/resume` to delete older sessions](using-cube.md#manage-sessions).
- **Debug mode** separately keeps the last 50 screen views with screenshots, conversations and replies in `looks/`. It’s off in GitHub releases and on in builds from source. Set `CUBE_DEBUG=0` before starting Cube to disable it.
- **Settings and logs** can contain keys, file paths and action details even when session saving is off. Keep the folder private. If you use `cube agent --save`, check the folder you chose for task screenshots too.

| System | Settings and logs |
| --- | --- |
| macOS | `~/Library/Application Support/Cube` |
| Linux | `~/.config/cube` or `$XDG_CONFIG_HOME/cube` |
| Windows | `%APPDATA%\Cube` |

Local settings control what Cube saves on your computer. Check your model provider’s own retention settings for data sent there.
