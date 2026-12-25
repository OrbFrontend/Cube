# 76: Typing into the field the model saw, toggles judged by their state

Date: 2026-12-26. Code: `cube-frame/src/ax.rs` (`Focused::left_for`, `Node::clicked`), `cube-core/src/agent.rs` (`focus_moved`, `check_toggle`), `ax::focused` and `ax::state_of` in the three backends. Ideas: opensky `d8c8180`, `edc940f`.

## Focus
The look reads what has the keyboard, with the controls. Before a step that types into a field, edits it or sends it (`type_text`, Return, Backspace, Delete, paste, cut), Cube reads it again. Another field: the step and the rest are skipped, and the model is told the role and place of the new one, never its name.

- Compared only until the batch itself may have moved the focus: after its click, key or typing, the look's field says nothing.
- Refused only if both are known, and it is another element, in a place that doesn't overlap, that isn't the same role and name (a page recreated it), and neither is a list entry (suggestions take the focus while you type in their field).
- One-time code boxes that move on by themselves are refused too: one more look, against a digit in the wrong box.
- An element is known by a hash of its handle, not the handle itself: a macOS element can't move between threads.

## Toggles
After a click on a checkbox, switch, radio button or tab, its state is read. As it should be: success, even with no visible change, and the model hears both. Not: asked again 300 ms later, then "the checkbox is still off" with what did change, and the rest is skipped. That is a dead spot only if the screen didn't change either (a dialog may ask first).

Linux gives a page's own switch (`role=switch`) as a button that is on or off. Those count only when they flip; if not, pixels decide, as pages may leave the state as it was.

## Tested
A probe page in Firefox and Chrome, on X11 (Xvfb, KWin), through `run_batch`:

| Case | Firefox | Chrome |
|---|---|---|
| Focus jumps to the password field | Refused; let through when it was focused before Cube watched | Refused |
| Next one-time code box | Refused | Refused |
| Same field; recreated in place; a box on top | Typed | Typed |
| Checkbox | on, then off; "No visible change" and the batch went on | The same |
| Checkbox that ignores clicks; that asks first | "still off" though 16–31% changed around it, no dead spot | The same |
| Switch that flips after 500 ms; that looks the same on and off | "now on" | "now on" |
| Switch that never updates its state | Judged by pixels | The same |
| Tabs that rebuild themselves | State unknown, judged by pixels | The same |
| Radio button | Needs Borrow cursor there, as before | "now on" |

Reading the focus: median 3.2 ms in Chrome, 3–4 ms in Firefox (a whole check).

## Not tested
- macOS and Windows: clippy only. Native toggles in system settings.
- Real chats and spreadsheets, for refusals that are wrong.
- Linux knows the focus only from the first focus event after Cube starts watching. Where it doesn't know where windows are (GNOME), nothing is ever refused.

## Prompt
"Batch only predictable steps." said little. It is now, in `POINTING`:

> Batch every step you can plan from this screenshot: click a field, select all, type, tab, type. End the batch where the next target depends on what an earlier step opens or moves. The next screenshot waits for the screen to settle, so finish on the action itself.

Changed without replays, at the user's choice. Lab 52 saw no effect from a sentence on settling alone. If batches start to guess targets, look here first.
