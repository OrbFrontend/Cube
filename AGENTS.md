# Cube

Cube is a native Rust harness for computer use. It operates desktop apps from screenshots, with OCR and the accessibility tree as optional shortcuts, and simulated input. Desktop only: macOS, Linux, Windows.

## Architecture

- `cube-core`: the task loop (`agent`), always-on mode (`ambient`), settings, per-OS wording (`os.rs`). Frontends talk to it only through `ambient::Handle`.
- `cube-cli`: the TUI and commands. `cube-host`: voice and the app socket (protocol in `examples/README.md`).
- `cube-llm`: OpenAI-compatible and Anthropic requests, and the transcript.
- `cube-platform`: picks `cube-mac` / `cube-linux` / `cube-windows`; `contract.rs` is the interface, shared types are in `cube-frame`.
- `cube-ocr`, `cube-voice` (on `cube-onnx`), `cube-dirs` (where files live). `lab/`: dated spike notes and throwaway probes, not product code.
- `pet/`: the Tauri desktop pet, outside the workspace (it needs WebKitGTK headers). A Rust shell for window and socket rules, and a web page in `ui/` that users restyle; `ui/cube.js` is the page's API, documented in `pet/README.md`.

## Before you finish

- `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test --workspace`. CI runs both on all three OSes.
- If you touched another OS's code: `lab/probes/xcheck/xcheck.sh <target> clippy`.
- If you touched `pet/`: `cargo clippy --manifest-path pet/Cargo.toml --all-targets -- -D warnings` and `cargo test --manifest-path pet/Cargo.toml`. Keep `pet/README.md` in sync with `ui/cube.js`.

## Rules

- A platform API change goes in `contract.rs` and in all three backends. A missing capability returns an empty answer (None, false, an Err that says why); don't remove it with `cfg`. Coordinates are global with a top-left origin; role names follow macOS AX.
- Prompts and UI text that differ by OS come from `cube-core/src/os.rs`. Never hardcode "Mac", "cmd" or key names.
- Vision first: everything must work with no accessibility tree (games). The accessibility tree is only a shortcut.
- Socket protocol: keep `examples/README.md` in sync. Bump `PROTOCOL` only for breaking changes.
- Never commit or print screen captures, saved looks, OCR listings, transcripts, audit logs, API keys or other PII.
