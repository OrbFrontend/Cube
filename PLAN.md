# Cube: macOS spike plan (native Rust, ghost mouse, OpenAI-compatible models)

## Decisions so far
- Everything is native Rust. No sidecars and no Node.
- Mac came first, then Linux (labs 12–15) and Windows (lab 20). The platform interface is `cube-platform/src/contract.rs`, with shared types in `cube-frame`. Desktop only: no mobile.
- Models: any OpenAI-compatible `/v1/chat/completions` endpoint, without streaming. That covers llama.cpp server, Ollama, LM Studio and cloud providers alike.
- From pi we take one thing: the model can write and run code on the system, not only click.

## Ghost mouse: the agent acts without taking your cursor
- Tier 1, AX actions: `AXPress`, `AXSetValue`, `AXConfirm` and `AXRaise` on elements found in the accessibility tree. The real cursor never moves.
- Tier 2, events aimed at one process: `CGEventPostToPid` with a set location, sent to the target app only. Your cursor and focus stay where they are. Some apps ignore this (games, some Electron or Chromium views), so we test which work.
- Tier 3, fallback: a global `CGEventPost` that grabs your cursor briefly and puts it back. It asks first, the pet says "borrowing your mouse", and you can cancel.
- The ghost itself: a click-through overlay window draws a second cursor that glides to the target, with a ripple when it clicks. You always see what the agent is touching.

## Code execution (the pi lesson, built natively)
- One tool: `shell` (zsh with a timeout and a working dir). Files and `osascript` (AppleScript/JXA, which reaches many apps without clicks) go through it.
- Each script is shown in the approval panel before it runs. Tiers: ask every time, then allow this session, then trusted. Everything goes to a local audit log.
- Later: wrap shell runs in a `sandbox-exec` profile (filesystem allowlist, no network unless allowed).

## Spike architecture
- Crates:
  - `cube-core`: agent loop, tool registry, hooks, steering queue, cancel
  - `cube-mac`: ScreenCaptureKit, AX tree, ghost input
  - `cube-llm`: OpenAI-compatible client
  - `cube-app`: Tauri pet window, tray, hotkey
  - `cube-host`: what runs around the engine in any frontend (the voice, the app socket); frontends talk to the engine through cube-core's `ambient::Handle`
  - `cube-dirs`: where Cube keeps settings, models and the socket
- One turn: an AX snapshot, pruned to visible and interactive elements with IDs, plus an optional cropped screenshot with marks. The model replies with a single tool call in JSON, checked against a schema. After the action we check the screen changed; if not, we retry once.

## Milestones
1. A CLI to dump the AX tree of the frontmost app, plus `AXPress` on an element ID.
2. Test `CGEventPostToPid` clicking and typing in Safari, Finder, Notes, VS Code and Slack. Write down which work.
3. Ghost overlay cursor, plus the loop with a local VLM through LM Studio or Ollama on one task end to end.
4. Shell and osascript tools with the approval panel. Then pet states, the summon hotkey and the input bar.

## License
- Open source under MIT. The project itself is non-commercial, but MIT lets others use the code commercially. If that's not acceptable, the choice is a noncommercial license like PolyForm.
- Dependencies must be MIT, Apache-2.0 or BSD. pi and opensky are MIT and can be borrowed from with attribution. capri-desktop is PolyForm Noncommercial, so we take ideas from it only and never copy its code.
- Add `LICENSE` and a `cargo-deny` license check in milestone 1.
