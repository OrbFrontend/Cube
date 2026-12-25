# 74: opensky, fifth pass

Date: 2026-12-25. Source: github.com/saadkamal/opensky at `e989d92` (0.9.15, MIT), the 174 commits after `8576f42`, where lab 59 stopped. Commit messages were all read; the diffs only where Cube could have the same problem.

Checked by unit tests, loopback servers and clippy on all three OSes (`xcheck.sh`). Not run on a Windows, macOS or GNOME desktop.

## Built

| # | Area | Gap | Change |
|---|---|---|---|
| 1 | network | Cube trusted only the root certificates built into ureq, so every connection failed behind an antivirus or company network that signs with its own (opensky e1dcb22) | New crate `cube-http`, where every agent starts: the system's certificates, through `rustls-platform-verifier`. A Linux without any (a container) uses the built-in ones |
| 2 | network | With `HTTP_PROXY` set and no `NO_PROXY`, a request to a model on `127.0.0.1` went to the proxy as `CONNECT` (reproduced with ureq 3.6.0). The proxy set in Windows or macOS was ignored, and `ALL_PROXY=socks5://…` wasn't supported (opensky c3c5441, e215e74) | This computer is always reached directly, and so is the local network without encryption. Windows' manual proxy comes from ureq, macOS's from `scutil --proxy`. SOCKS is on. A failed model call reads the setting again before the next try, since a VPN program can change it. No PAC, and no GNOME or KDE proxy settings: only the variables on Linux |
| 3 | Windows | Chromium apps can count a wheel event twice when the pointer got there less than about 45 ms before; Cube waited 30 ms (opensky 4069bb5) | 100 ms, with the pointer held in place (`Pin`) |
| 4 | GNOME | With several monitors, GNOME can hold a frame back; after 400 ms Cube took the old one for the current. Cursor ID 0 means the pointer is on another monitor, but Cube kept the old place (opensky 9cc6c00) | The stream is paused and resumed again every 150 ms until a frame comes. ID 0 clears the place, and `cursor` asks the other monitors. KWin sends ID 0 for "no news", so only on GNOME. Cube keeps working on the monitor it was on: finding your pointer on another one, or putting it back there, doesn't move the work |
| 5 | core | `type_text` presses Return for a line break, which sends an unfinished message in a chat (opensky 3e84a98) | `line_break: "shift+return"` on `type_text`, on all three OSes. The model chooses. Opensky presses Shift+Enter in every browser and Electron window, but that goes up a cell in Google Sheets and runs the cell in Jupyter |
| 6 | voice | The first 200 ms were taken for the room's noise: talking at once made the threshold louder than the voice (opensky a4667a7) | The room is the quietest 5% of the last 3 s, and what was heard is judged again when that changes |
| 7 | voice | Whisper takes short requests for another language (opensky b56f7e4) | The system's languages count ×10 and English ×3, unless the system is only in English. Cube has every language's score already, so it costs nothing |
| 8 | downloads | A dropped connection or a busy host ended a download, and the next try started over (opensky 49b7f5b, f08d3d6) | Up to 4 tries in a row that get less than 1 MB further, 1, 2 and 4 s apart, carrying on with `Range` |
| 9 | core | Repeats were caught only when nothing changed on screen (opensky 2de0e0c, 8a88b24, 101cb0e) | `Repeats`: the same batch runs at most 5 times in 10 minutes; one button, or a value and Tab, Down or Right, 12 times in a row. Then the steps are refused and the model is told why; if it insists, a task asks you, and always-on waits for a message (at the third refusal in a row). Batches you approve don't count against it |

Voice (6), a recording of a speech (whisper.cpp's `jfk.wav`) starting at the first word, at three volumes with three levels of hiss:

| | Before | After |
|---|---|---|
| "Heard nothing" | 9 of 9 | 0 of 9 |
| Heard to the end | 0 of 9 | 8 of 9 (the quietest in the loudest hiss ends at 2.9 s) |

With half a second of quiet before it, both end at the same moment in all 9.

## Left for a machine

- **Windows 3**: scroll in Chrome with Borrow cursor, and measure the distance.
- **GNOME 4**: two monitors, a still screen, the pointer moved between them; scale 1.25. Also whether it helps with full-screen apps (lab 61).
- **Network 1, 2**: a computer with a company certificate; the proxy settings of Windows and macOS.
- **5**: whether models use `line_break` in chats.
- **7**: short requests in other languages.

## Not needed

- X11 characters without a key: Cube lends each its own key and keeps it (lab 27).
- Scan codes, Store app windows, scroll events on Apple silicon, blank IDs in streamed calls, several calls in one reply, Windows on ARM: Cube has them.
- Electron, Codex, Gemini Live, the bar, its updater and its CI.
