# 97: Settings by asking

Date: 2027-01-01. Box: Linux. Checked with the tests and one run of `cube ambient` against a scripted model, not with a real one: whether models read the settings first and pick the right one is still to be measured.

## Question
Can the user say "read your replies aloud" or "make a skill for this" and have Cube do it? Until now the model could only write Cube's files with Full access or in YOLO mode, where nothing asked, and a running Cube didn't notice a new `config.json`.

## Built
- `settings`, on by default. One tool: `{}` reads, `change` takes the same partial object apps send over the socket, `skill` reads or writes one. The shape of `change` is what was read, so the schema doesn't list the settings and stays small.
- **cube-settings**, a skill for when needed, says what each setting means. A test holds it to `Config`: a setting it doesn't name fails.
- The engine doesn't keep the settings, frontends do (`cube_host::Settings`, lab 89). It reaches them through `settings::Keeper`, and the change comes back as `Cmd::Config`, as from the TUI. The way there is weak: it must not keep a Cube open whose frontends are gone. Where nothing keeps them (`cube agent`, tests) the tool isn't there. Background agents don't have it either.

## Approval
- Every change asks, in YOLO mode too, and there is no yes for the session. A change outlasts the conversation, and one of them is YOLO mode itself. Turning that on shows its warning in the question.
- No setting is closed to the tool. The question is what holds, not the **safety** skill, which only guides the model.
- The question has each value before and after on a line of its own, with line breaks and hidden characters written out, so a value can't pass for another line. A skill shows its whole file or the diff.
- After the yes, the change is made to the settings as they are then. What you changed in the TUI meanwhile stays. A skill's file that changed meanwhile isn't written over.

## What is refused without asking
- Settings Cube couldn't go on with, such as an endpoint without a key: the engine would stop, and the model with it.
- Text with `[redacted]` in it. The model reads settings and skills after the security rules, and saving what it read would lose what they hid.
- `$CUBE_SECRET_…` anywhere but in a key: the name stands for nothing once Cube quits. In `api_keys` and `speech_key` it stands for the key, so a pasted key can be saved and the model never has it.

## Still open
- The tool can't delete a skill or add an MCP server to Settings (`mcp` has `save` for that).
- A skill can take the name of a TUI command (`/clear`). The model can use it, `/clear` can't start it. The form in Settings refuses such names, which only the TUI knows.
