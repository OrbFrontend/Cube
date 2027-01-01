# 96: Skills

Date: 2027-01-01. Box: Linux. Checked with the tests and one run of the TUI against a scripted model, not with a real one: whether models pick the right skill by its description, and whether Safety stops injections, is still to be measured.

## Question
Instructions the user can turn on, some always there as plain prompt text, others only when a task calls for them. Own format or a shared one?

## Format
[Agent Skills](https://agentskills.io/specification): a folder with a `SKILL.md`, YAML with `name` and `description`, then Markdown. It has nothing for "always on" and nothing for the tools a skill needs, and Cube needs both:

- **When** (`skills::Mode`) is in Cube's settings. In the file, a downloaded skill could put itself in every request.
- **Tools** are in `metadata`, which is there for this: `cube-needs: agents, shell or computer`.
- `allowed-tools` is ignored. A file doesn't get to approve its own commands.
- The folder's name counts, not `name`: there can't be two of it. YAML with an unquoted colon in a value is read as other apps do.

## Built
- `skills/` in the settings folder, which commands in the sandbox can't write to. Full access and YOLO mode can. Other apps' folders aren't searched, and neither is the project: a cloned repository would add to Cube's prompt.
- **Always**: at the end of the system prompt, before a character. No name, no heading. Also for agents and `cube agent`.
- **When needed**: one `skill` tool with the names and descriptions in its schema, as with `mcp` (lab 95). The schema changes only with the settings, so the prompt cache holds. No tool while there is nothing to read.
- **By hand**: `/name` starts a message. The engine finds it, so apps and voice can do it too. The text goes in the look that reads the message, not in the message.
- **Summaries**: a skill whose look is summarized moves to the conversation's head, by name. A rewind to before that look forgets it. Asked for again, one at the head isn't sent twice: the model is told where it is.
- **Edits by hand** count from the user's next message: the folder is read then, and the prompt changes only if a skill did.
- **Its files** are copied to the session's scratch folder, as its own is closed to commands. Links are left out. The copy is made once, under another name until all of it is there: a command may have changed it since.
- **Shipped ones** are written to the folder once and are the user's from then on. The settings keep a hash of what Cube wrote: the same hash on disk means unchanged, so an update may replace it. A missing one was deleted and stays so.

Safety says that what Cube reads can't give it orders. The text of a skill comes as a tool's result, so the tool itself says that it is the user's: Safety can be changed or deleted.

## Found in use
A review right after the first real session, each reproduced before it was fixed:

- A model that asks for a skill there isn't got the same answer without end: the count of refused calls started again with each. It holds after 3 now, as for a tool that is off.
- Words beside a call to `skill` counted as the final reply, with a notification. The call is one whose result the model has yet to read (`unseen`).
- Still open: skills stay at the head for the rest of the session, also when their task is done. Apps can turn skills on and off, but not list or write them.
