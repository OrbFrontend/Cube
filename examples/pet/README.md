# A desktop pet for Cube

A small cube that sits on your desktop, shows what Cube is doing, and lets you answer and steer it. It is a plain [Tauri](https://tauri.app) app, made to be changed.

**Make your own.** Copy this folder, open it in your coding agent, and say what you want:

> Read AGENTS.md, then make me a pet that looks like a sleepy orange cat.

It can also have a character and a voice of its own:

> Read AGENTS.md, then make me a talking scientist dog, dry and a little vain, with a face for when it is proud and one for when it is embarrassed.

[AGENTS.md](AGENTS.md) tells the agent all it needs: what Cube sends, the few rules that matter, and how to check the result.

**Run it.** With Rust installed (on Linux, also [Tauri's packages](https://tauri.app/start/prerequisites/)):

```
cargo run --release --manifest-path src-tauri/Cargo.toml
```

**Install it.** `cargo install tauri-cli`, then `cargo tauri build` in this folder. The installer is in `src-tauri/target/release/bundle/`.

Start Cube before or after; the pet is grey until it finds it. Click the pet for its menu, drag it to move it.

On Windows and macOS the pet is left out of screenshots and screen recordings, so that Cube doesn't see it. To show it in yours, set `contentProtected` to `false` in `src-tauri/tauri.conf.json`. Linux has no way to leave a window out, so there Cube may see the pet in its screenshots.
