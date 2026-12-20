# Cube

Cube is a Rust computer use AI harness that operates desktop using screenshots, accessibility APIs, and simulated input.
It has fullscreen mode and active-window mode, bidirectional voice integration and Tauri stub for user interactivity.

## Architecture

- `cube-cli` provides the terminal interface. `cube-host` manages voice and the app socket.
- `cube-core` runs tasks and ambient/always-on mode. `cube-llm` handles model requests.
- `cube-platform` exposes a common interface for the macOS, Linux, and Windows backends.

## Guidelines

- Never include personally identifiable information (PII).
- Prefer portable implementations. Isolate platform-specific code when necessary.
