# Talking to Cube from your own app

You can build a standalone GUI, a voice interface, a desktop pet or a script around Cube. Run `cube ambient` to use your app without the terminal UI, or connect to `cube` to share a session with it.

For a chat window, send messages with `say`, display replies from `log` and use `status` to show progress and pending approvals. Build approval buttons from `approval.choices` and send the user’s choice with `answer`. Character and voice are optional. For an app that takes the place of the TUI, see also [Settings, sessions and permissions](#settings-sessions-and-permissions) and [The conversation in detail](#the-conversation-in-detail).

[`client.py`](client.py) is a minimal working client. The [desktop pet](pet/README.md) shows how a graphical app handles the same messages.

## Connecting

While `cube` or `cube ambient` runs, it listens on a Unix socket, or a named pipe on Windows:

| OS | Socket |
|---|---|
| macOS | `~/Library/Application Support/Cube/cube.sock` |
| Linux | `$XDG_RUNTIME_DIR/cube/cube.sock`; without `XDG_RUNTIME_DIR`, `$XDG_CONFIG_HOME/cube/cube.sock` (else `~/.config/cube/cube.sock`) |
| Windows | `\\.\pipe\cube-%USERNAME%` |

On Windows, open the pipe for overlapped (asynchronous) I/O, as Node, tokio and Python's `asyncio` do. On a plain handle, such as Python's `open()`, a read that waits for Cube holds up every write. A pipe that is busy is free again in a moment: try again.

With several Cubes running, the first has the socket. When it ends, your connection does too, and within a second or so another Cube takes the socket (up to 15 s if the first was killed): connect again.

Only your user can open it. Anything that connects can do what you can in the TUI, approving shell commands included.

Messages are JSON objects, one per line, both ways. A line you send may be at most 64 KiB (a longer one ends the connection); Cube's own lines can be longer, a `status` with many messages in it. Your app needs no permissions of its own (Screen Recording, Accessibility): Cube has them.

**Versions.** Every `status` carries `"protocol": 1`, as does the `welcome` that answers `hello`. The number goes up only for a change that would break an app written for the one before; new fields and new message types can appear without it, so ignore what you don't know.

## Shipping Cube inside your app

Your user can open one app and never see a second program: put the `cube` binary in your app, and have the app start it. In Tauri that is a sidecar (`externalBin`).

1. Connect to the socket. If a Cube answers, use that one: it may be the user's own, in a terminal.
2. If none does, start `cube ambient --app` and try to connect until you can.
3. If the connection ends, begin again at 1.

With `--app`:

- **Your app takes the terminal's place.** The process that started Cube counts as Cube's own, also before it has a window or connects: the model can't act on it. If your windows belong to another process, that one should connect, or be the `pid` in `hello`.
- **Cube quits when its stdin closes.** Give it a pipe, write nothing to it and keep it open. To quit, close it and wait: Cube saves and is gone within a moment, at most about 5 seconds. If your app crashes, the system closes the pipe, so no Cube is left behind. With no pipe (stdin from `/dev/null`) it quits at once.
- **It runs without an API key or a model.** `state` is then `unavailable`, `detail` says why, and it starts once `settings` give it what it needs. Without `--app`, `cube ambient` ends with an error.
- **It ends with an error if another Cube has the socket**, which can happen if two start at once: connect to that one.
- Activity isn't printed. Errors go to stderr: read it, or send it to a file. A pipe nobody reads fills up, and then holds up Cube.
- It doesn't look for updates.

It continues the last session. Add `--new`, `--resume ID` or `--paused` to start otherwise. Shell commands start in the folder Cube was started in, so choose it when you start the process.

**Permissions on macOS.** The system asks which app is responsible for a process. For a Cube your app starts that should be your app, so your app is the one to list under Accessibility, Screen Recording and Input Monitoring. Sign both programs with the same stable identity, or macOS forgets the grants with each build. We haven't tested this with a signed app yet: try it early. `permissions` tells you what Cube can reach.

**Updates.** Ship a new `cube` with your app's own updates. Inside a Mac app (`NAME.app/Contents/…`) `cube update` refuses, as changing the file would break the app's signature. On Linux and Windows it doesn't know that it is part of an app.

On Windows, start it with `CREATE_NO_WINDOW`, or a console window opens.

## What Cube sends

On connect: one `status`, then the last 100 `log` entries, before anything else (a `welcome` included). Entries from before Cube was restarted, or from an older session the user opened, aren't sent: they are no news. `seq` skips their numbers, and those of the model's reasoning, unless your app asks for it in `hello`. After that, a `status` whenever anything in it changes, and each new `log` entry.

**`status`**: the whole picture. Re-render from it; there's nothing to merge.

```json
{"type": "status", "protocol": 1,
 "session": {"id": "20261229-140150-4242-0", "title": "skip the tutorial", "new": false}, "settings": 1,
 "state": "watching", "detail": null, "waits": {"for": "next_look", "at": 1798552938000},
 "folder": "/home/me/project", "context": {"used": 18200, "most": 128000},
 "front": "Safari (Inbox)", "target": "Safari", "note": "",
 "model": "anthropic/claude-haiku-5.5",
 "spent_hour": 0.012, "spent_total": 0.31, "cost_unknown": false, "spent_partial": false,
 "looks": 14, "commands": 3, "action_batches": 2,
 "background": null, "agents": [], "computer": null,
 "approval": null,
 "said": [{"clock": "14:02:11", "text": "skip the tutorial"}], "unread": 0,
 "wake": {"at": "14:30:00", "check": "whether the download finished"},
 "voice": {"hearing": "off", "speaking": false},
 "character": null}
```

`session` is the one open now; its title is empty until something is said. When its `id` changes, another one was opened: clear your log and ask for its `history`. `settings` counts up when the settings change: ask for them again if you show them. A Cube without these two fields is too old for the messages under [Settings, sessions and permissions](#settings-sessions-and-permissions).

`session.new` is true until something is said in it. `folder` is where the next shell command starts, or null while the shell is off. `context` is how many tokens the conversation takes and how many it may, or null before the first look. A Cube without `folder` in its `status` is too old for the messages under [The conversation in detail](#the-conversation-in-detail).

`waits` says what the state waits for, or is null: `next_look` (Cube may not look again before `at`), `quiet` (until the user stops typing or using the mouse, but if there is an `at` it checks the screen then), `change` (until the screen changes), `quiet_to_act` (`quiet`, with steps to do) or `other` (`text` says what). `at` is in milliseconds since 1970, to the second.

When `spent_partial` is true, `spent_hour` is a lower bound because Cube stopped a reply before its cost was reported.

| `state` | `detail` | Meaning |
|---|---|---|
| `starting` | | Loading settings |
| `unavailable` | why | No engine, e.g. no API key |
| `paused` | how | Paused by the user, until they resume |
| `pausing`, `resuming` | | Switching |
| `held` | why | Waiting on its own: screen locked, password field, Cube's window in front… |
| `ready` | why | Cube doesn't see the screen and needs nothing: messages are answered |
| `ended` | why | The conversation stopped, as after the user rewound it; Cube looks again when the user writes |
| `watching` | | Cube sees the screen, and waits for something worth a look |
| `yielding` | | The user is busy; Cube waits for a quiet moment |
| `looking` | what | A model call with a screenshot |
| `thinking` | | A model call without a new screenshot, to read what the user wrote or what a shell command gave. What comes of it, a reply or another command, isn't known yet |
| `acting` | | Clicking and typing. **Get out of the way** (see below) |
| `running` | the command | Running a shell command |
| `approval` | | Waiting on `approval` |
| `question` | the question | Waiting for the user's answer |
| `waiting_for_app` | app | Waiting for this app to be in front: the user switches back to it, or Cube is bringing it forward |

`approval`, while one is open:

```json
{"id": 4, "scope": "shell", "question": "Run this shell command?\nls",
 "choices": [{"key": "y", "label": "Allow once"}, {"key": "s", "label": "Allow all this session"}, {"key": "n", "label": "Decline"}], "agent": null}
```

`agent` names the background agent that asks, or is null for Cube itself. The question names it too. Requests come one at a time: the next has another `id`, so ignore a click or key that comes right after it appears.

`front` is the window Cube last followed. `target` is where a run goes (`say` with `run`): the last app the user was in that Cube may act on, or `""` if there is none yet. It is always `""` with the capture scope Displays, where a run looks at the display as it is.

`background` is a shell command that goes on while Cube does what `state` says, because the user wrote while it ran, or null.

`agents` are the background agents of this session, in the order they were started, those that ended included:

```json
{"name": "price-check", "task": "Compare three prices", "state": "waiting", "detail": "the computer",
 "since": "14:05:01", "turns": 4, "cost": 0.02, "context": {"used": 9100, "most": 128000}}
```

Their `state` is `thinking`, `running` (`detail`: the shell command), `waiting` (for what), `approval`, `acting`, `held` (why), `paused`, `finished`, `failed` or `stopped`. While one is acting, Cube's own `state` is `acting` too. `since` is when it was started, or ended.

`computer` says who has the mouse and keyboard while an agent has them or waits for them, else it is null: `{"agent": "mail-search", "why": "reading the invoice list", "since": "14:05:01", "waiting": ["price-check"]}`. `agent` is null while Cube itself has them, or nobody (then `since` is empty).

`voice.hearing` is `off`, `preparing` (about to listen, or downloading Whisper the first time), `listening` or `transcribing`; `speaking` is true while Cube says a reply aloud.

`character` is who the latest replies are from: the name of a character an app brought (see `hello`), or null for Cube itself. If the key isn't there at all, this Cube is too old to know characters.

The `scope` field identifies what needs approval. Use `shell` for a command or image, `access` for extra permissions or a background agent’s work folder, `network` when a running command is waiting to connect to a host, and `secret` for a command that uses a key or password you pasted. `secret` has no `s` choice, so build buttons from `choices`.

`s` (**Allow all this session**) grants every shell permission set to Ask for Cube and its background agents until the session ends. Permissions set to Block stay blocked. Cube declines unanswered requests after two minutes.

**`log`**: one activity entry. `seq` counts up by one; a gap means entries were dropped.

```json
{"type": "log", "seq": 118, "clock": "14:02:15", "kind": "reply", "text": "**Skipped** the tutorial.", "spoken": "Skipped the tutorial."}
```

The `text` of a `reply` can be Markdown. `spoken` is the same reply for a voice to read: only its words, with a sentence for each heading, list item and table row. It is empty when there is nothing to say. Only a `reply` has it; if one doesn't, this Cube is older, so say `text`.

A `reply` can have an `expression` too: the face the character makes while saying it, one of those its app listed.

`kind`: `reply` (Cube talking to the user: all the model writes outside its tools, and its questions), `ended` (why the model ended the conversation, only in sessions from older versions), `you` (what the user said), `look`, `actions` (a batch of desktop actions), `step` (one of them), `shell` (a shell command and how it ended, an image file the model opened, or an edit of a file that wasn't made), `skip`, `hold`, `pause`, `agent` (a background agent started, ended, or sent a message), `info` (also a background agent that got or gave back the computer), `error`. An entry about what a background agent did has its name as `agent`. After a shell command (Linux): `edits` (what it changed in the project it worked in, such as "changed src/a.rs +3 −1") and `files` (the other files it changed or read). `edits` also comes when the model changes a file with its edit tool, on every OS.

An entry with `"details": true` has more to it than its `text`: the whole command, the list of files, or the changed lines. Ask for them with `entry`.

**`thinking`**: a piece of what the model thinks while it answers, only for an app that said `"reasoning": true`: `{"type": "thinking", "new": true, "text": "The user wants"}`. With `new` it is the start of another thought, else it goes after the last piece. Once the model is done, the whole thought comes as a `log` entry of the kind `thought`: show that in its place.

**`welcome`**: the answer to each `hello`: `{"type": "welcome", "protocol": 1, "id": 3}`. `id` names your connection while it lasts.

**`error`**: a line you sent that Cube couldn't use, with why: `{"type": "error", "text": "unknown type \"dance\"", "line": "…"}`. There is no `line` when yours was about settings, as it may hold a key.

**`done`**: a message with a `request` was taken, and has no answer of its own.

**Which answer is for what.** Any message may have a `request`, a number or a text of your choice. The answer to it, an `error` included, has the same one. Without it, a message that needs no answer gets none. `done` means that Cube took the message, not that it has carried it out: that shows in `status` and the log.

If your app stops reading, Cube drops it after two seconds, or once 256 lines are waiting for it, so it never holds up Cube or other apps.

## What you send

| Message | Does |
|---|---|
| `{"type": "hello", "name": "Chat", "shows": ["reply", "question", "approval"]}` | Identifies your app and what it displays. All fields after `type` are optional. A later `hello` replaces the previous one. Cube replies with `welcome`. |
| `{"type": "say", "text": "skip the tutorial"}` | A message to Cube, as typed in the TUI. Your own speech-to-text can send this. A file named with `@`, as in `@src/main.rs`, `@~/notes.txt` or `@"my notes.txt"`, goes to the model with it, also in a `reply`: don't pass on text from strangers unchecked |
| `{"type": "say", "text": "skip the tutorial", "run": true}` | The same, to be done now, as Ctrl+R in the TUI: while your window or Cube's has focus, Cube doesn't answer there first; it brings `target` forward and looks at once (with the capture scope Displays, it only looks). With the `computer` tool off it brings nothing forward, and is answered like any message. Empty text runs what the user said before (an `error` if they never said anything) |
| `{"type": "reply", "text": "the second one"}` | Answers the open question (empty text dismisses it). With none open, an `error` |
| `{"type": "answer", "id": 4, "choice": "y"}` | Answers approval 4 with one of its `choices` keys (one character, any case). The first answer from any app or the TUI wins. An answer to an approval that isn't open, or with a key it doesn't offer, gets an `error` |
| `{"type": "pause"}`, `{"type": "resume"}` | Pause or resume. The log says "paused (NAME)" |
| `{"type": "stop_agent", "name": "price-check"}` | Stops a background agent. Its conversation is kept, and Cube can let it go on. With no such agent at work, an `error` |
| `{"type": "forget"}` | Starts a new session, as Ctrl+L in the TUI: `said`, the activity log, `note`, `looks`, `commands` and `action_batches` start empty. The session before is kept, and the user can open it again in the TUI. Spending stays, and `seq` counts on. If your app shows the log, clear it when you send this |
| `{"type": "listen"}` | Cube's own speech-to-text, as Ctrl+T in the TUI: listens on the default microphone until the user pauses, then sends what they said as a `reply` if a question is open, else as a `say`. Sent while listening: stop now and send it. The first time, Whisper has to be downloaded (250 MB): until it is, `listen` gets an `error` unless it says `"download": true` |
| `{"type": "hush"}` | Stop saying what's being said aloud |

### Settings, sessions and permissions

These are for an app that takes the place of the TUI. Each is answered with a message of the type shown, or an `error`.

| Message | Answer |
|---|---|
| `{"type": "settings"}` | `settings`: all settings but the keys |
| `{"type": "settings", "settings": {"speak": true}}` | Changes the settings named and no others, saves them, and answers with `settings`. If one is wrong, nothing changes |
| `{"type": "sessions"}` | `sessions`: the saved ones, last used first |
| `{"type": "open", "id": "…"}` | None. Opens a saved session, paused: send `resume` to go on. `session` in `status` changes once it is open; if it can't be opened, the log says why. If another Cube has it open, that one lets it go, and the command it runs there stops |
| `{"type": "rename", "id": "…", "title": "Invoices"}` | None |
| `{"type": "delete", "id": "…", "keep": true}` | `deleted`. There is no undo, so ask the user first. With `keep`, files that its shell commands left are moved to the folder in `kept`, else they go too. Deleting the open session starts a new one |
| `{"type": "history"}` | `history`: the open session's log, with what was said before it was opened here |
| `{"type": "permissions"}` | `permissions`: what Cube can reach on this desktop |

```json
{"type": "settings", "version": 2,
 "settings": {"endpoint": "https://api.example.com/v1", "models": {"https://api.example.com/v1": "some-model"}, "speak": true, "…": "…"},
 "keys": ["https://api.example.com/v1"], "speech_key": false,
 "in_use": {"endpoint": "https://api.example.com/v1", "model": "some-model", "key": "settings"},
 "missing": null,
 "endpoints": ["http://localhost:8080/v1", "https://api.example.com/v1"]}
```

The names in `settings` are those in Cube's `config.json`. **Keys go in but never come out**: `keys` lists the endpoints that have one saved, and `speech_key` says whether there is one. `in_use.key` is `settings`, `environment`, `not_needed` (an endpoint on this computer) or `missing`. `missing` says why Cube can't start yet, or is null.

A change is a [JSON Merge Patch](https://www.rfc-editor.org/rfc/rfc7396): objects are merged, lists are replaced whole, and `null` puts a setting back to its default. To set up an endpoint in one go:

```json
{"type": "settings", "settings": {
  "endpoint": "https://api.example.com/v1",
  "api_keys": {"https://api.example.com/v1": "sk-…"},
  "models": {"https://api.example.com/v1": "some-model"}}}
```

The log says which settings an app changed. `yolo`, `shell_access` and `security` decide what Cube may do and see, so change them only when the user asks for it.

```json
{"type": "sessions", "sessions": [
 {"id": "20261229-140150-4242-0", "title": "skip the tutorial", "used": 1798552935000, "bytes": 48213, "files": 0,
  "open": true, "elsewhere": false, "runs": null}]}
{"type": "history", "session": "20261229-140150-4242-0", "next": 119, "entries": [
 {"type": "log", "seq": 118, "at": 1798552935000, "clock": "14:02:15", "kind": "reply", "text": "…", "spoken": "…"}]}
{"type": "deleted", "id": "20261229-140150-4242-0", "kept": null}
{"type": "permissions", "ready": false, "accessibility": true, "screen": false, "input": true, "fix": null}
```

`used` and `at` are milliseconds since 1970. `files` counts what the session's shell commands left. `elsewhere` is true while another Cube has the session open, and `runs` is the command it runs there. `history` has at most the newest 500 entries. Those from `next` on come as `log` lines; if one with a lower `seq` comes after it, you have it already. `fix` is a command that makes screen capture work better (Linux), or null.

### The conversation in detail

What else the TUI shows and does. Each is answered with a message of the type shown, or an `error`.

| Message | Answer |
|---|---|
| `{"type": "entry", "seq": 118}` | `entry`: a `log` entry with its details. An `error` once it is no longer among the newest 500 |
| `{"type": "changes"}` | `changes`: what was changed in the user's files in this session, by file, as `/diff` in the TUI. A file that is again as it was is left out. On macOS and Windows only what the edit tool changed is in it: Cube can't see there what shell commands change. Ask again after an `edits` entry |
| `{"type": "agent_log", "name": "price-check"}` | `agent_log`: what a background agent did, its newest 500 entries. Send the `of` and `next` of the last answer to get only what is new. If `of` is another one then, it is another agent of that name: start over |
| `{"type": "rewind"}` | `rewind`: where the conversation can go back to, oldest first |
| `{"type": "rewind", "look": 1798552935000}` | None. Goes back to before the messages of that point, in a new session. The one before is kept. What was done isn't undone. `texts` has the messages, for the user to change and send again |
| `{"type": "compact", "focus": "the plan"}` | None. Summarizes the conversation now, to free up context. `focus`, what to keep in particular, is optional. The log says when it is done. An `error` while Cube is paused |
| `{"type": "folder", "path": "~/project"}` | None. Works in that folder, as if Cube had been started there. Only while `session.new` is true |
| `{"type": "models"}` | `models`: those the endpoint in use lists, fetched with its saved key. `"agents": true` asks for the background agents' endpoint. It can take a while: Cube does what else you send meanwhile |

```json
{"type": "entry", "seq": 118, "at": 1798552935000, "clock": "14:02:15", "kind": "edits", "text": "changed src/a.rs +1 −1", "details": true,
 "more": null, "unlisted": 0, "files": [
  {"path": "/home/me/project/src/a.rs", "what": "changed", "lines": {"added": 1, "removed": 1}, "text": "@@ -1 +1 @@\n-old\n+new", "cut": 0, "why": null}]}
{"type": "changes", "session": "20261229-140150-4242-0", "unlisted": 0, "files": [
  {"path": "/home/me/project/src/a.rs", "what": "changed", "changes": [{"at": 1798552935000, "clock": "14:02:15", "agent": null, "…": "as in files above"}]}]}
{"type": "agent_log", "name": "price-check", "of": 3, "next": 12, "thinking": null, "entries": [{"type": "log", "seq": 11, "…": "as an entry"}]}
{"type": "rewind", "points": [{"look": 1798552935000, "clock": "14:02:11", "texts": ["skip the tutorial"]}]}
{"type": "models", "agents": false, "endpoint": "https://api.example.com/v1", "models": ["some-model"]}
```

`more` is the text that goes under an entry, or null. `text` of a file has its changed lines as `diff -u` does. `cut` counts the changed lines left out for their length, `why` says why there are none ("binary"), and `unlisted` counts files that are only counted. `what` is `changed`, `created` or `deleted`.

**What your app can do itself.** An image or a long text the user pastes: save it to a file and name that in the message, as in `@"/tmp/pasted 1.png"`. Commands that begin with a slash, lists of files after an `@`, and drafts are up to your app as well: what you send with `say` is always a message.

What `hello` does:

- **`pid`**: the process whose windows are yours, if it isn't the one connected (Cube asks the socket for that one). From the moment you connect, Cube treats those windows as its own, as it does its terminal: the model can't click them, and Cube holds while your app has focus. On macOS they're also left out of screenshots. On Windows your app can do that itself, with `SetWindowDisplayAffinity` (`WDA_EXCLUDEFROMCAPTURE`). Linux can't, so there the model may see yours.
- **`shows`**: what your app shows the user itself: `reply` (Cube's messages), `question`, `approval`. Cube sends no desktop notification for those while you're connected. It still notifies about the rest.
- **`name`**: how pausing from your app is described.
- **`character`**: who Cube is to the user while you're connected, `{"name": "Rex", "persona": "Rex is an old beagle…", "expressions": ["glad", "stern"]}`. Cube writes its messages and questions as them. What it does, when it looks and the words of approvals don't change, and the conversation goes on. `persona` (8,000 characters at most) is read by the model at every look, so keep it short. `expressions` is optional: the model picks one for each message, but may leave it out, so have a default face. Of several apps with a character, the last to say hello has the word; when it leaves, the one before does.
- **`reasoning`**: `true` to get what the model thinks: `thinking` as it comes, and entries of the kind `thought` in `log`, `history` and `agent_log`. It isn't saved with the session.
- **`speaks`**: `true` if your app says Cube's replies aloud (their `spoken`). Cube's own voice then stays quiet. Stop at once when `voice.hearing` isn't `off`, or the microphone hears you.

## For an always-on-top pet

- **Never take focus when you show or animate.** While your window has focus Cube holds, which is right while the user types into it and wrong otherwise. Use a non-activating panel (macOS), `WS_EX_NOACTIVATE` (Windows), or your toolkit's "don't focus on show".
- **While `state` is `acting`, let clicks through** (or move aside). Cube sometimes clicks with the real cursor, and a click that lands on your window is lost.
- Connect before you open a window.

`cube rehearse` checks these. It plays every state to your app, with no model and no clicks, and says what your app got wrong.
