[Cube user guide](README.md)

# Command line

Run `cube --help` for commands available on your system. Use `cube --version` to check which version is installed.

## Run one task

Open a document in the app you want Cube to use. Switch to your terminal and try this request.

```sh
cube agent --steps 5 "Summarize the visible text in three bullets. Leave the document unchanged."
```

Cube starts with a screenshot of the top app window outside its terminal. It can switch apps and act without confirmation. Stay nearby. Press **Esc** on macOS, Windows or X11 to cancel. On Linux you can use the pause shortcut from `cube setup`.

Single tasks use the endpoint, key and model saved in [Settings › Model](models.md). **Settings › Tools** applies to always-on mode. A single task has desktop access even if you turned off **computer** there. For a task without desktop access, use [a shell-only session](shell-access.md#work-with-files-only).

| Option | Use it to… |
| --- | --- |
| `--steps N` | Limit model turns. The default is 15. One turn can include several actions. |
| `--model ID` | Use a different model at the saved endpoint for this task. |
| `--screen` | Share a full display at a time, including other visible apps. |
| `--allow-cursor` | Let Cube move your pointer. |
| `--human-cursor` | The same, but [move it the way a hand would](using-cube.md#choose-how-cube-uses-your-pointer). This is slower. |
| `--save DIR` | Save task screenshots in a folder you choose. |
| `--code` | Enable [shell commands and image files](shell-access.md) for this task. |
| `--workdir DIR` | With `--code`, start commands in this folder. Cube creates it if needed. |
| `--allow LIST` | With `--code`, set the listed shell permissions to **Allow** for this task, overriding saved choices. |

This example gives Cube a folder for a report and keeps your usual shell permissions.

```sh
cube agent --code --workdir ./reports "Save a summary of the open document as summary.txt in the work folder."
```

For `--allow`, choose from `write`, `read`, `network`, `desktop` and `env`. A grant like `--allow read,network` lets commands read personal files and send them over the network. Leave out `--allow` to use your saved permissions. If [YOLO mode](shell-access.md#run-without-limits-yolo-mode) is on in Settings, it applies here too.

## Open a conversation

| Command | What opens |
| --- | --- |
| `cube` or `cube --new` | A new terminal session |
| `cube --resume` | The session picker |
| `cube sessions` | A list of saved session IDs and titles, most recent first |
| `cube --resume ID` | The session with that ID |

See [Manage sessions](using-cube.md#manage-sessions) for renaming, rewinding and deleting conversations.

## Run without the terminal interface

Run `cube ambient --new` for a fresh conversation. With no options, `cube ambient` continues the last saved session. Use `--resume ID` to choose one or add `--paused` to start paused when there are saved messages.

Type one message per line. Activity appears on standard error. While a question or approval is open, the next line answers it. For an approval, enter just `y`, `n` or `s` after [reviewing the choices](shell-access.md#answer-a-request). Slash commands are available only in the terminal interface.

A GUI or script can [connect to Cube](../examples/README.md) in either `cube ambient` or `cube` mode. The [desktop pet](../examples/pet/README.md) is one example. An app can also [bring its own copy of Cube](../examples/README.md#shipping-cube-inside-your-app) and start it with `cube ambient --app`. To try the pet’s reactions without calling a model or clicking anything, run `cube rehearse` and connect the pet.

## Check voice and desktop access

| Command | What to check |
| --- | --- |
| `cube hear` | Speak and pause. Check the text Cube prints. The first use downloads about 250 MB. |
| `cube hear sample.wav` | Test speech recognition with a 16-bit WAV file. |
| `cube speak "Ready"` | Listen for the configured voice. |
| `cube ax trust` | Check accessibility access. |
| `cube displays` | Find the display number for a screenshot. |
| `cube shot --display 1 check.jpg` | Save a screenshot of display 1 to inspect locally. Use a private folder and close sensitive windows first. |

If desktop access fails, revisit [desktop setup](getting-started.md#enable-desktop-access). On Linux and Windows, run `cube setup` again to see which checks need attention.
