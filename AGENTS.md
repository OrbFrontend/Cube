# Cube

Cube is a native Rust harness for computer use. It operates desktop apps from screenshots, with OCR and the accessibility tree as optional shortcuts, and simulated input. Desktop only: macOS, Linux, Windows.

## Architecture

- `cube-core`: the task loop (`agent`), always-on mode (`ambient`), settings, per-OS wording (`os.rs`). Frontends talk to it only through `ambient::Handle`.
- Always-on Cube has no screen until the model calls `computer` or the user runs something (`Sight` in `ambient.rs`, lab 83). The exception is Active window: the first window the user goes to after writing is shown once, at once (`Engine::went_to`), as the message may be about it. Without the screen nothing is captured and no window title is sent: keep it so in whatever the model reads.
- `cube-core/src/sessions.rs`: the conversation on disk, one folder per session. `context.jsonl` is what the model needs, `history.jsonl` what the user saw. `Transcript` queues its own changes; `Engine::save` writes them, before a call runs and after it. Tests give `Start::root` a temporary folder, never the settings folder. A change that an older Cube would misread raises `VERSION` there.
- `cube-core/src/subagent.rs`: background agents, each on a thread of its own, with its own conversation on disk. The main agent starts them (the `agents` tool). Locks: the roster, then an agent's `Book`, then `Shared`, never the other way round, so call the hub before you lock `Shared`.
- `cube-core/src/desk.rs`: who has the computer. A turn covers many batches; `Acting` is the lock for one batch, shared with other Cubes. `holds.rs`: when a provider that refuses is tried again, for every agent on it.
- Loops: `cube-core/src/repeats.rs` finds the same calls with the same results (Cube, tasks and agents use it), `cube-llm/src/circles.rs` a reply that repeats itself. Waiting must never be stopped as a loop: if a call took time or came some time after the last, or the results differ, the model only gets a note. The same in other words is only logged.
- `cube-core/src/calls.rs`: which calls of one reply run, for Cube, its agents and `cube agent` (lab 87). They run in order, and the next one only if the one before called `went(true)`: also after a failure, but not when the user said no. A new tool that doesn't call it ends the reply. `computer` runs only before all others and nothing after it. Every call gets a result, run or not, or providers refuse the conversation: `Transcript::next_call` moves on to the next one's, `finish` fills in what is missing.
- `cube-core/src/access.rs`: what shell commands may do (lab/SANDBOX.md). It makes a `Plan` (`cube-frame/src/sandbox.rs`) for each command from the settings and the command's needs; `sandbox.rs` in each platform crate carries it out. Windows limits files and variables only (`sandbox::limits`), by entries that `cube-windows/src/grants.rs` adds to the permissions of the user's folders. They stay, so a test must never plan with the real home: `access.rs` panics if one does. A Mac can't mount one folder over another: there `Draft::without_mounts` turns the plan into one where each path is itself, and `HOME` is a folder of links. Cube's own reads and writes for the model go by the same plan (`view_image`, `edit_file`, `AGENTS.md`). What a command wrote (links, the folder it ended in) is never trusted. If the sandbox can't be set up as asked, the command doesn't run. `proxy.rs`: the network by host.
- `cube-core/src/edit.rs`: the edit tool. Cube changes the file itself, so the same `Plan` as for a command decides (`Tools::place`), and the file is opened by the very path that was checked (`access::open_to_change`, `create_there`), never by one that could lead elsewhere since.
- `cube-core/src/diff.rs`: what an `edits` entry and `/diff` show of a change. It is saved, so both states go through the security rules before they are compared. After commands only the project's own files are read for it (`files.rs`), never what git ignores or anything outside.
- `cube-core/src/secrets.rs`: secrets in what the user writes, swapped for the name of a shell variable in `Handle::keep`, before anything logs, saves or sends the text. A new way for the user's text to come in must go through `secrets::hide`. The values are in memory only. The model is told nothing about them: `Tools::approve` asks for each command that names one, `Guard::scrub` takes the values out of what the model reads.
- `cube-core/src/config.rs`: settings. Cube and its background agents (`Role`) each have an endpoint, a model and options; what the agents don't set is Cube's, and keys belong to the endpoint.
- `cube-core/src/folders.rs`: finds folders for `/cd`, which moves the whole process (`Engine::move_to`), only in a session with nothing said yet.
- `cube-core/src/mentions.rs`: files named with `@`. The text of a message stays as written, and the look that reads it brings the files (`Engine::bring`), so nothing about them is kept apart. You named them, so the shell's access rules don't apply, but `access::never_sent` does. Every way for the user's text to come in has it, background agents' tasks don't.
- `cube-core/src/project.rs`: the user's project's `AGENTS.md`, put at the head of the conversation while the shell is on.
- `cube-cli`: the TUI and commands. `cube-host`: voice and the app socket (protocol in `examples/README.md`).
- `cube-llm`: OpenAI-compatible and Anthropic requests, and the transcript. A request carries what the user set in Request options and what the protocol needs, no values of ours (`options.rs`). A field Cube adds that a server refuses by name is left out from then on (`refused.rs`); one the user set never is, its refusal is shown. The exception is Reasoning effort: a refused level steps down to one the model takes, and an info entry says so (`Client::take_notice`). Messages gets only the levels in `options::ANTHROPIC_EFFORTS`. Summaries are sent with the tools, system prompt and fields of the look before them: some providers drop the prompt cache over any difference.
- `cube-platform`: picks `cube-mac` / `cube-linux` / `cube-windows`; `contract.rs` is the interface, shared types are in `cube-frame`.
- `cube-ocr`, `cube-voice` (on `cube-onnx`), `cube-dirs` (where files live), `cube-http` (certificates and proxy: every HTTP agent starts there). `lab/`: dated spike notes and throwaway probes, not product code.
- Debug mode (`config::debug`) keeps the last 50 looks (screenshot, conversation, reply, timings) in `looks/` in the settings folder. On in builds from source, off in GitHub releases; `CUBE_DEBUG=1` or `0` overrides.
- `examples/pet/`: a Tauri desktop pet that users copy and restyle with their own agents, outside the workspace (on Linux it needs WebKitGTK headers). `src-tauri/` is the Rust shell for window and socket rules, `src/` the page, `character/` who the pet is; `src/cube.js` is the page's API, documented in `examples/pet/AGENTS.md`, which is written for those agents.

## The TUI's conventions

- Confirmation: `Doubt` in `tui.rs`, one box for all, drawn like an approval. Only for what loses or stops something; what can be undone or resumed just happens, and the message says how to get it back. `y` does it, `n` and Esc never do, a variant has its own letter, Enter does nothing. Buttons say the verb ("Delete"), not "Yes". An approval or question that comes up goes first, and no key meant for one may answer the other.
- Messages: what happened or is wrong, then what to do: "No model chosen for X. Press Enter to choose one." One sentence has no final full stop, two or more all do. Failures are "Couldn’t …: reason" in LightRed. Yellow: you need to do something. Green: done.
- Footers are `Key verb`, in this order: the main action, ↑↓, other keys, Esc, Ctrl+C. One word per action: ↑↓ "choose" in a list and "scroll" in text, typing "search", removing "delete", Esc "back" from a screen, "cancel" for an edit or a question, "close" for a list over the log.
- Separators: a " · " only where nothing below fits, never a semicolon, "|" or dash in its place. Label and value take a colon, two thoughts two sentences, counts and state in a title parentheses (`with_facts`), short facts commas, or two spaces where they are scanned. What is left for the dot: whole items run together on one line that may have commas of their own (the lines of a command, cells of a narrow table, files changed and created). Curly quotes and apostrophes.

## Documentation

- When user-visible behavior changes, update the relevant guide in `docs/` in the same change. Start at [docs/README.md](docs/README.md). Extend an existing guide when possible and link any new guide from that index.
- Write for someone using Cube. Give steps, exact keys and setting names, what to expect, and any risks or OS differences. Check examples against the CLI and the settings users see.
- Keep the root README to an introduction, a way to get started and links. Keep feature instructions in the guides. Put experiments, benchmarks and design notes in `lab/`, and keep example-specific instructions with the example.

## Before you finish

- `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test --workspace`. CI runs both on all three OSes.
- If you touched another OS's code: `lab/probes/xcheck/xcheck.sh <target> clippy`.
- If you touched `examples/pet/`: `cargo clippy --manifest-path examples/pet/src-tauri/Cargo.toml --all-targets -- -D warnings`, `cargo test --manifest-path examples/pet/src-tauri/Cargo.toml`, and a run against `cube rehearse`. Keep its `AGENTS.md` in sync with `src/cube.js` and `src-tauri/src/view.rs`.

## Rules

- A platform API change goes in `contract.rs` and in all three backends. A missing capability returns an empty answer (None, false, an Err that says why); don't remove it with `cfg`. Coordinates are global with a top-left origin; role names follow macOS AX.
- Vision first: everything must work with no accessibility tree (games). The accessibility tree is only a shortcut.
- A pet brings its character (persona, expressions) in its `hello` and makes its own voice. Nothing about a particular pet goes in Cube.
- Socket protocol: keep `examples/README.md` in sync. Bump `PROTOCOL` only for breaking changes.
- Never commit or print screen captures, saved looks, OCR listings, transcripts, sessions, audit logs, API keys or other PII.
