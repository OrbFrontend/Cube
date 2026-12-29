# Cube

Cube lets an AI model use your desktop apps on macOS, Linux and Windows. It can read a window, click, type and scroll. It can also double as a minimal coding harness if 
you want to use it that way.

[Build your own interface](examples/README.md) on top of Cube. A GUI, a desktop pet or a script can send tasks, follow progress and handle approvals. Run `cube ambient` to use your app without the terminal UI.

<div align="center">
  <p><strong>Desktop Pet Demo</strong></p>
  <video src="https://github.com/user-attachments/assets/5f773cbb-b582-445a-94b2-af2ab0a6ff0a" width="800" controls></video>
</div>

<div align="center">
  <img src="cube.png" alt="Cube's terminal UI after a task" width="800">
</div>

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

[User guide](docs/README.md)

## License

[MIT](LICENSE)
