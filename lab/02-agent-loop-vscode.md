# 02: First agent loop (DeepSeek drives VS Code)

Date: 2026-12-17. Code: `crates/cube-cli/src/agent.rs`, `crates/cube-llm`, `crates/cube-mac/src/input.rs`.
Run: `cube agent --app Code --web "Open a new untitled text editor tab, type 'hello from cube' into it, then close that tab without saving."`

## Result: ✅ goal met, with one side effect
| Step | Action | Result |
|------|--------|--------|
| 1 | press `File > New Text File` (menu, AXPress) | **opened a second, empty "Welcome" window** (side effect) |
| 2 | key cmd+n (CGEventPostToPid) | new Untitled-1 |
| 3 | type_text "hello from cube" (PostToPid, Unicode events) | typed; the doc became dirty |
| 4 | key cmd+w | save sheet appeared |
| 5 | press "Don't Save" (AXPress) | closed |
| 6 | done | 6 model calls, **$0.0083** total |

The stray Welcome window was closed afterwards with AXPress on its close button.

## Findings
1. **Tier 2 works on Electron in the background**: keystrokes and text went from `CGEventPostToPid` into VS Code while iTerm stayed frontmost (the save prompt proves the doc was dirty).
2. **Menu commands on a background multi-window app go to a *new* window.** VS Code had no focused window because it wasn't active, so `New Text File` opened one. Fix candidates: AXRaise/AXMain on the intended window first, or scope everything to one window.
3. **Observations need window scoping.** The snapshot merges every window and reports only the first window's title, so the model couldn't see where its new tab went and repeated the action with cmd+n.
4. The hard "never save" guard held; the model chose Don't Save by itself.
5. Cost and speed are fine: about 1.4¢ per 10 steps with full menus (~500 commands) in every turn.

## Direction change (from the user)
The goal is **generic** computer use, including games (watching play, picking dialogue options). Games expose **no AX tree**, so AX can't be the backbone. It becomes an accelerator for apps that have one. See the proposal in the chat and the next lab note.
