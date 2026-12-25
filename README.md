# Cube - Computer use AI Harness

Cube lets an AI model look at your screen and use your apps the way you do: it reads what's on screen, then clicks, types and scrolls. Give it a task, or leave it running and talk to it while you work. It runs on macOS, Linux and Windows.

<div align="center">
  <p><strong>Desktop Pet Demo</strong></p>
  <video src="https://github.com/user-attachments/assets/5f773cbb-b582-445a-94b2-af2ab0a6ff0a" width="800" controls></video>
</div>

<div align="center">
  <img src="cube.png" alt="Cube's terminal UI after a task" width="800">
</div>

## Solution Overview

Cube works **vision first**. Every step it takes a screenshot, reads the text in it with local OCR, and asks the model what to do. When an app exposes its accessibility tree, Cube uses it as a shortcut for more precise targets, but it never depends on it. That is why it works in a video game as well as in a text editor.

When it acts, Cube tries from the **gentlest ways**:

1. Press the control directly through accessibility, without moving the cursor
2. Send the click or keystroke to that one app, so your cursor and focus stay where they are
3. Only if you allow it, borrow your real cursor while Cube works and put it back when it hands control back, unless you've used the mouse or keyboard since

After each action Cube checks whether the screen changed. If nothing happened, it tells the model instead of blindly trying again.

## Notable Features

1. **Task mode**: `cube agent "rename the files on my Desktop by date"`, and Cube works until it's done or needs you
2. **Always-on mode**: Cube watches quietly, helps when it's useful, and waits while you're busy
3. **Talk to it anytime**: type a message in the terminal, or press Ctrl+T and speak. Ctrl+V pastes an image into your message, and so does dropping an image file on the terminal. Cube can say its replies out loud
4. **Window or screen**: work in the window in front, let Cube switch between your open windows (**Auto window** in Settings; it stops switching when you go to another window yourself, until you write again), or look at a whole display
5. **You stay in control**: a click or key press stops its actions, a pause key stops Cube, risky actions ask first, and security rules black out secrets such as private keys and API tokens before the model sees the screen
6. **Shell commands**: Cube can run commands too. When enabled, most LLMs usually try this first before touching computer use. On Linux, the activity log shows which files each command changed and read
7. **Ghost cursor**: on macOS and Windows you see where Cube is pointing without losing your own cursor
8. **Your own frontend**: a desktop pet, a voice assistant or a script can watch and steer Cube over a local socket ([example](examples/README.md)). [`examples/pet`](examples/pet/README.md) is a desktop pet your coding agent can restyle
9. **Local OCR and speech recognition**: reading the screen and hearing you happen on your machine
10. **Sessions**: quit Cube, or let it crash, and the next start continues the conversation, paused. Ctrl+L starts a new session and Ctrl+S opens older ones (or `cube --new`, `cube --resume`, `cube sessions`)

## Design Principles

1. Generic first: if it only works in well-behaved apps, it isn't done
2. Don't take the user's computer: act in the background whenever possible, and yield the moment they move
3. The model always knows what happened: no silent failures, no hidden retries
4. Measure before building: every change starts as a dated experiment in [lab/](lab/README.md) with numbers

## Drawbacks

1. **Speed**: every step is a screenshot plus a model call, so a step takes seconds
2. **Privacy**: screenshots go to the model provider you choose. Use a local model if that matters to you. Sessions stay on your computer, in the `sessions` folder of Cube's settings folder, readable only by your user. They hold your messages and the images you paste, window titles, the model's replies and reasoning, and the output of shell commands, which can contain secrets: security rules don't catch everything. They hold none of the screenshots Cube takes. Delete sessions in the Ctrl+S list, or turn off **Save sessions** in Settings to keep conversations in memory only
3. **Cost**: cheap with a small model, but always-on mode looks at the screen many times an hour
4. **Not every app listens**: some ignore background input, so Cube needs to borrow your cursor, which you have to allow

## Requirements

1. A model that accepts images and can call tools
2. **macOS**: permission for your terminal app under Accessibility, Screen Recording and Input Monitoring. On an Intel Mac, ONNX Runtime for OCR and voice (`brew install onnxruntime`)
3. **Linux**: KDE, GNOME, Hyprland, Sway or X11
4. **Windows**: tested on Windows 10

## Getting Started

Run the installer for your system or download Cube from [Releases](../../releases).

**macOS and Linux** ([install.sh](install.sh))

```sh
curl -fsSL https://raw.githubusercontent.com/OrbFrontend/Cube/main/install.sh | sh
```

**Windows in PowerShell** ([install.ps1](install.ps1))

```powershell
irm https://raw.githubusercontent.com/OrbFrontend/Cube/main/install.ps1 | iex
```

Run `cube` to start. On Linux and Windows, run `cube setup` first.

In Settings, choose an endpoint, enter your API key if needed, and select a model. Then type your first task in chat.

## License

MIT. See [LICENSE](LICENSE).
