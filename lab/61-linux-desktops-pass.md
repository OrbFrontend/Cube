# 61: The last two days on seven Linux desktops

Date: 2026-12-22. HEAD `4045edb` in throwaway VMs: Hyprland, Sway, niri, labwc, KDE 6.8, GNOME 50, Xfce and openbox (X11). A probe page logged what the browser received, and a scripted model drove the agent and always-on loops.

## Fixed

- **X11: a key stayed down after `cube type`.** The last release was sent just before the process exited, and the X server could lose it. Text ending in a shifted character left Shift down, and Cube then refused all input ("Shift is held down"). Since `f460a24` Shift is released last, with no pause after it. Now each release waits for the server (`x.c.sync()`). `cube type 'a!'` under load, builds alternating:

| | Before `f460a24` | Before the fix | After |
|---|---|---|---|
| Xfce | 0/180 | 24/180 | 0/180 |
| openbox | 1/161 | 125/161 | 0/161 |

- **KDE asked for approval again after a change of launcher.** The portal ties a grant to the app that started Cube, and Cube kept one restore token. Allowing it from a second launcher replaced the first one's. Now each launcher has its own file, named after its systemd app unit (`remote-desktop-token-org.kde.konsole`); one without an app unit (ssh) keeps the plain name. An existing token is still tried first time. Checked on KDE between Konsole and ssh: one dialog each, then none.

## Left

- **GNOME sends no frame while an app is full-screen** (Firefox kiosk, still or animated). Builds from before these two days too. Seen only in the VM.
- **A click next to moving content is still skipped at times** by the step-1 recheck (lab 55): 3 of about 10 runs, 56 px above an animated canvas.
- **`cube setup` on KDE can report Hyprland's pause shortcut**: `HYPRLAND_INSTANCE_SIGNATURE` stays in the systemd user manager after a session switch, and `config_binding` doesn't look at the route.
