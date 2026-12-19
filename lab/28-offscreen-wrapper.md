# 28 · Chrome page controls vanish once the page scrolls (2026-12-19)

## Report

In a web chat app in Chrome, the model tried to type its third message, and Chrome opened a new tab instead. The message went into the omnibox and became a Google search, three times in a row.

## What the saved looks show

- From the look after the second reply streamed in, every look lists only Chrome's toolbar and tab strip. All of the page's controls are gone: the composer textarea, Log in, Copy and the rest. The screenshot still shows the composer.
- With the composer missing, `a16` became the "New Tab" button. Before that, it was the composer ("Chat with …").
- The model sent `click target=a16 x=500 y=733`. The id came from its history line `click a16 "Chat with …"`, and the point was the composer's. Cube trusts the id over the point, so it pressed New Tab.

## Cause

The app nests its content in a wrapper section. Once the conversation scrolls, that wrapper's own box lies wholly above the viewport (`@0,-2513 2120x1280`), but its children overflow into view. Chromium computes `showing` from the element's own box, so the wrapper is `visible` but not `showing`, while its children are `showing`.

`Walk::node` in `cube-linux/src/ax.rs` prunes every subtree whose root isn't `showing`, so the whole page is dropped. The class is any web page (or toolkit) whose box for a scrolled or overflowing container is off-screen while its content is on-screen.

Probe `probes/offscreen-wrapper/walk.py` (pid of Chrome, `old`|`new`):

| rule | nodes walked | editable, showing |
|---|---|---|
| prune when not `showing` (current) | 166 | address bar only |
| prune when neither `showing` nor `visible` | 1639 | address bar + the composer |

Background tabs and other hidden panels carry neither state, so they are still pruned. Each node's own `showing` state still decides whether it's listed (`to_node` gives non-showing nodes no frame), so walking further adds no phantom controls. The only cost is walk time, and the 2500-node and 2 s caps still apply.

Windows (`cube-windows/src/ax.rs:405`) prunes on UIA `IsOffscreen`, which Chromium computes the same way. It likely has the same gap; this hasn't been checked in a VM.

## Second, smaller gap

When a step names an id and also gives a point far outside that id's box, Cube follows the id silently. Refusing such a step, and telling the model what the id actually is, would have stopped this run at the first wrong click whatever caused the mismatch.

## Built (2026-12-19)

**AX walk (Linux and Windows).** Off-screen subtrees are no longer dropped outright:
- A node that is neither showing nor visible is still pruned. These are background tabs and closed panes. On Windows, the equivalent is an offscreen node with no box.
- A node that is visible but not showing (on Windows, offscreen but with a box) is queued. Its children are walked after the whole on-screen tree is done, with whatever budget is left.
- The queue only reaches `OFFSCREEN_LOOKAHEAD` = 1 level into such a box: content overflows its own box, and walking further only eats the budget.

A first cut without the look-ahead limit walked every scrolled-away turn of the conversation.

Look-ahead depth against the live chat tab (`probes/offscreen-wrapper/count.py PID N`):

| look-ahead | on-screen nodes | extra nodes |
|---|---|---|
| 0 (old) | 166 (page missing) | 0 |
| 1 (built) | 825 | 301 |
| 2 | 825 | 408 |
| unbounded | | 1639 total, 1.5 s |

The walk Cube now runs on that tab: 1126 nodes in 988 ms (debug build), and it lists the composer, Send, Copy and Log in. The page's 825 on-screen nodes are the normal cost of a visible Chrome page. On Konsole and Dolphin, the walk is unchanged (no node is visible but not showing).

The Windows change compiles (`cargo check --target x86_64-pc-windows-msvc`) but hasn't been tried in a VM.

**Id/point conflict (`Aim::conflict`, agent.rs).** A pointer step whose id and point disagree, with the point more than 40 px off the id's box, is refused. The model is told `a16 is "New Tab" at (219,15), but the point given with it, (500,733), is elsewhere; nothing done`, and the rest of the batch is skipped. A missing point, or the filler (0,0), counts as no point. The check covers both ends of a drag.
