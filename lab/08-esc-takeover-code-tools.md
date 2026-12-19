# 08: Esc / takeover, and code tools (the pi lesson)

Date: 2026-12-17. `crates/cube-mac/src/watch.rs`, `crates/cube-cli/src/tools.rs`, `cube agent --code`.
Probes: `lab/probes/input-sim/` (a different process simulating the user: `userclick X Y`, and `useresc`, which refuses unless Chrome is frontmost).

## Esc and takeover ✅
- A listen-only `CGEventTap` on its own thread and run loop sees key-down, mouse-down, drag and scroll. It ignores Cube's own events (source-pid field 41, plus a `set_borrowing` bracket around tier 3) and re-enables itself if macOS disables it on timeout. `cube watch N` is a debug probe.
- Semantics, deliberately narrow: moving *your own* cursor between Cube's actions is fine.
  - **Esc** → cancel.
  - **Clicking inside the target window**, or **typing while the target app is frontmost** → "you took control": ask on the tty whether to continue; no tty means stop.
  - Both are audited.
- Bug found and fixed: the quiet mark was reset after every step *before* checking, so a click during a step's settle/capture was lost. It now checks first, then resets.
- Tests (Chrome dialogue, Haiku 5.5): a simulated user click mid-run → `paused: you clicked in the window Cube is working in` → stopped after turn 3. A simulated Esc → `cancelled by the user (Esc)` at turn 4.

## Code tools ✅
- `shell` (zsh), `osascript` (AppleScript/JXA), `read_file`, `write_file`; enabled by `--code`. They work beside the screen tools, or code-only when no `--app` is given (no screenshot is taken or sent).
- Approval per call: `[y]` once, `[s]` this session, `[N]`; `--trust shell,osascript,…` is the trusted tier. No tty means declined. Every call goes to the audit log (args + one-line summary).
- **Sandbox**: shell runs under `sandbox-exec -p` with `(deny network*)` (unless `--net`) and `(deny file-write*)` except the work dir, temp dirs and `/dev/{null,tty,stdout,stderr}`; reads are allowed anywhere. Timeout (default 30 s, max 120 s) with kill. `write_file` is refused outside the work dir, with lexical and canonical checks against `..` and symlinks. osascript can't be sandboxed (Apple Events), so approval is its guard.
- Work dir defaults to `~/Library/Application Support/Cube/work/<timestamp>`.

| Test | Result |
|---|---|
| Nothing trusted, no tty | shell call DECLINED; Haiku stopped with success=false, no retry |
| Trusted: count Rust lines per crate → report.md | exact (1242 / 73 / 1630 lines, matches `wc`) |
| curl https://example.com | blocked: exit 7, no connection |
| touch ~/cube-escape.txt | `Operation not permitted`; the file doesn't exist |
| osascript `system info` | returned the computer name |
Cost of the trusted run: $0.0018 (6 turns).

## Left out (by request)
The pet approval panel (M4 UI).
