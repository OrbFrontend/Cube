# Cube - An AI That Uses Your Computer

Cube lets an AI model look at your screen and use your apps the way you do: it reads what's on screen, then clicks, types and scrolls. Give it a task, or leave it running and talk to it while you work. It runs on macOS, Linux and Windows.

## Problem Statement

Most "computer use" agents work well only in apps built for them: web pages with clean markup, apps with a complete accessibility tree. Everything else (games, custom-drawn apps, remote desktops) leaves them blind. They also tend to take over your mouse and keyboard, so you can't use the computer while they work.

## Solution Overview

Cube works **vision first**. Every step it takes a screenshot, reads the text in it with local OCR, and asks the model what to do. When an app exposes its accessibility tree, Cube uses it as a shortcut for more precise targets, but it never depends on it. That is why it works in a video game as well as in a text editor.

When it acts, Cube uses the **gentlest way that works**:

1. Press the control directly through accessibility, without moving the cursor
2. Send the click or keystroke to that one app, so your cursor and focus stay where they are
3. Only if you allow it, borrow your real cursor for a moment and put it back

After each action Cube checks whether the screen changed. If nothing happened, it tells the model instead of blindly trying again.

## Notable Features

1. **Task mode**: `cube agent "rename the files on my Desktop by date"`, and Cube works until it's done or needs you
2. **Always-on mode**: Cube watches quietly, helps when it's useful, and waits while you're busy
3. **Talk to it anytime**: type a message in the terminal, or press Ctrl+T and speak. Cube can say its replies out loud
4. **Window or screen**: work in the window in front, or look at a whole display
5. **You stay in control**: a click or key press stops its actions, a pause key stops Cube, risky actions ask first, and Cube holds off while apps you exclude are in front
6. **Shell commands**: Cube can run commands in a sandbox when that's easier than clicking, and asks before each one
7. **Ghost cursor**: on macOS and Windows you see where Cube is pointing without losing your own cursor
8. **Any model**: OpenRouter, Anthropic, OpenAI, Gemini, or a local server like llama.cpp, Ollama or LM Studio
9. **Your own frontend**: a desktop pet, a voice assistant or a script can watch and steer Cube over a local socket ([example](examples/README.md))
10. **Local OCR and speech recognition**: reading the screen and hearing you happen on your machine

## Design Principles

1. Generic first: if it only works in well-behaved apps, it isn't done
2. Don't take the user's computer: act in the background whenever possible, and yield the moment they move
3. The model always knows what happened: no silent failures, no hidden retries
4. Measure before building: every change starts as a dated experiment in [lab/](lab/README.md) with numbers

## Drawbacks

1. **Speed**: every step is a screenshot plus a model call, so a step takes seconds, not milliseconds
2. **Privacy**: screenshots go to the model provider you choose. Use a local model if that matters to you
3. **Cost**: cheap with a small model, but always-on mode looks at the screen many times an hour. Cube shows what it has spent
4. **Not every app listens**: some ignore background input, so Cube needs to borrow your cursor, which you have to allow

## Requirements

1. A model that accepts images and can call tools
2. An API key for an OpenAI-compatible or Anthropic endpoint (OpenRouter by default), or a local model server
3. [Rust](https://rustup.rs), to build Cube
4. **macOS**: permission for your terminal app under Accessibility, Screen Recording and Input Monitoring
5. **Linux**: KDE, GNOME, Hyprland, Sway or X11, and ONNX Runtime 1.17+ for OCR and voice (`sudo apt install libonnxruntime-dev`)
6. **Windows**: tested on Windows 10. The app socket isn't available there yet

## Getting Started

```sh
cargo install --path crates/cube-cli   # builds the `cube` command
cube                                   # open the terminal UI
```

In the terminal UI, press Tab for Settings and enter your endpoint, API key and model. Then type to Cube, or run a one-off task with `cube agent "your task"`. `cube setup` checks permissions and your key, and `cube help` lists every command.

## License

MIT. See [LICENSE](LICENSE).
