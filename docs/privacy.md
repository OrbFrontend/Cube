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

In always-on mode, a new conversation starts without a screenshot or window title. Cube can start looking when the model requests the **computer** tool or you run a desktop action with **Ctrl+R**. A single [`cube agent` task](command-line.md#run-one-task) starts with a screenshot.

When Cube looks, your chosen model receives a screenshot, text read from it, available controls and recent context. Choose **Settings › Capture scope** before you start.

| Scope | What the model can see |
| --- | --- |
| **Active window** (default) | One app window at a time. Background agents have no screen access. |
| **Auto window** | One window at a time and the titles of all open windows while using the screen. Cube can switch windows. Switching windows yourself stops automatic switching until you write again. |
| **Displays** | A full display at a time, starting with the active window’s display. Other apps and notifications on that display can appear too. |

On some Linux Wayland desktops, sharing a window supplies the whole display. Check the sharing prompt. On GNOME, Auto window behaves like Active window for switching apps.

For chat without desktop control, press **Tab**, open **Tools** and turn off **computer**. Leave **shell** off too if you don't want commands accessing files or apps. For file work, see [Work with files only](shell-access.md#work-with-files-only).

**Borrow cursor** is off by default. Enable it if an app ignores clicks or Cube needs to drag something. Cube may move your real pointer when you’re idle. On macOS and Windows, a separate pointer also shows where Cube is aiming.

## Hide sensitive text

In **Settings › Security**, highlight a rule and use **←** or **→** to choose what happens when Cube detects a match on screen.

| Action | Result |
| --- | --- |
| **Redact** | Black out the matching text and continue. |
| **Hold** | Withhold the screen until you hide the matching text, then continue. |
| **Stop** | Pause always-on mode or end a single task. |
| **Off** | Ignore this rule. |

To add a rule, choose **+ Add a rule**. Enter a name, then a regular expression such as `(?i)confidential`. Press **Enter** after each field. Leave **Until** blank for one match, or enter an ending pattern to cover multiple lines. Choose the action for your new rule.

Cube also masks matches from enabled rules in window titles and shell output sent to the model. Small or stylized text can slip through. **Images you attach or ask Cube to open from disk go to the model without redaction.** Check them yourself before sharing.

## Manage saved data

- **Settings › Save sessions** is on by default. Saved conversations can include messages, replies, pasted images, window titles and command output. Cube’s automatic screenshots are excluded. Turn this setting off before a private conversation. Use [`/resume` to delete older sessions](using-cube.md#manage-sessions).
- **Debug mode** separately keeps the last 50 screen views with screenshots, conversations and replies in `looks/`. It’s off in GitHub releases and on in builds from source. Set `CUBE_DEBUG=0` before starting Cube to disable it.
- **Settings and logs** can contain keys, file paths and action details even when session saving is off. Keep the folder private. If you use `cube agent --save`, check the folder you chose for task screenshots too.

| System | Settings and logs |
| --- | --- |
| macOS | `~/Library/Application Support/Cube` |
| Linux | `~/.config/cube` or `$XDG_CONFIG_HOME/cube` |
| Windows | `%APPDATA%\Cube` |

Local settings control what Cube saves on your computer. Check your model provider’s own retention settings for data sent there.
