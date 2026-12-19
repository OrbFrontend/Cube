# 22: Windows, first run on a real machine

Date: 2026-12-18. Goal: lab 20 built `cube-windows` compile-checked only. Run everything on a real Windows machine, fix what breaks, and write down what still hasn't run.

Machine: Windows 10 IoT Enterprise LTSC 2021 (19044), x64, one 1920x1080 display at 100%, Windows PowerShell 5.1. Rust 1.100.1 (`x86_64-pc-windows-msvc`, installed for this run) on Visual Studio Build Tools 2022 (MSVC 14.36, SDK 10.0.22000). The user's own session, with apps open (Firefox, the Claude desktop app, Settings minimized). Test targets were Cube's own: two Notepads and Calculator. LTSC has no Store apps: `calc.exe` starts the classic `win32calc`.

## Build and tests
| Check | Result |
|---|---|
| `cargo build` (whole workspace) | clean, 1 min 38 s from cold |
| `cargo clippy --all-targets` | clean |
| `cargo test` | **1 failure**: `tools::tests::approval_once_session_or_no`. The shell sandbox wrote to `C:\Windows\System32\WindowsPowerShell\v1.0\f.txt` (below). All pass after the fix |
| `cargo test -p cube-llm -- --ignored` (loopback sockets) | 8/8 pass |
| cube-windows unit tests (only compiled before) | all pass, plus 4 new (one needs a console of its own: `#[ignore]`) |

## The desktop, command by command
| Command | Result |
|---|---|
| `cube setup` | ✓ UI Automation, capture, hooks, OCR. ✗ sandbox before the fix, ✓ after. ✗ API key (not set yet at that point) |
| `cube displays`, `cube windows` | right. A minimized UWP app (Settings, suspended) is left out, as it should be |
| `cube shot --display 1` | 1920x1080 → 1440x810, ~220–300 ms (GDI). Covered windows via PrintWindow: 18–86 ms |
| `cube ax dump` Notepad | 18 nodes, 61 ms first, ~30 ms after. UIA rects, window bounds and capture agree at 100% |
| `cube ax dump --menus`, `cube menu --list` | Notepad's whole HMENU (30 commands, shortcuts included), 0 ms |
| `cube menu "Edit > Time/Date"` | inserted the time and date (posted `WM_COMMAND`, across processes) |
| `cube ax press` on win32calc | 7 × 6 = **42** by four UIA Invokes |
| `cube type` / `cube key` | Unicode, CJK and emoji typed right; `ctrl+a` then retype replaced the text |
| `cube click` (tier 2, window messages) | Notepad's caret moved to line 1; the real cursor didn't move |
| `cube ax dump --pid` Firefox / Claude (Electron) | 75 nodes 57 ms / 17 nodes 33 ms; with `--web` 290 nodes 94 ms / 281 nodes 105 ms |
| `cube watch 6` while Cube typed, clicked and hovered | none of it counted as the user's (`CUBE_MARK` works) |
| `cube ghost` | window visible, topmost, layered, click-through, tool window, display affinity 0x11 (`WDA_EXCLUDEFROMCAPTURE`); glides through its three points; absent from a display capture taken meanwhile |
| `cube` (TUI) in the desktop app's terminal | draws right; says the key is missing; Ctrl+C quits and restores the terminal |
| `cube ocr` | works; quality fixed below |

## What broke, and the fixes
1. **The shell sandbox never ran a command in the work dir.**
   - PowerShell in the AppContainer starts at `C:\` (or `$PSHOME`), not at the process's current directory. `Set-Location` to the work dir fails with "Access is denied": PowerShell 5.1 lists every folder above the path to fix its case, and the container can't list `C:\Users\<name>`. `FileSystem::` and `\\?\` paths fail the same way. Every relative path, so every file the model writes, missed the work dir.
   - Fix: the script mounts the work dir as a drive (`New-PSDrive Work … -Root [Environment]::CurrentDirectory`) and starts in `Work:`. A drive's root has nothing above it. Native programs (`cmd /c cd`) and absolute paths see the real directory. The tool's description tells the model about `Work:`.
   - Also: `Tools::new` canonicalizes the work dir, which on Windows gives `\\?\C:\…`. As a current directory, cmd falls back to `C:\Windows` ("UNC paths are not supported") and PowerShell can't mount it. The sandbox now uses the plain `C:\…` form.
   - Checked in the container: the work dir is readable and writable, by relative and absolute paths; system folders are readable; the user's home isn't; no network without `--net` (DNS fails).
2. **Errors came back as CLIXML.** With `-EncodedCommand` and a redirected stderr, Windows PowerShell writes errors as `#< CLIXML <Objs …><S S="Error">…_x000D__x000A_</S>`, and `-OutputFormat Text` doesn't change that. The model would have read XML, and `cube setup` showed only `#< CLIXML`. `plain_stderr` turns it back into console text: errors as written, warnings as `WARNING: …`, progress records dropped. A native program's own stderr, which lands outside the XML, is kept.
3. **Typing could reach another app.** SendInput goes to whatever window is in front when Windows routes the event. Nothing checked between batches.
   - Measured with a second Notepad as the victim: with no check, digits typed for Notepad went on into Calculator once it came to the front. With the check, Cube stops at the next batch: **0** characters reached the victim, and the target kept the 1184 sent before the switch.
   - Windows routes Cube's keys at once: the low-level hook sees each batch before SendInput returns. The lag is the app's own: 2000 characters sent to Notepad in 0.45 s had 342 on screen at 0.7 s and all of them at 2.5 s. Text already routed stays with the app when the user clicks another window (checked: all 2000 arrived, none leaked).
   - `ensure_front` now checks again after the 80 ms settle, and `type_text` checks before every batch.
   - Batches are now whole characters. The old split at a fixed 64 events could cut a surrogate pair (an emoji at the boundary) across two SendInput calls, against the comment's claim.
4. **OCR missed and misread small UI text.**
   - A 1440 px display frame of a dark web page, 25 words that should be found: 15 as is, 20 at 1.5x, 21 at 2x, 22 at 3x. A Notepad frame: as is, the status bar misreads ("IDO%", "Colg"); at 1.5x and 2x the menu bar merges ("Eile Edit"); at 3x everything reads.
   - Inverting dark frames added nothing on top of upscaling.
   - `recognize` now reads frames at up to 3x (`BitmapTransform`, cubic), within `OcrEngine::MaxImageDimension`. The cost is ~350 ms on a full display frame instead of ~80 ms, and ~110 ms on a Notepad window. Marks stay on the 0–1000 grid, so callers see no change.

5. **The approval prompt and its answers used the console's code page.** Files opened on `CONOUT$` and `CONIN$` carry raw bytes: on a code page 437 console the prompt's `·` came out as `┬╖`, and an accented answer to a question isn't valid UTF-8, so reading it fails and counts as no answer. `session::console_line` uses `WriteConsoleW` and `ReadConsoleW`. Checked with an accented answer plus 日本 typed into a 437 console. The prompt also showed the work dir as `\\?\C:\…`; `Tools::new` now keeps the plain path.

6. **Every approval was followed by "Continue this task?"** (all systems, not only Windows). The click and keys that answer an approval counted as a takeover, because only the answer to a question moved the quiet mark. Shell and desktop approvals move it too now, at the moment of the answer. Compiled and reviewed; not yet seen live, since it takes a person at the prompt.

## An agent task, end to end
`cube agent --steps 8` in an empty Notepad, OpenRouter with `anthropic/claude-haiku-5.5`: "type a shopping list with three fruits, one per line. Then insert the current time and date on a new line at the end using the Edit menu."
- Worked in 8 turns, 28 s, $0.0022; 55% of prompt tokens came from the cache. Per turn: OCR ~110 ms, accessibility ~47 ms, model ~2.2 s.
- The work was done at turn 3 (typing, Return, `Edit > Time/Date`). The model then doubted its own result for four turns and added a blank line above the date. The system prompt already says to call `done` in the turn the goal is met, so this is the model's decision, not the Windows layer.

`cube agent --code`: "write the numbers 1 to 5 to numbers.txt in the working directory, read the file back, and report the sum", approved by the user at the prompt. Three turns, $0.0006: the file landed in the work dir, and Cube answered 15. The user's click was detected as a takeover and Cube asked before going on.

## Not fixed, written down
- **Cube's own window switch drops what the old app hasn't processed.** `win::activate` attaches Cube's thread to the foreground thread (`AttachThreadInput`) to be allowed to switch. Run (`cube front`) while Notepad still had ~1900 typed characters queued, the switch lost them: Notepad stayed at 99, and the new window got none. The agent looks and calls the model between actions, so short text drains first. Long `type_text` followed at once by `open_app` or a key to another app would lose text.
- `cube ax dump --web` prints macOS attribute names (`AXManualAccessibility`, `AXEnhancedUserInterface`); on Windows both are always false. Debug output only.
- A text value in a snapshot is capped at 200 characters, so `ax dump --json` can't confirm long typing. The status bar's column can.

## Still not verified on Windows
- Display scaling other than 100%, and more than one monitor.
- WinUI/UWP targets, and Chrome/Edge as targets of clicks and typing (LTSC has no Store apps; Chromium ran only through the Claude app, read-only).
- Windows 11.
- Toast notifications from the unpackaged exe; `terminal_pid` in Windows Terminal and conhost.
- Esc and the right-Ctrl double tap pressed by a person (a click is detected, and Cube's own input is ignored).
- An elevated target (UIPI).
