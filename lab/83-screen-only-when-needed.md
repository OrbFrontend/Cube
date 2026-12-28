# 83 · The screen only when the task needs it

2026-12-27. Question: users go on using the computer while Cube does work that needs no screen. What does Cube see then, and what does it cost?

## What happened

30 saved sessions, all shell work (the main agent never called `computer`):

- 27 looks sent a screenshot of whatever app was in front (a browser 23 times, a text editor 4). None was needed.
- One showed credentials that no security rule matched. Redaction is a backup, not a fix.
- In one session Cube commented on what the user was typing in the browser.
- 12 of the 27 calls had no command result to read. Several said only that there was nothing to do.

With `computer` off Cube looked just the same. In Auto window, a chat also listed the titles of all open windows.

## What was built

- **Cube has no screen (`Sight::Off`) until the model calls `computer`** or the user runs something (Ctrl+R). Until then it isn't captured, and every model call is a chat, whichever app is in front.
- **It goes back with the next other tool**, as with background agents (lab 79), and with the user's next message.
- **Watching is asked for**: `idle` takes `watch`. Before, idling meant watching.
- **Only the window Cube works in** (`Place`, lab 65). That is the first app window the user is in after writing, or one the model picks: if it takes the screen ten minutes later, it doesn't get whatever is in front by then. Another window isn't captured, whether the user moved there or, during a watch, an app came up by itself. Cube looks again once its own is back. Displays can't do that, but no longer looks at the other displays.
- **App names, no titles**, in the list of windows for a model without the screen, agents too.
- **`computer` off: never a screen.** Watching without acting went with it; it could be a setting of its own.

## Since then: the window you go to after writing

2026-12-28. "Sort these files", then a switch to the file manager: the model answered the message in Cube's terminal, before the switch, and had to guess which files. It never heard of the switch.

In Active window the first window after each message (or answer to a question) is now sent at once, without waiting for a quiet moment, and with a note why it comes (`Sight::Shown`). The model goes on with `computer`, or the screen goes back. If an app is in front when the message comes (voice, a pet), the message is read with its window. The chat before it is told that the window is coming.

The price is what this change had removed: one look for each message, also for shell work. Other windows still aren't captured. Auto window and Displays are as they were. Not tried with a real model yet.

## How always-on Cube gets the screen

[`Sight`](../crates/cube-core/src/ambient.rs) tracks when the main agent can look. [Capture scope](../docs/privacy.md#choose-what-to-share) determines what it can see. Only **Active window** takes the path through `Shown`, including when **Auto window** falls back to it on GNOME.

```mermaid
stateDiagram-v2
    [*] --> Off
    Off : No capture or window titles
    Shown : One immediate look
    Working : Desktop work
    Watching : Watch for changes

    Off --> Shown : First eligible window after a message or answer
    Off --> Working : computer or Ctrl+R
    Off --> Watching : idle(watch=true)
    Shown --> Working : computer
    Shown --> Watching : idle(watch=true)
    Working --> Watching : idle with watch true or omitted
    Shown --> Off : Reply, other tool, plain idle or skipped look
    Working --> Off : Reply, other tool or idle(watch=false)
    Watching --> Off : Reply or idle(watch=false)
```

**From any state**, a new message, a final reply, `idle(watch=false)` or turning off **computer** returns Cube to `Off`. With **computer** off it stays there. A chat without a screenshot leaves the first window pending.

Plain `idle` omits `watch`. It keeps a watch going, as do `computer` and other tools such as `shell`. A Hold rule skips a `Shown` look, but delays a look in `Working` or `Watching`.

In either window scope, switching away yourself blocks looks until you return or write again. **Auto window** also lets Cube choose another window. **Displays** captures one whole display at a time and skips the window check. Pausing blocks capture without changing `Sight`.

## Latency

Tools and system prompt stay the same whether Cube has the screen or not, so the prompt cache holds.

- A message typed in Cube's terminal: as before. It was already answered by a chat first, which then called `computer`.
- A message from a pet or by voice, for something on screen: one more model call (short Opus replies: 4.7–5.9 s, n = 5). Running it instead avoids that.
- Alternating between the shell and the screen: one more call each time the screen is taken again.
- Shell work beside another app: no capture and no OCR (about 0.5 s in Firefox, lab 38).

## Left open

- The window is known by its id. In a browser, another tab is still the same window.
- On GNOME the picture is the whole display, other windows included, and two Wayland apps without accessibility are one app to Cube (next section).
- Shell commands with the Desktop and services permission can take screenshots themselves.
- Checked with a scripted model on X11 (KWin in Xvfb) and on GNOME. Only one real model was tried (next section).

## With a real model

claude-opus-5-6 (reasoning high) in the GNOME VM, Auto window, always the build of this change, Firefox in front. One run of each task:

| Tasks | Took the screen | Result |
|---|---|---|
| 4 for the shell (files, a script, disk space, reading code) | 0 | all right |
| 3 for the screen (read a total, choose in a dropdown, page to file) | 3 | all right, the screen given back after |
| 3 to watch ("tell me when the export is finished") | 3, each with `watch` | told about 70 s after the message, seconds after the page changed (runs after the fix below) |

**Watching first missed the end, 2 of 2** (a third run was cut off before it): a line of text that changes on a whole display is 0.13% of it, and a look took 0.2% (lab 11, from when Cube watched everything). While the model watches, 0.05% is enough now (`CHANGED_WATCHING`); a clock's minute is 0.003%. Something small that keeps moving can bring more looks; not measured.

After telling, the model kept watching until its own wake, then ended.

The runs also showed the desktop itself taken as the app to go back to (GNOME's desktop icons): Cube then waited there for a window. It needs a window now.

## GNOME

Checked in the GNOME 50 VM of lab 27, with a scripted model, real clicks and keys (QMP), and test windows with and without accessibility, Wayland and X11.

| In front | How Cube knows it | Leaving it is noticed |
|---|---|---|
| An app with accessibility | AT-SPI's ACTIVE window | yes |
| An X11 app without | XWayland's `_NET_ACTIVE_WINDOW` (new) | yes |
| A Wayland app without | "the app in front" | yes, unless to another such app |

The first version of this change broke GNOME, as the first window after a message became Cube's:

- **The overview and the desktop icons** counted as windows. Opening the overview to pick an app made it Cube's window, and the app picked was "another window". They no longer count (`generic::is_desktop`, `OverviewActive`).
- **A terminal without accessibility** can't be told from other such apps, so it became Cube's window itself. An unknown app no longer does before Cube has the screen, and gives way to the next known one while Cube's terminal isn't known.

X11 apps were listed under `mutter-x11-frames`, the process that draws their title bars. They now have their own name and pid, so an X11 terminal is known as Cube's.

The model is now told that the picture is the whole display (it said "the window"). A clock that changes brought no look in 75 s of watching.

### Sharing one window

GNOME's dialog can share a window instead of a monitor (`SelectSources` with `types` 2, also with mouse and keyboard). Tried in the same VM with `probes/win-share/winshare.py`, with a GTK 4 window and Firefox:

| | |
|---|---|
| The picture | Only that window, also while another covers it. The frame stays as big as the monitor, black around the window |
| Mouse | Absolute motion on the stream counts from the picture, 1:1. A click where another window covers it goes to that one |
| **Menus and dialogs** | **Missing**: Firefox's context menu, menu bar and Save dialog, GTK's popover and child window. An open HTML `<select>` is there |
| Resizing | The last frame can be from the middle of the animation, at a wrong scale, until the window draws again |
| Minimizing, closing | The old or a black picture; closing doesn't end the session |
| Picking again | The restore token works silently while the window is open. For one that is gone, or opened again, `Start` succeeds with no stream and no dialog |

So it is good for watching a window and too blind for working in one: Cube would open a menu and not see it. Not built.

Not tried: finding the window in the monitor's picture. Accessibility knows its size and where its text is in it, and OCR knows where that text is on the display. The picture could then be cut to the window and its menus, with nothing to pick, for apps with accessibility.

## Keys over several lines

One of the screenshots showed the end of a redacted key: the editor had wrapped it, and the rest alone matches no rule. The rules now read a line together with the ones a token may go on in, and cover them whole (`security::across`). Made-up keys in 60 drawn pictures, read by the real OCR: 162 of 163 lines covered to their end, and never the text below. The one left was four lower-case letters, which look like a word.
