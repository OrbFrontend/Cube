# Cube

Cube lets an AI model use your desktop apps on macOS, Linux and Windows. It can read a window, click, type and scroll. Give it one task or keep it open in a terminal and talk to it while you work.

<div align="center">
  <p><strong>Desktop Pet Demo</strong></p>
  <video src="https://github.com/user-attachments/assets/5f773cbb-b582-445a-94b2-af2ab0a6ff0a" width="800" controls></video>
</div>

<div align="center">
  <img src="cube.png" alt="Cube's terminal UI after a task" width="800">
</div>

___

[User guide](docs/README.md) · [Releases](https://github.com/OrbFrontend/Cube/releases)

**Cube can click and type without asking first.** Stay nearby and press **Esc** on Cube’s main screen to pause. For sensitive work, use a separate account or virtual machine. [Choose what Cube can see and do](docs/privacy.md).


## Getting started

Run the command for your system. You can also [download a release](https://github.com/OrbFrontend/Cube/releases), extract the archive and keep the files together.

### macOS and Linux

Run the [installer](../install.sh) in a terminal.

```sh
curl -fsSL https://raw.githubusercontent.com/OrbFrontend/Cube/main/install.sh | sh
```

### Windows

Run the [installer](../install.ps1) in PowerShell.

```powershell
irm https://raw.githubusercontent.com/OrbFrontend/Cube/main/install.ps1 | iex
```

Open a new terminal and run `cube --version`. If the command is missing, check that `~/.local/bin` on macOS or Linux, or `%LOCALAPPDATA%\Programs\Cube` on Windows, is on your PATH. For a manual download, run the executable from the extracted folder.


## Using Cube

Run `cube` to start a conversation. Press **Tab** for Settings or type `/help` for commands and shortcuts.

- [Work with apps, use voice and resume a conversation](docs/using-cube.md)
- [Choose a model and manage costs](docs/models.md)
- [Run shell commands and review permissions](docs/shell-access.md)
- [Run a single task from the command line](docs/command-line.md)
- [Try the desktop pet](examples/pet/README.md) or [connect another app](examples/README.md)

## License

[MIT](LICENSE)
