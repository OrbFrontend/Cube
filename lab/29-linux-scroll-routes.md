# 29 · Scroll on the Linux routes other than KDE and GNOME (2026-12-19)

## Question

Does `cube scroll` work outside KDE (lab 25) and GNOME (lab 27)? The two
routes left were never measured: the wlroots virtual pointer (Hyprland, Sway,
niri) and X11.

## Setup

Hyprland VM from lab 27 (Arch, Hyprland 0.57.2, scale 1), with `cube` from
c76d6ba. Installed in the VM only: python-gobject, python-cairo, gtk4,
firefox, xorg-server-xvfb, xorg-xprop, openbox.

- GTK: `~/vms/tools/scroll_probe.py` (a 40,000 px GTK4 scrolled window that logs its offset).
- Firefox: a 60,000 px page that writes `scrollY` into its title, read
  through `hyprctl clients`, or through `xprop` on X11.
- X11: Xvfb :9 + openbox + Firefox (`MOZ_ENABLE_WAYLAND=0`), `CUBE_DESK=x11`,
  with its own `XDG_RUNTIME_DIR`, all inside the VM.

The offset was read 0.3 s, 1.5 s and 4 s after each `cube scroll`. It had
stopped moving by 0.3 s every time, so no glide carried on afterwards.

## Results

| `cube scroll` | Hyprland GTK4 | Hyprland Firefox | X11 Firefox |
|---|---|---|---|
| 50 | | | 114 |
| 100 | 497 / −422 | 632 / −632 | 228 / −228 |
| 400 | 2,030 / −1,805 | 2,532 / −2,532 | 912 / −912 |
| 1500 | 7,553 / −6,878 | 3,165 / −3,165 | 3,420 / −3,420 |

(down / up; the direction is right everywhere)

- **wlroots virtual pointer: about 5× too far in GTK and 6.3× in Firefox.**
  Cube sends `dy` in six finger-source pixel steps with `axis_stop` on the
  last. That is the same touchpad swipe that lab 27 replaced on GNOME, and
  toolkits scale it the same way. Firefox's 1500 hit a cap of about 3,165.
- **X11: 2.3× too far.** `x11::wheel` assumes 50 px per click, but one click
  moves 114 px in Firefox. That matches GNOME's ~110 px click.

So a wheel click moves about 110 px in Firefox and GTK on GNOME, X11 and
(probably) wlroots. KDE's portal is the only route where it is different (27 px).

## Fix: wheel clicks on every route but KDE's portal

`round(dy / 110)` wheel clicks, at least one and at most 100, 16 ms apart, on
the GNOME portal, the wlroots virtual pointer and X11 (`wheel_clicks` in
`input.rs`, shared):
- `vinput::wheel_click`: `axis_source(Wheel)` + `axis_discrete(t, VerticalScroll, ±15, ±1)`.
  These are v1 requests, so every compositor that has the protocol gets them.
- `x11::wheel` takes a click count; the old 50 px guess is gone.

Measured again in the same VM:

| `cube scroll` | Hyprland GTK4 | Hyprland Firefox | X11 Firefox |
|---|---|---|---|
| 100 | 83 / −83 | 114 / −114 | 114 / −114 |
| 400 | 332 / −332 | 456 / −456 | 456 / −456 |
| 1500 | 1,161 / −1,161 | 1,596 / −1,596 | 1,596 / −1,596 |

Firefox now matches GNOME exactly (lab 27). GTK4 sizes a click by its view's height
(page^⅔: 756 px gives 83), so GTK moves 0.75–1× of `dy`, depending on the view.

## The model's scroll distance

The saved looks from 2026-12-19 11:08–11:11 (muse-glimmer) show 8 scrolls. Seven
had no `dy` but set `y2`, as if scrolling were a drag, so each got Cube's
silent default of 300 px, a third of a screen at a time. The model's `x`/`y`
are screenshot pixels, but `dy` went to the OS as screen pixels, a unit the
model never sees: on a window shown at half size, `dy=300` moved 150 of the
screenshot's pixels.

Changed in `agent.rs`:
- `dy` is in screenshot pixels, like `x`/`y`. It is converted to screen
  pixels with the frame's scale (`screen_dy`).
- The description gives the unit and drops the "100–1500" range: "how far the
  content moves, in screenshot pixels; positive shows what is below". The
  model can see the view's height, so a page is one number.
- A scroll with no `dy` (or 0) is refused with
  `ERROR scroll needs dy (…)`, the same way `drag` refuses a missing end.
  Before, a default of 300 was used.
- Summaries show `dy=?` when it's missing.

Not measured: Sway and niri (same protocol as Hyprland), X11 GTK, fractional
scale on Hyprland, a live agent run with the new `dy`. GNOME's path keeps the
same rule; only the 100-click cap is new.
