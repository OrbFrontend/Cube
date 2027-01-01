[Cube user guide](../docs/README.md)

# Connect an app to Cube

Build a chat window, voice interface or [desktop pet](pet/README.md) using Cube’s local connection. Run `cube` to share the terminal session or `cube ambient --new` for a fresh conversation without the terminal interface.

**Only run clients you trust.** A client running as your user can read conversation activity, change settings and approve commands. Keep private messages out of application logs and render model text safely.

## Try the Python client

1. [Configure a model](../docs/models.md) and start Cube.
2. In a second terminal at the repository root, run `python3 examples/client.py` with Python 3.9 or later.
3. Type a message and press **Enter**. While Cube is asking a question or waiting for approval, the next line answers that request. Read the offered choices first.

[client.py](client.py) shows the connection and message loop. For a graphical example, see the [pet connection code](pet/src-tauri/src/link.rs).

## Build a chat window

1. [Connect](#connecting) and read the initial `status`. Keep reading while you send requests.
2. Send `hello` to identify your app. List only the notifications your interface handles.
3. Send user messages with `say`. Display `log` entries whose `kind` is `reply`.
4. Render each new `status` as a complete replacement. Use `reply` for questions and `answer` for [approvals](#handle-approvals).

```jsonl
{"type":"hello","name":"Chat","shows":["reply","question","approval"]}
{"type":"say","text":"What can you help me with?","request":1}
```

For a complete interface, see [settings and sessions](#settings-sessions-and-permissions), [conversation details](#the-conversation-in-detail) and [shipping Cube with your app](#shipping-cube-inside-your-app).

## Connecting

Use the Unix socket on macOS and Linux or the named pipe on Windows.

| System | Address |
| --- | --- |
| macOS | `~/Library/Application Support/Cube/cube.sock` |
| Linux | `$XDG_RUNTIME_DIR/cube/cube.sock`. Without a runtime directory, use `$XDG_CONFIG_HOME/cube/cube.sock` or `~/.config/cube/cube.sock`. |
| Windows | `\\.\pipe\cube-%USERNAME%` |

On Windows, use overlapped (asynchronous) I/O, as in Python’s `asyncio`. A blocking read on a plain handle can prevent writes. Retry a busy pipe.

When several instances run, the first owns the connection. Reconnect if it closes. Another instance usually takes over within a second, or up to 15 seconds after an abrupt exit.

### Message format

- Exchange one UTF-8 JSON object per line. Examples below may wrap for readability. Serialize each object on one line before sending.
- Limit lines you send to Cube to 64 KiB. Longer lines close the connection. Allow larger incoming messages, particularly `status` and `history`.
- Read continuously. Cube can disconnect a slow client after a two-second write timeout or when its queue of 256 messages fills.
- Check `protocol` in `status` or `welcome`. Version 1 allows new fields and message types. Ignore unknown additions.
- Include a string or numeric `request` to match a response to a request. Cube echoes it in the response, including `error`. For actions without their own response, you get `done` only if you supplied `request`. It confirms acceptance. Follow `status` and `log` for the outcome.

## What Cube sends

On connection you receive one `status` followed by eligible entries from the last 100 activity records, before any `welcome`. This initial batch excludes restored history and model reasoning. Cube then sends updated status and new activity. Sequence numbers can have gaps because of filtering. Request `history` to rebuild the conversation.

### Status

```json
{"type": "status", "protocol": 1,
 "session": {"id": "20261229-140150-4242-0", "title": "skip the tutorial", "new": false}, "settings": 1,
 "state": "watching", "detail": null, "waits": {"for": "next_look", "at": 1798552938000},
 "folder": "/home/me/project", "context": {"used": 18200, "most": 128000},
 "front": "Safari (Inbox)", "target": "Safari", "note": "",
 "model": "anthropic/claude-haiku-5.5",
 "spent_hour": 0.012, "spent_total": 0.31, "cost_unknown": false, "spent_partial": false,
 "looks": 14, "commands": 3, "action_batches": 2,
 "background": null, "calls": [], "agents": [], "computer": null,
 "approval": null,
 "said": [{"clock": "14:02:11", "text": "skip the tutorial"}], "unread": 0,
 "wake": {"at": "14:30:00", "check": "whether the download finished"},
 "voice": {"hearing": "off", "speaking": false},
 "character": null}
```

| Field | How to use it |
| --- | --- |
| `session` | When `id` changes, clear the displayed log and request `history`. While `new` is true you can choose a work folder. |
| `settings` | Version counter. Request fresh settings when it changes. |
| `folder`, `context` | Next command’s starting folder and token usage (`used` and `most`). Both can be null. |
| `front`, `target` | Last window Cube followed and app for an immediate run. `target` is empty before a suitable app is available and with **Displays**. |
| `said`, `unread`, `wake` | User messages, number still unread and next scheduled check, if any |
| `spent_hour`, `spent_total` | Reported spend. Check `cost_unknown` for missing costs. With `spent_partial`, the hourly figure is a lower bound. |
| `background` | A shell command still running while Cube handles another message, or null |
| `calls` | Server, tool and progress for each MCP call running in the background |
| `voice` | `hearing` is `off`, `preparing`, `listening` or `transcribing`. `speaking` indicates audible replies. |
| `character` | Active character name or null |

Older servers can omit fields. Check for `session` and `settings` before using session and settings controls, and `folder` before requesting detailed conversation data.

### State and timing

| `state` | Meaning |
| --- | --- |
| `starting`, `unavailable` | Loading or unable to start. Show `detail` for the reason. |
| `pausing`, `paused`, `resuming` | User-controlled pause. `detail` can identify how it was paused. |
| `held` | Waiting for a condition to clear, such as a locked screen. Show `detail`. |
| `ready`, `ended` | No active screen work. A new message can continue the conversation. |
| `watching`, `yielding` | Waiting for a change, the next check or a break in user activity |
| `looking`, `thinking` | Model request with or without a new screenshot, respectively |
| `acting` | Desktop input is in progress. Move overlays aside or let clicks through. |
| `running` | Shell command in `detail` |
| `question`, `approval` | Display the question in `detail` or the request in `approval`. |
| `waiting_for_app` | Waiting for the app in `detail` to come forward |

`waits` is null or describes the delay. Its `for` value can be `next_look`, `quiet`, `change`, `quiet_to_act` (steps pending) or `other` (see `text`). An optional `at` gives the next check in Unix milliseconds, rounded up to the second.

### Handle approvals

```json
{"id": 4, "scope": "shell", "question": "Run this shell command?\nls",
 "choices": [{"key": "y", "label": "Allow once"}, {"key": "s", "label": "Allow all this session"}, {"key": "n", "label": "Decline"}], "agent": null}
```

Render the full `question` and every button in `choices` with the supplied label. Send `answer` only after a deliberate selection, using the displayed `id` and choice key. Discard stale clicks when the ID changes. The first valid answer from any client or the terminal wins. Unanswered requests expire after two minutes.

`agent` names the requesting agent or is null. `scope` identifies the decision.

| Scope | Decision |
| --- | --- |
| `shell` | Run a command, edit a file or open an image |
| `access` | Grant extra access or a work folder for an agent |
| `network` | Let a running command connect to a host |
| `secret` | Let one command use a hidden secret. No session-wide choice is available. |
| `settings` | Change Cube’s settings or save a skill. Asked every time, including in YOLO mode. No session-wide choice is available. |
| `mcp` | Approve an MCP connection, tool call or browser sign-in. For connections, `s` permits connections only. For calls, `t` permits this tool and `s` permits all tools on this server. Both grants last for the session. |

**Allow all this session** (`s`) grants every shell permission set to **Ask** to Cube and all its agents. Blocked permissions stay blocked. [Review the full effects](../docs/shell-access.md#answer-a-request).

### Background agents

`agents` lists agents in start order, including completed ones. A single entry looks like this.

```json
{"name": "price-check", "task": "Compare three prices", "state": "waiting", "detail": "the computer",
 "since": "14:05:01", "turns": 4, "cost": 0.02, "context": {"used": 9100, "most": 128000}}
```

Agent states are `thinking`, `running`, `waiting`, `approval`, `acting`, `held`, `paused`, `finished`, `failed` and `stopped`. `detail` can supply a command or reason for waiting. `since` gives the start or end time. While an agent acts on the desktop, Cube’s overall state is also `acting`.

`computer` describes desktop ownership and the queue, or is null. Its `agent` is null when Cube itself has control or nobody does. In the latter case `since` is empty.

```json
{"agent":"mail-search","why":"reading the invoice list","since":"14:05:01","waiting":["price-check"]}
```

### Activity and responses

```json
{"type": "log", "seq": 118, "clock": "14:02:15", "kind": "reply", "text": "**Skipped** the tutorial.", "spoken": "Skipped the tutorial."}
```

Each `log` event has a `seq` number. Use `entry` for expanded content when `details` is true. An optional `agent` identifies the source.

| `kind` | Content |
| --- | --- |
| `you`, `reply` | User message or Cube’s reply, including questions. Replies can contain Markdown, a plain `spoken` version for speech and an optional `expression`. An empty `spoken` means silence. |
| `look`, `actions`, `step` | Screen check, desktop action batch or individual step |
| `idle` | What Cube noted as it began to wait |
| `mcp` | A call to an [MCP server](../docs/using-cube.md#use-apps-through-mcp-servers) |
| `shell`, `edits`, `files` | Command or image activity, recorded edits and other files accessed. [Coverage varies by platform](../docs/using-cube.md#review-file-changes). |
| `agent`, `skip`, `hold`, `pause`, `info`, `error` | Agent updates, skipped actions, delays, pauses and diagnostics |
| `thought`, `ended` | Optional reasoning or a legacy conversation ending |

Other event types include the following.

- `welcome` answers each `hello` with `protocol` and an `id` valid for this connection.
- `thinking` streams provider-supplied reasoning to clients that opted in. Start a new buffer when `new` is true, otherwise append `text`. Replace it with the completed `thought` log entry.
- `error` describes a rejected request in `text`. It may echo the original `line`. Settings errors omit that line.
- `done` acknowledges a [numbered or named request](#message-format) with no other response.

## What you send

| Message | Effect |
| --- | --- |
| `{"type":"hello","name":"Chat","shows":["reply","question","approval"]}` | Identify your app. A new `hello` replaces the previous one. Expect `welcome`. |
| `{"type":"say","text":"Summarize this document"}` | Send a user message. Just `stop` pauses Cube while it’s working. |
| `{"type":"say","text":"Add a heading","run":true}` | Start an immediate run like **Ctrl+R**. Cube brings `target` forward unless using **Displays**. Empty text reuses the last instruction if one exists. With **computer** off, send ordinary messages instead. |
| `{"type":"reply","text":"The second one"}` | Answer the open question. Empty text dismisses it. An absent question returns an error. |
| `{"type":"answer","id":4,"choice":"n"}` | Answer the pending approval using a key from its `choices`. Invalid keys and stale IDs return errors. |
| `{"type":"pause"}` or `{"type":"resume"}` | Pause or resume Cube. |
| `{"type":"stop_agent","name":"price-check"}` | Stop an active agent and its children. Its conversation remains available. |
| `{"type":"forget"}` | Start a new session. Prior sessions remain available if saved. Activity clears, spending carries over and `seq` keeps increasing. |
| `{"type":"listen"}` | Start microphone input or finish listening. Cube sends the transcription as a question response or a new message. Include `"download":true` to permit downloads: TinyASR the first time (about 40 MB), then a language pack (about 35 MB) whenever you speak a language it doesn’t have yet. |
| `{"type":"hush"}` | Stop reading aloud. |

**Review input before forwarding it.** Both `say` and `reply` can include local files through [`@` references](../docs/using-cube.md#include-files). Don’t forward untrusted text automatically. To attach an image or long paste, save it privately and reference its path. Your app handles drafts, path completion and slash commands. Cube treats `say` text literally.

### Options for hello

Only `type` is required. Use these fields to customize the connection.

- `name` identifies your app when it pauses Cube.
- `pid` identifies the process that owns your windows if it differs from the connecting process. Cube treats these windows as its own and refuses desktop actions on them. On macOS, it also excludes them from capture. Windows apps can request `WDA_EXCLUDEFROMCAPTURE` with `SetWindowDisplayAffinity`. On Linux, assume windows may appear.
- `shows` lists notifications your app handles (`reply`, `question`, `approval`). Cube suppresses those desktop notifications while connected.
- `reasoning` set to `true` opts into `thinking` events and `thought` entries in live logs, `history` and `agent_log`. Live reasoning entries aren’t restored when you reopen a session.
- `speaks` set to `true` silences Cube’s voice so your app can read `spoken`. Stop playback when `voice.hearing` leaves `off` to avoid microphone feedback.
- `character` supplies a name, persona and optional expressions for replies and questions. Approvals retain Cube’s wording. The last connected character to send `hello` takes priority. When it disconnects, the previous character resumes.

```json
{"type":"hello","character":{"name":"Rex","persona":"Rex is a cheerful beagle.","expressions":["glad","stern"]}}
```

Keep the persona short because the model reads it repeatedly. The limits are 8,000 characters for the persona, 40 for a name and 40 distinct expressions of up to 40 characters each. Provide a default face for replies without an expression.

### Settings, sessions and permissions

| Request | Response or action |
| --- | --- |
| `{"type":"settings"}` | `settings` returns the current configuration without key values. |
| `{"type":"settings","settings":{"speak":true}}` | Apply a partial update and return `settings`. Validation failures leave settings unchanged. A save failure can leave changes active until exit. |
| `{"type":"models"}` | `models` lists IDs from the active endpoint. Add `"agents":true` for the agents’ endpoint. This request runs asynchronously. |
| `{"type":"permissions"}` | `permissions` reports desktop access. `fix` may suggest a Linux capture command. |
| `{"type":"sessions"}` | `sessions` lists saved sessions, most recent first. |
| `{"type":"open","id":"…"}` | Open a saved session paused. Confirm the change in `status.session.id`, then send `resume` to continue. Opening another instance’s session stops its running command. Check the log for failures. |
| `{"type":"rename","id":"…","title":"Invoices"}` | Rename a saved session. |
| `{"type":"delete","id":"…","keep":true}` | `deleted` reports the outcome. Ask the user first. With `keep`, scratch files move to `kept`. Otherwise they’re deleted. Deleting the open session starts a new one. |
| `{"type":"history"}` | `history` returns up to 500 recent entries including restored history. |

#### Read and change settings

```json
{"type": "settings", "version": 2,
 "settings": {"endpoint": "https://api.example.com/v1", "models": {"https://api.example.com/v1": "some-model"}, "speak": true, "…": "…"},
 "keys": ["https://api.example.com/v1"], "speech_key": false,
 "in_use": {"endpoint": "https://api.example.com/v1", "model": "some-model", "key": "settings"},
 "missing": null,
 "endpoints": ["http://localhost:8080/v1", "https://api.example.com/v1"]}
```

Field names match `config.json`. The `keys` list names endpoints with a saved key. `speech_key` indicates whether a speech key exists. `in_use.key` is `settings`, `environment`, `not_needed` or `missing`. Show `missing` to explain why Cube can’t start.

Use a [JSON Merge Patch](https://www.rfc-editor.org/rfc/rfc7396) for updates. Objects merge, arrays replace existing arrays and `null` restores a default or removes a map entry. For example, to configure a provider, replace the placeholders below with the user’s values.

```json
{"type": "settings", "settings": {
  "endpoint": "https://api.example.com/v1",
  "api_keys": {"https://api.example.com/v1": "sk-…"},
  "models": {"https://api.example.com/v1": "some-model"}}}
```

`skills` maps skill names to `when_needed` or `always`. Omitted skills are off. Cube rejects unknown names and limits `always` instructions to 8 kB. Leave `shipped_skills` unchanged so Cube can track bundled versions.

Cube logs the names of changed settings. Only change permissions such as `yolo`, `shell_access` or `security` at the user’s request.

#### Session and permission responses

```jsonl
{"type":"sessions","sessions":[{"id":"20261229-140150-4242-0","title":"skip the tutorial","used":1798552935000,"bytes":48213,"files":0,"open":true,"elsewhere":false,"runs":null}]}
{"type":"history","session":"20261229-140150-4242-0","next":119,"entries":[{"type":"log","seq":118,"at":1798552935000,"clock":"14:02:15","kind":"reply","text":"…","spoken":"…"}]}
{"type":"deleted","id":"20261229-140150-4242-0","kept":null}
{"type":"permissions","ready":false,"accessibility":true,"screen":false,"input":true,"fix":null}
```

`used` and `at` are Unix milliseconds. `files` counts scratch files. `elsewhere` indicates another instance has the session open and `runs` names its command, if any. After loading `history`, ignore duplicate live entries below `next` for that session.

### The conversation in detail

| Request | Response or action |
| --- | --- |
| `{"type":"entry","seq":118}` | `entry` includes details for a retained record. Older entries outside the 500-entry window return an error. |
| `{"type":"changes"}` | `changes` groups recorded edits by file, like `/diff`. Refresh after `edits`. Files restored to their original state drop out. |
| `{"type":"agent_log","name":"price-check"}` | `agent_log` returns up to 500 recent entries. Include the previous `of` and `next` for incremental updates. Restart if `of` changes because the name now refers to a different agent. |
| `{"type":"rewind"}` | `rewind` lists available points, oldest first. Use `texts` to prefill a new draft. |
| `{"type":"rewind","look":1798552935000}` | Start a session before those messages. Changes to apps and files remain in place. |
| `{"type":"compact","focus":"the plan"}` | Summarize the conversation. `focus` is optional. Resume first if paused. Check the log for completion. |
| `{"type":"folder","path":"~/project"}` | Set a work folder while `session.new` is true. |

```jsonl
{"type":"entry","seq":118,"at":1798552935000,"clock":"14:02:15","kind":"edits","text":"changed src/a.rs +1 −1","details":true,"more":null,"unlisted":0,"files":[{"path":"/home/me/project/src/a.rs","what":"changed","lines":{"added":1,"removed":1},"text":"@@ -1 +1 @@\n-old\n+new","cut":0,"why":null}]}
{"type":"changes","session":"20261229-140150-4242-0","unlisted":0,"files":[{"path":"/home/me/project/src/a.rs","what":"changed","changes":[{"at":1798552935000,"clock":"14:02:15","agent":null,"…":"as in files above"}]}]}
{"type":"agent_log","name":"price-check","of":3,"next":12,"thinking":null,"entries":[{"type":"log","seq":11,"…":"as an entry"}]}
{"type":"rewind","points":[{"look":1798552935000,"clock":"14:02:11","texts":["skip the tutorial"]}]}
{"type":"models","agents":false,"endpoint":"https://api.example.com/v1","models":["some-model"]}
```

`more` contains expanded text or null. A file’s `what` is `changed`, `created` or `deleted`. Its `text` contains unified diff lines, `cut` counts omitted lines and `why` can explain why lines are missing. `unlisted` counts additional files omitted from the list.

## Shipping Cube inside your app

Bundle the `cube` executable and its release files with your app. Tauri can launch it as a sidecar using `externalBin`.

1. Try the local connection first. If an existing instance answers, use it.
2. Otherwise start `cube ambient --app` and retry the connection. If another instance wins the race for the socket, the new process exits with an error. Connect to the existing one.
3. Keep the child’s standard input pipe open without writing to it. Use the socket for messages. Drain standard error so the child can’t block on errors.
4. To stop your child, close the pipe and wait for exit. Cube allows about five seconds for shutdown. If the connection ends unexpectedly, return to step 1.

With `--app`, Cube treats the parent process as part of its interface immediately. If another process owns the windows, supply its `pid` in `hello`. A closed input stream such as `/dev/null` causes immediate shutdown.

Cube can start in `unavailable` without a key or model in this mode. Show `detail` and let the user [configure settings](#read-and-change-settings). Regular `cube ambient` exits if required model settings are missing.

The default session is the last saved one. You can add `--new`, `--resume ID` or `--paused`. Choose the child’s working directory deliberately. It sets the starting folder for shell commands.

- **macOS** — Check `permissions` early. The parent app may need Accessibility, Screen Recording and Input Monitoring grants. Use stable signing identities. The signed-app flow hasn’t been verified.
- **Windows** — Use `CREATE_NO_WINDOW` to avoid opening a console.
- **Updates** — Ship Cube updates with your app. `--app` skips startup checks. `cube update` refuses to modify a macOS app bundle. Linux and Windows don’t detect bundling this way.

## For an always-on-top pet

Connect before showing a window. Avoid taking focus while showing or animating the pet. Use a non-activating panel on macOS, `WS_EX_NOACTIVATE` on Windows or your toolkit’s equivalent. While `state` is `acting`, let clicks through or move the pet aside.

[Run a rehearsal](pet/README.md#try-it-without-a-model) to test replies, questions, approvals, focus and reconnection without calling a model or controlling the desktop.
