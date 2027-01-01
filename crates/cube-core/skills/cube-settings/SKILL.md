---
name: cube-settings
description: Change how Cube itself works when the user asks, such as its voice, notifications, model, tools, permissions or budget, or create and edit Cube's skills.
metadata:
  cube-needs: settings
---

Use the `settings` tool. Editing Cube's files doesn't change a running Cube.

1. Read the current settings first with `{}`.
2. Change only what the user asked for. If several settings fit, ask which one they mean.
3. Say beside the call what the change does, especially if it costs more, shares more or removes an approval. The user then approves it.
4. Report the new value. It applies right away. If the user declines, leave it.

Changes persist across sessions. For something meant only for this conversation, just do it without changing a setting.

## Settings

Names are as the tool shows them. On screen they are in Settings (Tab).

- `endpoint`, `models`, `added_endpoints`: where requests go, and the model for each endpoint URL. Change both together when switching provider.
- `api_keys`: by endpoint URL. If the user pasted a key, pass its `$CUBE_SECRET_…` name as the value. Keys are never shown.
- `agent_endpoint`, `agent_models`: the same for background agents. Empty means Cube's own.
- `request_options`, `agent_options`: by endpoint, then model: `reasoning`, `temperature`, `top_p`, `max_tokens`, `context`, `extra`.
- `budget_per_hour`: in US dollars. Cube waits once it is reached. 0 means no limit.
- `tools`: what Cube can use: `computer`, `ask`, `idle`, `shell`, `agents`, `mcp`, `settings`.
- `capture_scope`: `window` is the active window, `auto` lets Cube switch windows, `displays` is the whole display.
- `allow_cursor`, `human_cursor`: borrow the pointer when needed, and move it like a hand.
- `quiet_secs`: how long the user must be idle before Cube acts.
- `min_look_secs`, `busy_look_secs`: shortest time between looks, and how often to look while the user is busy. 0 for the second means only in pauses.
- `shell_access`: `write`, `read`, `network`, `desktop` and `env`, each `block`, `ask` or `allow`.
- `shell_also`: lists of `write` and `read` paths, `hosts` and `env` names that are open besides. A list replaces the old one, so include what should stay.
- `ask_commands`: on Windows, ask before each command.
- `yolo`: no sandbox and no ordinary approvals. Prefer one entry in `shell_also` if that is enough.
- `mcp_servers`: `allow` or `block` for a server already listed. Add servers with the `mcp` tool.
- `security`: for each built-in rule `redact`, `hold`, `stop` or `off`. `security_rules` are the user's own, each with `name`, `pattern`, `until` and `action`.
- `notify`, `suggest`, `save_sessions`, `check_updates`: desktop notifications, suggested messages, saved conversations, update checks.
- `speak`: read replies aloud. `speech_url`, `speech_key`, `speech_model` and `speech_voice` choose another voice service. `voice_language` is what the user speaks, such as `en`.

## Skills

Pass `skill` with a name to read one. To save one, add its description, instructions and mode.

- The description decides when the skill is used. Name the task and the words the user would use for it.
- Write short steps and the facts a capable reader wouldn't know. Leave out private details and general advice.
- Use `when_needed` by default. `always` costs tokens in every request and suits a few lines that apply to all work.
- Read a skill before you change it, and keep what the user didn't ask to change.
- To delete one, the user presses Del in Settings › Skills. You can set it to `off`.
