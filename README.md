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
3. **Talk to it anytime**: type a message in the terminal, or press Ctrl+T and speak. Ctrl+V pastes an image into your message, and so does dropping an image file on the terminal. Cube can say its replies out loud. Type `/` to choose a command: `/compact`, `/clear`, `/cd`, `/rewind`, `/agents`, `/resume`, `/model` or `/help`. Before your first message, `/cd` changes the folder Cube works in: type part of a folder's name to find it. After a reply, the empty message box suggests your next message: press → to use it, or turn **Suggest messages** off in Settings
4. **Window or screen**: work in the window in front, let Cube switch between your open windows (**Auto window** in Settings; it stops switching when you go to another window yourself, until you write again), or look at a whole display
5. **You stay in control**: a click or key press stops its actions, a pause key stops Cube, and security rules black out secrets such as private keys and API tokens before the model sees the screen
6. **Shell commands**: Enable `shell` in **Settings › Tools** to let Cube run commands, open images and follow project instructions in `AGENTS.md`. Images go to your model provider without redaction. On Linux, the activity log lists the files each command read or changed. See [Shell access](#shell-access) for permissions.
7. **Background agents**: turn on `agents` in Settings › Tools, and Cube can hand tasks to up to four agents that work on their own while it goes on with you. They run shell commands side by side, and take turns on the computer if **Capture scope** is Auto window or Displays. You, then Cube itself, always go first. `/agents` shows what each did and stops one. They use Cube's model, or an endpoint and model of their own (Settings › Subagent model). They cost extra model calls, and use at most 80% of your hourly budget
8. **Ghost cursor**: on macOS and Windows you see where Cube is pointing without losing your own cursor
9. **Your own frontend**: a desktop pet, a voice assistant or a script can watch and steer Cube over a local socket ([example](examples/README.md)). [`examples/pet`](examples/pet/README.md) is a desktop pet your coding agent can restyle
10. **Local OCR and speech recognition**: reading the screen and hearing you happen on your machine

## Design Principles

1. Generic first: if it only works in well-behaved apps, it isn't done
2. Don't take the user's computer: act in the background whenever possible, and yield the moment they move
3. The model always knows what happened: no silent failures, no hidden retries
4. Measure before building: every change starts as a dated experiment in [lab/](lab/README.md) with numbers

## Shell access

Cube runs commands in a sandbox by default. Commands can edit files in the folder where you started Cube, or the entire repository if you started inside one, commits included. Starting in your home folder gives commands no automatic access to your personal files. Use `/cd` before your first message to choose a work folder.

In **Settings › Shell access**, choose **Block**, **Ask** or **Allow** for each permission. By default, Cube asks before a command reads or changes other personal files, connects to the network, uses apps and services or reads extra environment variables.

- **Allow once** grants the access shown for this request.
- **Allow all shell requests this session** grants every permission set to **Ask** for Cube and its background agents. If nothing is set to **Block**, subsequent commands run outside the sandbox.

On Windows, the sandbox limits files and environment variables, but not the network or every app and service. Cube therefore also asks before each command, unless you set **Run commands** to **Allow**. To open a folder to commands, Cube adds entries to its permissions, which stay after Cube quits. `cube permissions` lists them and `cube permissions --remove` takes them off.

See [Shell access details](SANDBOX.md) for exceptions and platform differences.

## Safety
1. On Windows, shell commands always have network access, and can read files that every user of the computer can read. That often includes other drives.
2. Cube doesn't ask before it clicks or types, on any platform. That includes sending, paying and deleting, and anything it types into a terminal, which runs outside the sandbox. Turn off `computer` in **Settings › Tools** if you only want the shell.
3. Don't leave it alone on a machine with data you can't afford to lose.
4. If you can't be arsed to use a VM, run Cube under a different user account.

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

In Settings › Model, choose an endpoint, enter your API key if needed, and select a model. Then type your first task in chat.

## License

MIT. See [LICENSE](LICENSE).
