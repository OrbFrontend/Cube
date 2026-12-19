# 01: Milestone 1, AX tree dump and AXPress

Date: 2026-12-17. Code: `crates/cube-mac/src/ax.rs`, CLI `crates/cube-cli` (`cargo run -p cube-cli -- ax …`).

## Result: ✅ done
- `cube ax dump [--app NAME | --pid N | --delay S]` lists visible interactive elements; `--tree` shows all of them, `--json` gives the full snapshot.
- `cube ax press [TARGET] PATH|#identifier [--action AXPress]` performs any AX action.
- **Tier 1 ghost mouse confirmed**: Calculator was opened in the background, then AC 7 + 5 = was pressed by AXPress alone and the display read `12`. iTerm stayed frontmost, and the cursor stayed at the same coordinates before and after.

## Numbers (debug build, M4)
| App | Kind | Nodes | Interactive+visible | Walk |
|-----|------|------:|--------------------:|-----:|
| Finder (desktop) | AppKit | 29 | 25 | 44–145 ms |
| Calculator | SwiftUI/AppKit | 39 | 25 | ~50–107 ms |
| Joplin | Electron | 356 | 75 | ~60 ms |
| Apidog | Electron | 997 | 297 | ~95 ms |

A full walk with `AXUIElementCopyMultipleAttributeValues` (10 attributes per node in one IPC) plus action names stays under 100 ms for about 1k nodes, so taking a fresh snapshot every turn is affordable.

## Findings
1. **Paths go stale.** After `=` Calculator added a result view and the child indices shifted. Fix: `#identifier` addressing (AXIdentifier) re-resolves on every call and survived the change (9 × 6 = 54 using only `#Nine #Multiply #Six #Equals`). For the agent loop: prefer the identifier, fall back to the path from *this turn's* snapshot, and never reuse a path across turns.
2. **Chromium/Electron attach `AXShowMenu` and `AXScrollToVisible` to every node**, static text included. If those count as interactive, 342/357 Joplin nodes qualify; without them, 75. The interactive rule is now: Press/Confirm/Pick/Increment/Open, *or* an input/control role (text field, checkbox, popup, row, tab…).
3. **Custom actions** come back as `"Name:<label>\nTarget:0x0\nSelector:(null)"`; they are normalized to `Custom:<label>`. Example: `Custom:Remove from toolbar`.
4. **Electron wake-up**: `--web` sets `AXManualAccessibility` / `AXEnhancedUserInterface` on the app. Both Electron apps exposed full trees afterwards. *Not settled*: whether they were already exposed before the flag (an earlier run's output got garbled), and the flag sticks for the app's lifetime, so a clean before/after needs a freshly launched app. Move this to M2 with VS Code.
5. **Multi-display coordinates are live**: Calculator sat on the built-in Retina screen at y≈1532–1900 in global points, below the 1080-tall main display. The ghost overlay must place itself per screen.
6. App lookup uses `lsappinfo list` (`lsappinfo info -only pid` returned `[ NULL ]` here). That's spike-grade; cube-app will use NSWorkspace.

## Privacy note
These dumps read window contents (file names, note titles). Lab notes record counts and roles only. The pruned snapshot sent to the model will also carry user content, so it should be in the approval and audit story from M3 on.

## Open for M2
- `CGEventPostToPid` matrix: Safari, Finder, Notes, TextEdit, VS Code, Chrome.
- Clean Electron/Chromium before/after for `AXManualAccessibility` on a fresh launch.
- `AXSetValue` on text fields (typing without keyboard events).
