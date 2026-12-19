# 39: Why the Firefox walk takes 470 ms

Date: 2026-12-19. Goal: lab 38 saw the accessibility walk take ~470 ms of each look on Firefox (Linux), more than OCR. Find where it goes. KDE box, Plasma 6 Wayland, Firefox (snap) on a GitHub page, Konsole for Qt. Probe: `probes/atspi-walk`.

## Where it goes
The page walked was 537–591 nodes. 404 of them are the page's content, reached through the off-screen wrapper (lab 28's lookahead), so the walk's size is right.

Every node is read with sequential D-Bus calls:
- role, state, interfaces, properties;
- extents, the action count and each action's name;
- text or value, then the children.

That's ~7.5 calls a node, each a round trip through the accessibility bus.

| Call (133 showing nodes, 1,004 calls) | Each |
|---|---|
| GetAll (properties) | 0.16 ms |
| every other call | 0.11–0.12 ms |

So 537 nodes × 7.5 calls × 0.12 ms ≈ 480 ms. That's the whole walk.

The time is waiting, not Firefox's work. With 8 threads taking nodes from one queue, the same 1,004 calls took 29 ms instead of 122.

AT-SPI's bulk read (`Cache.GetItems`) isn't there: Firefox answers "unknown method".

## Calls in flight together
I rewrote the walk on zbus's async API over the same connection, with the same calls under the same conditions. An interface is called only after the node lists it, and actions are read by name (never `GetActions`, lab 16). Two changes:
- **Rounds:** each node's independent calls are sent together. That gives three rounds: (1) role, state, interfaces, properties; (2) extents, action count, text count or value; (3) action names, text.
- **Siblings:** a node's children are read together, with at most N nodes in flight.

| Walk (Firefox, 591 nodes, best of 3, twice) | ms | Reads match today's |
|---|---|---|
| Today's, sequential | 476–486 | |
| Rounds | 288–291 | yes |
| Rounds + siblings, 4 nodes at once | 119–121 | yes |
| … 8 | 105–106 | yes |
| … 16 / 32 / 64 / no cap | 95–102 | yes |
| Konsole (Qt), 33 nodes: today's → 8 at once | 22–26 → 4 | yes |

"Reads match today's" compares every node's role, state, name, extents, actions and value, and the tree's shape. An earlier run disagreed because the page changed between walks (535 against 547 nodes).

The accessibility bus allows 50,000 pending replies per connection (`/usr/share/defaults/at-spi2/accessibility.conf`). Firefox kept running through ~30 walks.

## What it would buy
- **A look on this page:** the walk runs alongside OCR (406 ms here). So the look gets ~70 ms faster, and OCR becomes the longer of the two.
- **Heavy pages:** the walk stops at 2 s (`timeout × 8`) or 2,500 nodes. At ~0.85 ms a node, today's walk reaches the time limit at about 2,300 nodes. That's a 2 s look whose control list is cut short, and since lab 38 every text gets a hit test then. At ~0.18 ms a node, 2,500 nodes take ~450 ms and finish.
- **Everything else that walks:** `cube ax dump`, `#id` paths and moving controls back into place (`RelocateControl`).

## Other desktops and toolkits
The VMs from lab 27: Arch with Hyprland 0.57 and Ubuntu 26.04 with GNOME 50. Each walk is one app's tree over the accessibility bus, so the toolkit matters more than the desktop. Pages: `heavy.html`, a 400-row issue list built for this, the same page in every browser.

| Probe walk (best of 3) | Nodes | Today's | Rounds + siblings, 8 at once | Reads match |
|---|---|---|---|---|
| Firefox, Hyprland | 1,718 | 897 ms | 165–250 ms | yes |
| Firefox, GNOME | 1,763 | 1,101 ms | 175 ms | yes |
| Chromium, Hyprland | 1,842 | 1,302 ms | 223 ms | yes |
| Nautilus (GTK4), GNOME | 207 | 225 ms | 59 ms | yes |
| GNOME Calculator (GTK4), GNOME / Hyprland | 107 / 105 | 139 / 114 ms | 36 / 32 ms | yes |
| GNOME Text Editor (GTK4) | 85 | 85 ms | 26 ms | see below |
| GNOME Shell's own tree | 240 | 131 ms | 22 ms | yes |

Notes:
- **GTK4 calls cost more:** ~0.17 ms each, against ~0.1 ms in Firefox. GTK4 apps gain 3–4×.
- **GTK4 has the bulk read** (`Cache.GetItems`): Calculator's whole tree in 1 ms (38 KB). It gives role, name, states, interfaces and the tree, but no extents, actions or values. That would save one round of four calls, on apps that already walk in 25–60 ms. Not used. Firefox, Chromium and GNOME Shell don't have it.
- **GNOME Text Editor's mismatch:** a hidden tab panel reports a different garbage size (width −178,137,040) at every read, whichever way it's read. Cube drops frames that small (`w > 0`).
- **Chromium turns accessibility on only at start.** In a session where AT-SPI was off, Chromium started earlier isn't on the bus at all; the code already says so. Its first walk after that is short while it builds its tree.
- **Firefox's first-run "Welcome" dialog** hides the page from the tree (51 nodes) until it's dismissed.

## Built
`cube_linux::ax`:
- **`read`:** one async read, in the three rounds above. Qt's `Get`-per-property fallback is kept: buses known to lack `GetAll` send three `Get`s in round 1. A failed `GetAll` marks the bus only when the role read worked, so a dead element no longer marks its app.
- **`read_info`** (hit tests, `describe`, toolbar checks, menus) is the same read, run with `zbus::block_on`.
- **`snapshot`:** `READ_AT_ONCE` = 8 workers take elements from one stack. An element's children go on top, child 0 first, so the walk goes depth first, close to tree order. Nodes are kept by id with their child indexes, and the tree is built at the end. Off-screen boxes are still opened after the on-screen tree. Paths, the lookahead, menus and depth are unchanged.
- **The window list** is fetched before the walk, so window origins don't make a blocking call in the middle of it. A blocking call nested inside `block_on` also works, tested on the same connection and on a new one.
- **A failed read or child list is tried once more,** after everything else. An app that stalls past the 1.5 s call timeout fails every call in flight at once. The app itself is not retried: if it doesn't answer, the walk ends after 1.5 s as before.
- **The budget:** time is checked before listing children, and the node count as each element's read starts. Before, siblings already listed were all read after the time ran out.

A first version read siblings as one recursive future per element, under a semaphore. Every reply re-polled every pending read in the tree. On a 1,500-row page that left Cube's CPU near the walk's wall time (0.69 s user in 0.72 s), and a cut-short walk kept roughly breadth-first nodes. With the workers, each wake polls 8 futures.

Checked with `cube ax dump --json`, old and new builds alternating, with the timing field removed:

| App | Nodes | Old | New | Output |
|---|---|---|---|---|
| Firefox, KDE (GitHub page) | 537 / 739 | 453–470 / 632–707 ms | 99–104 / 133–155 ms | identical |
| Konsole (Qt), KDE | 33 | 33–45 ms | 9–13 ms | identical |
| Firefox, Hyprland | 1,689–1,718 | 991–1,025 ms | 162–177 ms | identical |
| Chromium, Hyprland | 1,842 | 1,376–1,438 ms | 232–240 ms | identical |
| GTK4 test window (300 buttons), Hyprland | 909 | 1,166–1,183 ms | 276–284 ms | identical |
| Firefox, GNOME | 1,763 | 1,124–1,310 ms | 186–355 ms | identical |
| Nautilus / Calculator / Text Editor / GNOME Shell | 85–245 | 59–420 ms | 16–190 ms | identical |

Every run of the old build matched its own earlier run, so the pages held still. The GNOME numbers are noisy because both VMs were running at the same time.

| Also checked | Old | New |
|---|---|---|
| Cube's CPU, host Firefox (user + sys) | 0.33–0.38 s | 0.16–0.19 s |
| Cut short: Chromium with a 1,500-row page (`ax dump`, 5,000 nodes) | 4.0 s, 1.0 s user | 0.7 s, 0.54 s user; 4,997 of the 5,000 nodes the same, same visible controls |
| App frozen (SIGSTOP) | 1.5 s, root unread | same |
| App frozen for 3 s, 0.05–0.2 s into a walk (909 nodes) | 4.2–4.4 s, sometimes 1 node lost | 3.3 s, all 909 nodes |
| Worst frame gap while walked back to back: GTK4 window (a11y and drawing share one thread) / Firefox page | 13–14 / 14–28 ms | 13–14 / 14–15 ms (idle: 13–14 / 14) |

Lab 38's probe (`chrome-rects`) on Firefox gives the same answers: toolbar checks at 2,074 points and the merged climb at 1,196 points differ from the hit tests in 0 cases. Workspace tests pass except `tui::tests::help_scrolls`, which already failed. Clippy is clean; the two old `too_many_arguments` warnings went with the functions they were on.

Not changed:
- **The window scan on the generic route** (`top_frames`, still one call at a time) takes about 20 ms above process start-up on GNOME, at most once a second. Not worth changing.
- **GTK4's `Cache.GetItems`:** see above.

Windows and macOS read differently (one UI Automation cache request per node; batched AX attributes). Not measured here.
