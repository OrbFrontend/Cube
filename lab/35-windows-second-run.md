# 35: Windows, second run

Date: 2026-12-19. Goal: run what labs 23–34 changed on the Windows 10 machine of lab 22 (19044, one 1920x1080 display at 100%), and fix what breaks. Live targets were Cube's own: Notepads, Calculator, and Chrome with a throwaway profile. Always-on mode and the TUI ran with a separate `%APPDATA%`.

## What already worked
- Build (79 s cold), all suites but one test, `cube setup`, capture, OCR, menus, the shell sandbox.
- **Scan codes** (lab 27, compile-checked until now): a Chrome page logged the right `event.code` for 19 keys and combos, arrows and the navigation block included.
- **Off-screen boxes** (lab 28, compile-checked until now): a button that overflows a scrolled-away box is in the tree once it's in view. `cube scroll … 2400` moved the page by exactly 2400 px.
- The TUI in conhost: messages, Esc pause, Settings, a click on a footer key, Ctrl+C.

## What broke, and the fixes
1. **The scan code test failed.** `MapVirtualKeyW(VK_LEFT, MAPVK_VK_TO_VSC_EX)` is `004B` here, with no `E0`. The same goes for the other arrows, Home, End, Page Up/Down, Insert and Delete; Win, right Ctrl, right Alt and numpad divide do have it. Real combos were right all along, because `named` marks those keys as extended. The test now goes through `parse_combo`.
2. **A menu command overtook typed text.** `WM_COMMAND` is posted, and Windows hands an app its posted messages before the keys still in its input queue. 36 characters, then `Edit > Time/Date`: the date landed inside the text 6 times out of 6, and never after a 0.5 s wait.
   - Fix: `input::keys_read` sends a marker key (0xE8, unassigned) behind the text and waits for its toggle bit to flip, read with `AttachThreadInput` + `GetKeyState`. That is when the app has taken every earlier key out of the queue.
   - The wait is as long as the app needs: 2–3 ms after 1 character, 17–37 ms after 36, 347 ms after 600. After 10 s the command fails with an error instead of landing in the wrong place.
   - Test: `a_menu_command_waits_for_typed_text` (`#[ignore]`: opens a Notepad).
3. **Return ended every batch.** At the end of a document it only moves the caret, which is under the 0.03% floor, so the step counted as failed and the rest was dropped (the same check as finding 8 in lab 13). Three fruits and a date took 4 looks and 27 s.
   - Fix (all systems): Return, the arrows, Home, End and Page Up/Down, alone or with Shift (Ctrl too, except for Return), no longer end a batch when nothing shows. They still don't count as progress, so the "I'm stuck" check works as before. Other keys, such as Ctrl+Return, Tab and Escape, still end it.
   - The same task now takes one batch and 11 s.
4. **`--pid` without a value acted on the app in front.** `cube type --pid $EMPTY TEXT` typed into whatever had focus. An option left without its value is now an error, for every command.
5. **Double-width characters left their second half on the console** after they were gone. ratatui rewrites only the first cell and counts on the terminal to clear the other; conhost doesn't. `redraw_tails` marks those cells for redrawing.
6. **"How do you want to open this file?" was invisible.** `EnumWindows` leaves out the shell's flyouts (`Shell_Flyout`), so Cube had a front app with no window. One in front is now listed first; capture and UI Automation work on it. Start and Search stay out.
7. **`cube setup` ticked a key that `cube agent` doesn't use.** Tasks read only Settings. Setup now says so when the key comes from the environment.

## Not verified
- The shared changes (3, 4, 5) on Linux and macOS: no toolchain for them on this machine.
- A `cube agent` run: no key is saved in Settings here.
- A UI Automation press (a button, not a Win32 menu) right after long typing may have the same race as 2; not measured. `win::activate` losing keys the old app hasn't read (lab 22) is still open, and `keys_read` could cover both.
- The rest of lab 22's list: scaling, more than one monitor, Windows 11, Store apps, Esc and right Ctrl pressed by a person.
