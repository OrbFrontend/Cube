[Cube user guide](README.md)

# Install Cube and try your first task

You need a desktop and a model that accepts images and can call tools. You can use a provider account with an API key or run a model on your computer.

**Cube can act in your apps without asking first.** For your first task, close sensitive windows and use a blank document. Use a separate user account or a virtual machine if you need to isolate your files and accounts.

## Install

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

## Enable desktop access

| System | What to do |
| --- | --- |
| macOS | In **System Settings › Privacy & Security**, allow your terminal app under **Accessibility**, **Screen Recording** and **Input Monitoring**. Restart the terminal. On an Intel Mac, run `brew install onnxruntime` for text recognition and voice. |
| Linux | Use KDE, GNOME, Hyprland, Sway or X11. Run `cube setup` and follow the prompts for capture, input and the pause shortcut. On KDE, if setup requests it, run `cube grant-capture` and check again. |
| Windows | Run `cube setup` to check desktop access and the shell. Open the apps you want Cube to use without administrator privileges. |

If setup flags a missing API key or model, continue to the next step. You can run `cube setup` again on Linux or Windows after saving your settings.

## Connect a model

1. Run `cube`. Press **Tab**, select **Model** and press **Enter**.
2. On **Endpoint**, use **←** or **→** to choose your provider. For a local model, start its server first. See [Models and costs](models.md) for custom URLs.
3. If your provider needs a key, select **API key**, press **Enter**, paste the key and press **Enter** to save it.
4. Select **Model** and press **Enter**. Choose a model from the list or type its ID if the list is empty. Press **Enter** to confirm.
5. Press **Esc** to leave the panel and **Esc** again to return to chat.

## Try a task

1. Open a blank document in a text editor. Click in the document, then switch back to Cube.
2. Check the app named above the message box. If it is the wrong app, switch to the editor and back again.
3. Type the following request and press **Ctrl+R** to switch to that app and run it.

   > Type a three-item packing list for a day hike in this blank document. Leave it open and unsaved.

4. Let go of the keyboard and mouse. Look for the list in the editor and Cube’s reply in the terminal. To interrupt, click or press a key. To pause, use the [shortcut for your desktop](privacy.md#pause-or-take-over).

For an ordinary message, press **Enter**. Cube can answer without looking at your screen. [Learn the everyday controls](using-cube.md).

## Update Cube

By default, Cube checks for a new release at startup, in the background. If there is one, the main screen shows an **Update** line and you can keep working. When you’re ready, type `/update` to see what’s new, then press **y** to update and restart, or **n** for not now. Turn off **Settings › Check for updates** to skip the startup check.

Run `cube update --check` to check manually and `cube update` to install the latest release. Restart Cube after updating. You can also rerun the installer to repair an installation.
