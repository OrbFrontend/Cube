# 45: A pet stub for users' own agents

Date: 2026-12-20. Box: Windows 10 LTSC 2021 (19044), one 1920×1080 display at 100%, WebView2 159. Code: `examples/pet`, `crates/cube-host/src/sock.rs`, `crates/cube-cli/src/rehearse.rs`. Probes: `lab/probes/win-pet`.

## Why
The pet in lab 43 is one person's KDE pet, and its code isn't in this repository. Other users should get their own by copying a folder, pointing a coding agent at it and saying what they want, on any OS. So the stub has to work as it is, build like any Tauri app, and hold what an agent can't guess.

## Built
- **`examples/pet`**: a plain Tauri 2 app. `src/` is the page, no Node and no build step; `src-tauri/` is the shell; `tauri.conf.json` has the window and the installer. `AGENTS.md` is the brief for the user's agent. Not `pet/`: the KDE pet may still be an untracked `pet/` in its author's checkout, and git won't pull over it.
- **One view** (`view.rs`): the shell turns the protocol into a pose (six), a bubble, buttons that carry the line they send, and whether clicks pass. The page never handles the protocol. It also covers what is easy to miss: the 100 old log entries before `welcome`, a question that is logged as a reply too, a protocol it doesn't know.
- **The window** is mostly settings: `focusable`, `focus` and `visible` off, `alwaysOnTop`, `skipTaskbar`, `transparent`, `contentProtected`. Tauri's windows take clicks on their transparent parts, so on Windows and macOS the shell checks the pointer every 40 ms and takes clicks only on the page's solid parts. Linux gets lab 43's recipe: XWayland, dock type, no focus on map, an input shape.
- **`cube rehearse`**: the real app socket with no engine behind it. It plays every state, restarts once, and says pass, FAIL or can't tell. An agent can check its pet without a model, a key or the protocol.
- **A named pipe on Windows**, `\\.\pipe\cube-%USERNAME%`. `serve.rs` is now the same on every OS; `sock.rs` has listen, accept, close and peer pid for each. `PROTOCOL` is still 1.

## Why a named pipe

| Option | Verdict |
|---|---|
| Named pipe | **Chosen.** Node, tokio and Python's `asyncio` can use it, and it names the process at the other end |
| Unix socket | Windows has them, but Python 3.11 here has no `AF_UNIX`, and Node takes a path as a pipe name |
| TCP on localhost | Any user or web page on the machine can knock, so it would need a token |

By default every account may read a pipe, so Cube makes it with a rule of its own: this user only. That also keeps out the shell tool's AppContainer, which matters because anything that connects can approve shell commands. Both ends need overlapped I/O: on a plain handle a waiting read blocks every write.

## Two things in Cube the pet showed (Windows)
- **`ax::app_at` named the wrong app for web views.** UI Automation answers with the web view's process (`msedgewebview2`), so Cube didn't know the connected pet under the pointer and would not have refused a click on it. It now asks for the window at the point. The two agreed on all 690 points of a grid over this desktop (no web-view app open), in 23 ms instead of 1.7 s.
- **The pet was the first of Cube's app windows.** Tauri marks every window `WS_EX_APPWINDOW`. `cube agent` from a terminal takes the top window as its app, and controls under the pet's transparent parts were dropped. Windows that can't take focus are no longer listed.

## Tests on Windows

| Test | Result |
|---|---|
| Socket tests, now on every OS: greeting, backlog, four apps at once, a stuck client, a second Cube, peer pid | ✅ |
| The shell sandbox opens the pipe | Refused; the same command outside connects ✅ |
| `tauri build` | `cube-pet.exe` 6.4 MB, installers 1.6 MB (NSIS) and 2.3 MB (MSI) ✅. The installers weren't run |
| Release build against `cube rehearse`, real pointer: answer an approval and a question, drag, Cube restarts | All six checks pass ✅ |
| Clicks on the transparent corner; on the body while acting | Go to the app below ✅ |
| Focus after real clicks on the pet | Where it was ✅ |
| Capture affinity | Excluded ✅ |
| With a real `cube ambient` (dummy key, dead endpoint), and `client.py` beside it | Connects, shows the state, grey when Cube is killed ✅ |
| Closed from its menu and started again | Where it was left ✅ |

## Window probes

| Window | Focus |
|---|---|
| Plain, normal show | Takes it |
| `WS_EX_NOACTIVATE` at creation, or later but before the first show | Stays, also while moving and raising ✅ |
| Tk, even with `NOACTIVATE` set before showing | Taken during `withdraw` and the first `update_idletasks`, while still hidden |

## Not tested yet
- Linux and macOS: the pet and Cube are only linted for them from here (the pet with stand-ins for `pkg-config` and the C compiler). The Linux recipe is lab 43's, not run again in this code. Later: Linux in [lab 46](46-pet-on-kde.md). On macOS a click may still bring the pet's app to the front: it is a plain window, not a non-activating panel.
- The pet is in Alt+Tab's list by its window style; Tauri has no setting for that.
- Scaling other than 100%, several displays, Windows 11, a full-screen game under the pet.
- A user's agent making a pet from `AGENTS.md`.

## Licenses
Five crates every Tauri app pulls in are MPL-2.0 (`cssparser`, `cssparser-macros`, `selectors`, `dtoa-short`, `option-ext`), which `deny.toml` doesn't allow. The gate doesn't see them: the pet is outside the workspace, and nothing in Cube depends on it.
