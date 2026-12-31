[Cube user guide](README.md)

# Command line

Run these commands in a terminal. Inside Cube’s message box, type `/help` instead. Use `cube --version` to check your installation and `cube --help` for options available on your system.

| Command | What it starts | What happens to the conversation |
| --- | --- | --- |
| `cube` | Interactive terminal with chat, Settings and Activity | Starts a new session |
| `cube ambient` | Ongoing conversation through standard input or a connected app | Continues the last saved session if available |
| `cube agent "goal"` | One desktop task with an initial screenshot | Exits when the task ends |

## Open a conversation

- `cube` and `cube --new` start fresh.
- `cube --resume` opens the session picker.
- `cube sessions` lists saved IDs and titles, most recent first.
- `cube --resume ID` opens a specific session. Replace `ID` with an ID from the list.

When you reopen a conversation with saved messages in the terminal interface, press **Esc** on the main screen to resume from **Paused**. See [Manage sessions](using-cube.md#manage-sessions) for renaming, rewinding and deleting conversations.

## Run one task

**`cube agent` starts with desktop access**, even if you turned off **computer** in Settings. It can switch apps and act without confirmation. For file work without screen access, [use a shell-only conversation](shell-access.md#work-with-files-only).

Save your [endpoint, API key and model](models.md#choose-a-provider) in Settings first. Single tasks ignore model environment variables. Open a non-sensitive document, switch back to the terminal and run this example.

```sh
cube agent --steps 5 "Summarize the visible text in three bullets. Leave the document unchanged."
```

Cube starts with the top app window outside its terminal. Stay nearby. To cancel, press **Esc** on macOS, Windows or X11. On Linux you can also use the desktop shortcut configured by `cube setup`.

| Option | Effect for this task |
| --- | --- |
| `--steps N` | Limit model turns. The default is 15. One turn can include several actions. |
| `--model ID` | Use another model at the saved endpoint. |
| `--screen` | Capture a full display at a time, including other visible apps. |
| `--allow-cursor` | Let Cube move your pointer. |
| `--human-cursor` | Enable pointer movement with [slower, gradual motion](using-cube.md#choose-how-cube-uses-your-pointer). |
| `--save DIR` | Save task screenshots in the specified folder. Keep it private. |
| `--code` | Enable [shell commands, file edits and opening images](shell-access.md) alongside desktop access. |
| `--workdir DIR` | With `--code`, start commands in this folder. Cube creates it if needed. |
| `--mcp` | Enable [MCP](using-cube.md#use-apps-through-mcp-servers) for this task even if **mcp** is off. Server permissions still apply. |
| `--allow LIST` | With `--code`, override the listed shell permissions to **Allow** for this task. |

`cube agent` loads only [skills](using-cube.md#give-cube-skills) set to **Always**.

For example, to give Cube a folder for a report and use your saved shell permissions, run the following command.

```sh
cube agent --code --workdir ./reports "Save a summary of the open document as summary.txt in the work folder."
```

The starting folder can be part of a [larger writable Git repository](shell-access.md#choose-the-work-folder). Saved [YOLO mode](shell-access.md#run-without-limits-yolo-mode) also applies to `--code`. For `--allow`, use a comma-separated list of `write`, `read`, `network`, `desktop` and `env`. A grant like `--allow read,network` lets commands read personal files and send them over the network.

## Inspect or run MCP tools

`cube mcp` lists servers and their access settings. Replace `SERVER` with a name, URL or quoted launch command and `TOOL` with a tool name.

| Command | Action |
| --- | --- |
| `cube mcp SERVER` | Connect and list tools. |
| `cube mcp SERVER TOOL` | Show the tool’s description and input schema. |
| `cube mcp SERVER TOOL '{}'` | Run the tool with no arguments. Replace `'{}'` with a quoted JSON object to pass inputs. |

**Direct `cube mcp` commands bypass the model’s server permissions and approval prompts.** Check the server before connecting. Local servers run with your permissions.

## Run without the terminal interface

```sh
cube ambient --new "Let me know when the download finishes."
```

Omit `--new` to continue the last session, or use `--resume ID` for a specific one. Add `--paused` to start paused when there are saved messages.

Send one message per line on standard input. Activity goes to standard error. While a question or approval is open, the next line answers it. For an approval, enter just one of the [keys offered](shell-access.md#answer-a-request). Slash commands only work in the interactive terminal.

Closing standard input leaves `cube ambient` running for connected apps. If your app should own the process and end it when its input pipe closes, use [`cube ambient --app`](../examples/README.md#shipping-cube-inside-your-app).

## Check voice and desktop access

| Command | What it checks |
| --- | --- |
| `cube setup` | Desktop permissions on Linux and Windows. See [system setup](getting-started.md#enable-desktop-access) for macOS. |
| `cube ax trust` | Accessibility access |
| `cube displays` | Display numbers for screenshots |
| `cube shot --display 1 check.jpg` | Saves a screenshot of display 1. Close private windows first and use a private folder. |
| `cube hear` | Transcribes speech from the microphone until you pause. The first use downloads about 250 MB. |
| `cube hear sample.wav` | Tests recognition with a 16-bit WAV file |
| `cube speak "Ready"` | Plays text using the configured voice |
| `cube rehearse` | Simulates states for a [connected pet](../examples/pet/README.md) without a model or real desktop actions |

For version checks and installation, see [Update Cube](getting-started.md#update-cube).
