# Cube - Computer use AI Harness

Cube lets an AI model look at your screen and use your apps the way you do: it reads what's on screen, then clicks, types and scrolls. Give it a task, or leave it running and talk to it while you work. It runs on macOS, Linux and Windows.

<div align="center">
  <p><strong>Desktop Pet Demo</strong></p>
  <video src="https://github.com/user-attachments/assets/42691b2f-a6e8-4c7e-bfd8-2d2edde37c25" width="800" controls></video>
</div>

<div align="center">
  <img src="cube.png" alt="Cube's terminal UI after a task" width="800">
</div>

## Solution Overview

Cube works **vision first**. Every step it takes a screenshot, reads the text in it with local OCR, and asks the model what to do. When an app exposes its accessibility tree, Cube uses it as a shortcut for more precise targets, but it never depends on it. That is why it works in a video game as well as in a text editor.

When it acts, Cube uses the **gentlest way that works**:

1. Press the control directly through accessibility, without moving the cursor
2. Send the click or keystroke to that one app, so your cursor and focus stay where they are
3. Only if you allow it, borrow your real cursor while Cube works and put it back when it hands control back, unless you've used the mouse or keyboard since

After each action Cube checks whether the screen changed. If nothing happened, it tells the model instead of blindly trying again.

## Notable Features

1. **Task mode**: `cube agent "rename the files on my Desktop by date"`, and Cube works until it's done or needs you
2. **Always-on mode**: Cube watches quietly, helps when it's useful, and waits while you're busy
3. **Talk to it anytime**: type a message in the terminal, or press Ctrl+T and speak. Cube can say its replies out loud
4. **Window or screen**: work in the window in front, or look at a whole display
5. **You stay in control**: a click or key press stops its actions, a pause key stops Cube, risky actions ask first, and security rules black out secrets such as private keys and API tokens before the model sees the screen
6. **Shell commands**: Cube can run commands when that's easier than clicking, and asks before each one. Whatever they started stops when Cube does; if something is still running when you quit, you can choose to leave it
7. **Ghost cursor**: on macOS and Windows you see where Cube is pointing without losing your own cursor
8. **Any model**: OpenRouter, Anthropic, OpenAI, Gemini, or a local server like llama.cpp, Ollama or LM Studio
9. **Your own frontend**: a desktop pet, a voice assistant or a script can watch and steer Cube over a local socket ([example](examples/README.md)). [`examples/pet`](examples/pet/README.md) is a desktop pet your coding agent can restyle
10. **Local OCR and speech recognition**: reading the screen and hearing you happen on your machine

## Design Principles

1. Generic first: if it only works in well-behaved apps, it isn't done
2. Don't take the user's computer: act in the background whenever possible, and yield the moment they move
3. The model always knows what happened: no silent failures, no hidden retries
4. Measure before building: every change starts as a dated experiment in [lab/](lab/README.md) with numbers

## Drawbacks

1. **Speed**: every step is a screenshot plus a model call, so a step takes seconds, not milliseconds
2. **Privacy**: screenshots go to the model provider you choose. Use a local model if that matters to you
3. **Cost**: cheap with a small model, but always-on mode looks at the screen many times an hour
4. **Not every app listens**: some ignore background input, so Cube needs to borrow your cursor, which you have to allow

## Requirements

1. A model that accepts images and can call tools
2. An API key for an OpenAI-compatible or Anthropic endpoint (OpenRouter by default), or a local model server
3. **macOS**: permission for your terminal app under Accessibility, Screen Recording and Input Monitoring. On an Intel Mac, ONNX Runtime for OCR and voice (`brew install onnxruntime`)
4. **Linux**: KDE, GNOME, Hyprland, Sway or X11
5. **Windows**: tested on Windows 10

## Getting Started

Paste the command for your system into a terminal. It downloads the latest release, checks it, and installs it for your user only, without admin rights. When it finishes, it tells you what to run next. On Windows, it also adds Cube to the Start menu.

macOS and Linux:

```sh
curl -fsSL https://raw.githubusercontent.com/OrbFrontend/Cube/main/install.sh | sh
```

Windows, in PowerShell (not Command Prompt):

```powershell
irm https://raw.githubusercontent.com/OrbFrontend/Cube/main/install.ps1 | iex
```

Microsoft Defender can flag commands that download and run a script, whatever the script does. If it blocks this one, leave Defender on and install by hand, as described below.

macOS may warn you about pasting into Terminal. That is a general warning for text copied from a browser: choose Paste Anyway to go on. You can read [install.sh](install.sh) and [install.ps1](install.ps1) first.

Cube looks for updates when it starts. Press Enter to update, and Cube restarts by itself. You can also run `cube update`, or turn the check off in Settings › Check for updates. Builds from source don't update.

To remove Cube on Windows, delete `%LOCALAPPDATA%\Programs\Cube` and `%APPDATA%\Microsoft\Windows\Start Menu\Programs\Cube.lnk`.

To install by hand, download the archive for your system from [Releases](../../releases): macOS (Apple Silicon or Intel), Linux and Windows (x86_64 or ARM64). Unpack it and keep `cube` together with the library beside it (ONNX Runtime, for OCR and voice). The builds aren't signed. macOS stops a `cube` downloaded in a browser: run `xattr -d com.apple.quarantine cube` once, or allow it in System Settings → Privacy & Security. Windows may show SmartScreen: More info → Run anyway.

To build it yourself instead, with [Rust](https://rustup.rs) (on Linux, also ONNX Runtime 1.17+: `sudo apt install libonnxruntime-dev`):

```sh
cargo install --path crates/cube-cli
```

Run `cube` to open the terminal UI. On Linux and Windows, run `cube setup` first: it switches on what Cube needs and checks your desktop and key. On macOS, Settings shows which permissions are missing.

In the terminal UI, press Tab for Settings and choose your endpoint, API key and model; each endpoint keeps its own key and model. Then type to Cube, or run a one-off task with `cube agent "your task"`. Cube looks at nothing until your first message. `cube help` lists every command.

## License

MIT. See [LICENSE](LICENSE).
