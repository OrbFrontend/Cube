# Cube

Cube lets an AI model work in your desktop apps on macOS, Linux and Windows. Ask it to type a list in a document, summarize a window or watch a download. You can also give it access to a project folder to edit files and run commands.

[First task](docs/getting-started.md) · [User guide](docs/README.md) · [Command line](docs/command-line.md) · [Build an app](examples/README.md)

## Install Cube

Use the installer for your system or [download a release](https://github.com/OrbFrontend/Cube/releases) and keep the extracted files together.

**macOS and Linux** — [View the installer](install.sh)

```sh
curl -fsSL https://raw.githubusercontent.com/OrbFrontend/Cube/main/install.sh | sh
```

**Windows PowerShell** — [View the installer](install.ps1)

```powershell
irm https://raw.githubusercontent.com/OrbFrontend/Cube/main/install.ps1 | iex
```

## Start a conversation

1. Open a new terminal and run `cube --version`. On Linux and Windows, run `cube setup`. On macOS, [grant your terminal desktop access](docs/getting-started.md#enable-desktop-access).
2. Run `cube`, press **Tab** for Settings and open **Model**. The default endpoint is a local llama.cpp server. Start your own server or [enter a hosted provider’s URL and API key](docs/models.md#choose-a-provider). Open **Model** in that panel and choose a model that can read images and use tools.
3. Return to chat with **Esc** twice. Press **Enter** to send a message or **Ctrl+R** to [try a task in a blank document](docs/getting-started.md#try-a-task).

**Cube can click and type without asking.** With the default settings, the model can see the first window you switch to after each message. Press **Esc** on the main screen to pause. [Choose what to share or turn off desktop access](docs/privacy.md#choose-what-to-share).

<div align="center">
  <img src="cube.png" alt="Cube's terminal interface after a task" width="800">
</div>

## Use Cube your way

- [Work in the terminal](docs/using-cube.md) with text, images or voice. Type `/help` for shortcuts.
- [Run one task](docs/command-line.md#run-one-task) with `cube agent` or [work on files without sharing your screen](docs/shell-access.md#work-with-files-only).
- [Connect a script or GUI](examples/README.md) to Cube. Run `cube ambient` to use your interface on its own.

### [Desktop pet demo](examples/pet/README.md)

<div align="center">
  <video src="https://github.com/user-attachments/assets/5f773cbb-b582-445a-94b2-af2ab0a6ff0a" width="800" controls></video>
</div>

## License

[MIT](LICENSE)
