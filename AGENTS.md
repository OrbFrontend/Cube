# Cube

Cube is a desktop automation platform written in Rust for macOS, Linux and Windows.

## Architecture

The Rust workspace lives in `crates/`.

- **Frontends** — `cube-cli` provides commands and the TUI. `cube-host` provides voice and the local app socket.
- **Engine** — `cube-core` runs tasks, always-on mode and background agents. It owns sessions, tools and access policy.
- **Models** — `cube-llm` builds model requests from the conversation and handles provider protocols.
- **Desktop** — `cube-platform` exposes a common API over the three OS backends. `cube-frame` holds their shared types.

Keep the engine independent of frontends. Keep provider and OS details behind their respective APIs.

## Guardrails

- Never print or commit screen captures, saved looks, OCR listings, transcripts, sessions, audit logs, API keys or personal data.
- Desktop control must work from screenshots alone. OCR and accessibility are optional.

## Before finishing

```sh
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --tests
```

- Always-on or agent changes need `cargo test -p cube-core --lib -- --ignored subagent:: ambient:: --skip replay_look` (loopback required).
- For another OS, run `lab/probes/xcheck/xcheck.sh <target> clippy`.

```sh
cargo clippy --manifest-path examples/pet/src-tauri/Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path examples/pet/src-tauri/Cargo.toml
```
