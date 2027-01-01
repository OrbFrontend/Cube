[Cube user guide](README.md)

# Privacy and desktop control

**Cube can click, type and submit forms without asking first.** Stay nearby, close private windows and sign out of accounts you don’t want it to use. For stronger separation, run Cube under another user account or in a virtual machine.

## Pause or take over

Click or press a key to interrupt desktop actions. Cube can act again once you’re idle. **To keep Cube paused, press Esc on the main screen.** Press it again to resume. An open menu or question takes **Esc** first. Sending just `stop` while Cube, a command or an agent is working also pauses. Cube reads that message once you resume.

| System | Pause or resume from another app | Cancel a single `cube agent` task |
| --- | --- | --- |
| macOS | Tap **right Option** twice | **Esc** |
| Linux | Use the shortcut configured by `cube setup` or run `cube pause` | Use the shortcut. **Esc** also works on X11. |
| Windows | Tap **right Ctrl** twice | **Esc** |

Pausing cancels the current model request, closes open questions and approvals, and stops desktop actions before the next step. Check the app before resuming. Actions already taken stay in effect.

## Choose what to share

For a new `cube` or `cube ambient` conversation, press **Tab** and open **Tools** before your first message. Settings carry over between conversations.

| If you want to… | Choose these settings |
| --- | --- |
| Chat without desktop or command access | Turn off **computer** and **shell**. [Attachments](#files-you-include) still work. |
| Work with files without automatic screenshots | Turn off **computer** and follow the [shell-only setup](shell-access.md#work-with-files-only). |
| Let Cube see and control apps | Leave **computer** on and choose **Capture scope** below. |

**`cube agent` always starts with desktop access** and takes a screenshot for the task. See [Run one task](command-line.md#run-one-task).

### Capture scope

An ongoing conversation starts without a screenshot or window title. Cube can look when the model requests desktop access, when you press **Ctrl+R**, or when you show it a window as described below. A look can send the model a screenshot, recognized text, available controls and recent context.

| Scope | What the model can see |
| --- | --- |
| **Active window** (default) | One window at a time, including the first window you visit after a message. Background agents can’t use the screen. |
| **Auto window** | One window at a time, plus titles of other open windows during screen use. Cube and background agents can request app names and window IDs to choose a window. Switching windows yourself stops automatic switching until you write again. |
| **Displays** | A full display at a time, starting with the active window’s display. Other apps and notifications can appear, including Cube’s own terminal on Linux and Windows. |

On some Wayland desktops, window sharing supplies a whole display. Check the sharing prompt. On GNOME, **Auto window** behaves like **Active window** for switching and the first look after a message.

### The window you go to after a message

With **Active window**, you can send “Summarize this document” and switch to the document. Cube can immediately send that window to the model. This happens once per message or answer, **even for a question unrelated to the screen**. If another app is already in front when you send a voice request, that app can be the one shared.

To visit a private window, pause Cube first and leave that window before resuming. The pending look can happen when you resume. To prevent automatic looks, turn off **computer**. If a **Hold** rule matches the window, Cube skips this initial look and tells the model why.

### Earlier messages and connected apps

Turning off **computer** removes previous automatic screenshots, window listings and computer calls from new model requests. Turning it back on can make retained views available again. Messages, summaries, attachments and tool results can still contain earlier information. Use `/clear` to start a fresh conversation.

- **Suggest messages** is on by default. The terminal can send your latest message and Cube’s visible reply in a separate request for a suggested follow-up. It leaves out attachments, images, tool definitions and the rest of the chat.
- **Desktop notifications** can display replies and approval requests outside Cube. Turn them off in Settings if others can see your screen.
- [Connected apps](../examples/README.md) running under your account can read activity, change settings and approve commands. Only run clients you trust.
- [MCP servers](using-cube.md#use-apps-through-mcp-servers) receive tool arguments. Cube applies security rules to text before sending results to the model. Those rules can’t redact images.
- The model receives the descriptions of [skills](using-cube.md#give-cube-skills) set to **When needed** and the instructions of any skill Cube loads. Keep private details out of both.
- When you ask about or change [settings](using-cube.md#change-settings-by-asking), the model can read them, including endpoints, allowed paths and hosts, and your own security rules. It never receives saved API keys.
- [Background agents](models.md#set-a-different-model-for-background-agents) can use a different model provider. Check **Subagent model** before delegating private work.

## Hide sensitive text

In **Settings › Security**, highlight a rule and use **←** or **→** to choose how Cube responds to a match on screen.

| Action | What happens |
| --- | --- |
| **Redact** | Cube blacks out the matching text and continues. |
| **Hold** | Cube withholds the view until you hide the matching text, then continues. |
| **Stop** | Cube pauses an ongoing conversation or ends a single task. |
| **Off** | Cube ignores this rule. |

To create a rule, choose **+ Add a rule**. Enter a name and a regular expression, such as `(?i)confidential`. Press **Enter** after each field. Leave **Until** blank for a single match or enter an ending pattern for a range of lines. Choose the action.

Enabled rules also mask matching text in window titles and command output sent to the model. **Detection can miss text**, especially if it’s small or stylized. Images you attach or open from disk bypass screen redaction.

## Files you include

[An `@` reference](using-cube.md#include-files) can send text, a folder listing or an image to the model. It works outside the work folder and with **shell** off. Cube excludes its own settings and masks text that matches enabled rules. Check the file yourself, especially if it contains credentials. Images go to the model without redaction.

Saved conversations can include the attachment’s contents. Review pasted messages for unintended `@` references before sending.

## Paste keys and passwords

Enter provider keys in **Settings › Model › API key**. Avoid putting passwords in chat, images or command-line arguments. Your terminal can retain the original `cube agent` goal in its history.

When Cube recognizes a secret in a message, it substitutes a name such as `$CUBE_SECRET_GITHUB_TOKEN_7F3K` before saving or sending it. The same protection applies to answers, drafts, `/compact` instructions, session names and single-task goals.

- **After pasting**, check the message box for substitutions. **Ctrl+Z** can undo masking and expose the original value. Typed secrets are checked when you press **Enter**.
- **Detection has limits.** Cube looks for enabled security patterns, labeled values such as `DB_PASSWORD=…` and long random-looking strings. Short, unlabeled passwords and hexadecimal values can slip through.
- **Before a shell command uses a hidden value**, Cube shows the command and asks each time, even with session-wide approval or YOLO mode. The command can save the secret or send it anywhere it can connect. Read it carefully.
- **Scripts get a hidden value** only through a command that names it. The approval lists the scripts Cube found in the command, and they can use the value too. If Cube sees that a script needs a hidden value the command doesn’t name, it won’t run the command. It can miss scripts that other programs start, such as `make`.
- **Afterward**, Cube tries to mask the value, fragments and common encodings in command output. It keeps the original value in memory until it quits. After restarting, old placeholders no longer work. Cube can’t type a hidden value into an app for you.

If you discover an exposed key in an older session, replace the key and [delete the session](using-cube.md#manage-sessions).

## Manage saved data

| Data | What to check |
| --- | --- |
| Conversations | **Save sessions** is on by default. Sessions can contain messages, replies, attached files and images, window titles, command output and [changed lines](using-cube.md#review-file-changes). Automatic screenshots are excluded. Saved model context can retain reasoning even when the visible **thought** entries disappear. Turn saving off before a private conversation. Delete existing sessions through `/resume`. |
| Debug captures | Debug mode keeps the last 50 looks, including screenshots, conversations and replies, in `looks/`. It’s off in GitHub releases and on in source builds by default. Set `CUBE_DEBUG=0` before startup to disable it. |
| Manual screenshots | `cube agent --save` and `cube shot` write to the location you choose. Check those folders separately. |
| Settings and logs | Settings can contain keys. Logs can include paths and action details even with session saving off. Keep the folder private. |

| System | Settings and logs folder |
| --- | --- |
| macOS | `~/Library/Application Support/Cube` |
| Linux | `$XDG_CONFIG_HOME/cube` or `~/.config/cube` |
| Windows | `%APPDATA%\Cube` |

Deleting local data doesn’t remove information already sent to a provider. Check the provider’s retention settings separately.
