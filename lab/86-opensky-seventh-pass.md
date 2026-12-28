# 86: opensky, since lab 78

Date: 2026-12-28. Source: github.com/saadkamal/opensky at `84ee4f2` (after 0.9.18, MIT), the 146 commits without merges since lab 78 (`a1515a1`), in two passes: the 77 since 2026-12-27 08:00 UTC, then the 69 before. All titles were read, and the diffs where Cube could have the same problem.

Checked by unit tests on macOS and Linux and clippy for all three systems. Linux input methods were tried for real, in Xvfb. Not tried: Mail, a Mac with another keyboard layout, a Windows desktop, a Wayland desktop with an input method, OpenAI's API.

## Built

| # | Area | Gap | Change |
|---|---|---|---|
| 1 | macOS | Mail keeps only one of two spaces in the middle of a typed event, and long prose goes 12 characters to an event: "One.  Two" (opensky 417fb2d) | What follows two spaces starts a new event |
| 2 | macOS | Two events in a row that start with a space make Mail and Safari take what follows out of order (opensky f81ad90). Cube keeps spaces with the text before them, so only a gap over 20 characters has them | 100 ms of rest around the second one |
| 3 | Windows | Each thread has its own keyboard layout. Cube looked up shortcuts in its own, which stays the one it started with: after a switch, or in an app with another one, a sign could be the wrong key (opensky cad0c56) | The layout of the control that gets the keys, asked once its app is in front. For the scan codes too |
| 4 | OpenAI | Some models stream only to organizations OpenAI has verified; every request failed with HTTP 400 (opensky a8d715c) | `stream` is a field Cube can leave out (`refused.rs`), with `stream_options`. Only when the error's `param` names it: without a stream, a slow reply can't be told from a dead connection |
| 5 | macOS | Shortcuts that no menu item has went by the places of a US keyboard: on a French one Cmd+A was Cmd+Q, Cmd+Z was Cmd+W (opensky 75bfbac) | `keys.rs` finds the character on the layout chosen now, Shift included. If no key has it and its usual place is another letter, nothing is pressed. Only the main thread may ask macOS, so it does twice a second at most while it waits (0.1 to 0.2 ms), and the other threads read that |
| 6 | Linux | An input method gets Cube's keys too (opensky 5ebdc70) | `ime.rs`: Fcitx 5 or IBus is off while Cube types and on again after, also after an error. X11 and wlroots only, see below |
| 7 | Windows | The input methods for Japanese and for Chinese in Taiwan take sent text for the start of a word, so Return sends nothing (opensky 41c52f9) | Off for the text, on again after |
| 8 | Clicks | A digit in the display of a calculator is too little of a big window: "No visible change", and the same key again was refused, so "55" never worked (opensky f0bdc3c, 19ba779) | A click that seems to do nothing gets the closer look typing has: a small change away from the point that holds still for a second counts. Costs that second only if something small did change |
| 9 | Disk | After a power cut, settings or an updated Cube could be an empty file (opensky 7308df6) | Both are flushed before the rename, as sessions were. Not the models: their hash is checked |
| 10 | Linux | `open_app` missed apps from the user's own Flatpak folder where `XDG_DATA_DIRS` lacks it (opensky f3598a6) | The folder is looked in |

Row 6 in a Debian container (Xvfb, openbox, xterm), "hello world" and a space:

| Input method on | xdotool | Cube | On again after |
|---|---|---|---|
| IBus, libpinyin | 合理咯我人类的 | hello world | yes |
| Fcitx 5, pinyin | 合理咯我人类的 | hello world | yes |

About 0.25 s for the text, 0.1 s of it the rest before it is on again.

## Measured, not taken

**English three times as likely on a computer that is only in English** (opensky 14aaa2a, for accents taken for Hindi). opensky runs Whisper base, Cube small. 92 short requests from macOS voices, clean and with white noise; how often the language was right:

| | Before | With ×3 |
|---|---|---|
| English, 8 voices (India, Britain, Australia, Ireland, South Africa, US), clean | 48 of 48 | 48 of 48 |
| The same with noise | 45 of 48 | 47 of 48 |
| 9 other languages, clean | 36 of 44 | 36 of 44 |
| The same with noise | 30 of 44 | 28 of 44 |

It gives as much as it takes. Synthetic voices, one run.

## Could be worth it

- **Simplified Chinese** (ee87d3d): Whisper has one Chinese for both kinds of characters. Of 4 requests by a mainland voice, Cube wrote 1 in traditional ones. opensky fixes it with a hint of common words, which Cube's recognizer has no way to give yet. Without its check for a voice, the hint makes words out of coughs.
- **Windows moves Whisper out to the disk when memory is full** (6cb05ef): 5 s to 2 minutes for the next sentence there. Not measured for Cube, which has it in its own process.
- **A Windows button that opens a dialog** (a167025) answers only once the dialog has closed. Cube then waits its 2 s, looks at the screen and doesn't press again, so it is only slow. opensky waits 0.4 s.
- **One processor left free for speech** (2775647): 9 s instead of 1.3 on a busy PC with four. That was whisper.cpp; Cube's runtime doesn't spin, and it was not measured here.
- **Input methods on KDE and GNOME with Wayland**, where keys go through the portal: opensky does nothing there either, and Cube's way wasn't tried.

## Not needed

- Google's streamed calls without a number that end in "stop" (c9db848), an ID used twice (9aa29d7), errors in the middle of a stream (94ecb2a, 4e17ba2): Cube handles them.
- Better words for a refused key or a used-up budget (792faa8, 8d55c3e, d28d349, d21a641): Cube shows what the provider said.
- Rights asked again for a reused process ID (c6c8a6d): Cube asks each time.
- Cube's own double click taken for yours (979b5f9), keys missed on some keyboards (fac963c): Cube's hooks see every event and know its own.
- A focus ring taken for a tick (cddddae): judged by the control's state (lab 76).
- Buttons a page made again (5c35611): Cube clicks a place, and finds the target again if it moved.
- Mac programs without an app ID (9362e89): Cube types to a process.
- Speech that hangs (8a15010): no separate program.
- Whisper Small instead of Base on Apple silicon (070e469): Cube has Small everywhere. The second readings there make up for a shorter window and a hint of common words, and Cube uses neither.
- GTK 4 apps on X11 (f97ed10), Linux buttons with several actions (0b88a67), focus lost while typing (d6190ed), Windows screens DirectX leaves out (095024e), an app in front that macOS can't name (4a7ab0b), Mac buttons slow to answer (4bd05c3), empty replies (e2b26b0), long thinking (0cf7564), Cube's own keys taken for yours (fc94f8f, 7685a81): Cube has these.
- Scrolls that go unnoticed (ec7410d): Cube says that the screen changed and that it can't tell how far.
- Its own windows in a Mac hit test (8dfb30a): Cube asks the app, not the whole desktop.
- By title alone: terminals and button names that need approval, the bar, setup, translations, releases.

## Left for a machine

- **macOS 1, 2**: prose with double spaces and a gap over 20 characters, in Mail and in a text box in Safari.
- **Windows 3**: `/` alone and Ctrl+/ in Notepad with a German layout, chosen after Cube started.
- **OpenAI 4**: a model that streams only to verified organizations, with an organization that isn't.
- **macOS 5**: Cmd+A and Cmd+Z in an app without them in its menu, with a French layout, chosen before and after Cube started.
- **Linux 6**: the same text on Hyprland or Sway with Fcitx.
- **Windows 7**: a chat message and Return with the Japanese input method on.
- **Clicks 8**: 55 + 55 in a maximized calculator.
