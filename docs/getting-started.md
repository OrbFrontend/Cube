[Cube user guide](README.md)

# Install Cube and try your first task

You’ll need a desktop and a model that can read screenshots and call tools. You can use a hosted provider with an API key or a model server running on your computer. **Installing Cube doesn’t install a language model.**

## Install

The installers download the latest release for your system and check its checksum. Run the command for your system, then open a new terminal and run `cube --version`.

### macOS and Linux

Run the [shell installer](../install.sh) in a terminal.

```sh
curl -fsSL https://raw.githubusercontent.com/OrbFrontend/Cube/main/install.sh | sh
```

If the terminal can’t find `cube`, check that `~/.local/bin` is on your `PATH`.

### Windows

Run the [Windows installer](../install.ps1) in PowerShell.

```powershell
irm https://raw.githubusercontent.com/OrbFrontend/Cube/main/install.ps1 | iex
```

If PowerShell can’t find `cube`, reopen the terminal and check that `%LOCALAPPDATA%\Programs\Cube` is on your `PATH`.

### Manual download

[Download the archive](https://github.com/OrbFrontend/Cube/releases) for your operating system and processor (x86_64 or arm64). Extract the whole folder and keep its files together. From that folder, use `./cube` on macOS or Linux and `.\cube.exe` in PowerShell wherever this guide says `cube`.

## Enable desktop access

| System | Steps |
| --- | --- |
| macOS | In **System Settings › Privacy & Security**, grant your terminal app **Accessibility**, **Screen Recording** and **Input Monitoring**. Restart the terminal. On Intel Macs, run `brew install onnxruntime` if you want text recognition or voice. |
| Linux | On KDE, GNOME, Hyprland, Sway or X11, run `cube setup` and follow the prompts for capture, input and the pause shortcut. On KDE, run `cube grant-capture` if prompted, then repeat setup. On Wayland, check whether the sharing prompt includes a whole display. |
| Windows | Run `cube setup` to check desktop access and the shell. Open the apps you want Cube to use without administrator privileges. |

If setup reports a missing key or model, configure it below. To recheck access, press **r** on the main Settings page.

## Connect a model

1. Run `cube`. Press **Tab**, highlight **Model** and press **Enter**.
2. Choose where requests go.
   - **Local server** — Start the server and load a model. Keep `http://localhost:8080/v1` for llama.cpp if it matches your server. Otherwise press **Enter** on **Endpoint**, replace the address and press **Enter** to save.
   - **Hosted provider** — Find the [URL for your provider](models.md#choose-a-provider). Press **Enter** on **Endpoint**, replace the local address with that URL and press **Enter**.
3. If the server requires a key, select **API key**, press **Enter**, paste it and press **Enter** again.
4. Select **Model** and press **Enter**. Type to filter the list. Highlight the model you want and press **Enter**. If nothing is listed, type the exact model ID and press **Enter**.
5. Press **Esc** twice to return to chat.

## Try a task

**Close sensitive windows first.** Cube can send screenshots to your model and click or type without asking. Press **Esc** on Cube’s main screen to pause or resume. Learn the [pause shortcut for your system](privacy.md#pause-or-take-over) before switching apps.

1. Open a blank document in a text editor. Click in the document, then switch back to Cube.
2. Check the app name beside **Ctrl+R** above the message box. If it’s wrong, visit the editor and switch back.
3. Type this request and press **Ctrl+R**.

   > Type a three-item packing list for a day hike in this blank document. Leave it open and unsaved.

4. Let go of the keyboard and mouse. Cube should bring the editor forward and type the list. Check the document and the reply in Cube.

If Cube doesn’t switch apps, check that **Settings › Tools › computer** is on and **Capture scope** is **Active window**. If the app won’t come forward, press **Enter** to send the request and switch to it yourself. If the model doesn’t answer, [check the connection](models.md#if-the-model-doesnt-answer).

For the next message, try **Enter**. Cube can answer directly or use its tools. With **Active window**, [the first window you switch to after sending](privacy.md#the-window-you-go-to-after-a-message) can go to the model even for a general question.

## Update Cube

Release builds check for updates at startup by default. When you see **Update**, type `/update` to see what changed. Press **y** to install and restart or **n** to keep working. Turn off **Settings › Check for updates** to skip the startup check.

From a terminal, use `cube update --check` to check or `cube update` to install. Restart any open instances afterward. You can also rerun the installer. If you built Cube from source, update your checkout and rebuild it.
