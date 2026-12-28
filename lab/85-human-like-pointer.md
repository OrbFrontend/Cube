# 85: A pointer that travels like a hand

Date: 2026-12-28. Box: macOS 27.2. Source: https://sylvestre.dev/blog/human-mouse-movement

## Before
The borrowed pointer jumped: one motion event on the target, 30 ms, press. Apps that follow the pointer (hover menus, games) saw it appear.

## Built
**Borrow cursor** has a third value, Human-like (`human_cursor`, `cube agent --human-cursor`). Off by default.

- **The path** (`cube-frame/src/glide.rs`) is the article's `human()`: two overlapping minimum-jerk moves, a bow, a tremor that grows with speed, whole pixels. Time by Fitts's law with its constants, 309 + 112·log2(d/40 + 1) ms, varied, at most 1.2 s.
- **Changed from it**: 125 points a second, not 60. Never past the target, and random values stay within two deviations: an overshoot at a screen edge opens the Dock or a hot corner. Points between displays are left out, as each desktop puts those somewhere else.
- **The clock**: each point has its time from the start, and a late one is dropped, so a D-Bus call per event doesn't add up.
- **`input::glide` is a step of its own before the action.** The click, scroll, hover or drag then finds the pointer in place. The checks for a covered or protected window come after the way, not a second before the press. With whole displays, another window at the target than at the start refuses the action.
- **It isn't bracketed as a borrow** on macOS and Windows: the watcher ignores everything during one, Esc too, and this lasts up to 1.2 s. Cube's events are known by process or mark. Any input of the user's ends the way.
- **No accessibility press**: with it most clicks would never move the pointer. The element found is still used to check a toggle.
- **A way cut short may be tried again.** A click that did nothing may not, at the same place (`DeadSpots`), but this one was never sent (`Ctx::sent`). The same goes for every refusal before the click, such as another window over the target.
- **What came up on the way isn't clicked** (`Ctx::arrived`). One more capture on arriving, compared around the target with the test for later steps of a batch: more than 15% of a square a third of the frame wide. A lit button is 1–7%. What changes again 120 ms later moves by itself, as in a game, and is left out (lab 55). A place is refused once: a menu that opens whenever the pointer arrives would be refused for ever. Hovers are exempt, as opening things is their point, and scrolls, which do no harm. This capture is also the "before" of the click, so a highlight no longer passes for its effect.
- **The way back is one too** (`release_cursor`). It delays what comes next, a question for example, by up to 1.2 s. On a pause it jumps, as nothing of Cube's should go on moving, and with the screen locked or asleep, which the events could wake.
- **Held drags stay straight and even**: a bow would bend drawn lines.

## Measured
`cube hover X Y --human`, the pointer's place read every 4 ms by another process:

| Way | Time | Straightness | Fastest at | Biggest hop |
|---|---|---|---|---|
| 798 px | 1176 ms | 0.98 | 23% | 35 px |
| 246 px | 684 ms | 0.97 | 19% | 9 px |

Cube's own motion never counted as the user's.

A mouse event from another process, 125 and 299 ms into a way, ended it after 265 and 369 ms in all. The pointer stayed where it was then.

## Compatibility

| Where | What to expect |
|---|---|
| macOS, Windows, X11 | Works everywhere the borrowed pointer does. The user's input ends it |
| KDE, GNOME (portal) | One or two D-Bus calls per point. The user's input can't be told from Cube's |
| GNOME, fractional scaling | The action's own absolute motion still lands off target first and is corrected (lab 27), so the pointer hops once at the end |
| wlroots without Hyprland | The pointer's place is Cube's last one. Before the first action it is unknown, and the pointer jumps |
| Submenus | The way can cross a sibling item and close the submenu. A jump doesn't |
| Games that capture the pointer | They read relative motion. Absolute events may do nothing there, as before |

The article's browser findings (no pressure, wrong screen position in frames, one position per event) come from driving Chrome over CDP. Cube sends system events, so they don't apply.

## Known limits
- A dialog still fading in 120 ms after the pointer arrives counts as moving by itself, and can get the click.
- The 15% was never measured on real windows. A large card that lights up under the pointer can pass it, for one more turn.

## Not tried
Windows and Linux were linted only, not run. No run with a real model, a hover menu or a game yet.
