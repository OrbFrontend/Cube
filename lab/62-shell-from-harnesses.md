# 62: The shell tool against three harnesses

Date: 2026-12-22. Read: [oppi](https://github.com/huggingface/oppi) `fc95d6d` (Pi with tools rebuilt from leaderboard runs), [goose](https://github.com/aaif-goose/goose) `d7dcf76`, [maki](https://github.com/tontinton/maki) `57a3298`. Then measured Cube's `shell` on macOS and fixed what failed. Code: `cube-frame` (`output.rs`), `cube-core` (`tools.rs`, `agent.rs`, `ambient.rs`), `cube-windows` (`shell.rs`).

## What failed

The same commands before and after, on macOS, debug build.

| Command or call | Before | After | From |
|---|---|---|---|
| `yes` for 2 s | Cube's peak memory 11 → 1,654 MB | 12 MB | goose, maki: start and end kept while it arrives |
| `seq 1 2000`, then an error line | the first 2,000 bytes; the error never shown | both ends, the error included | oppi: 1/3 head, 2/3 tail (last error in the tail of 66% of long outputs, first in the head of 33%) |
| 900 `\r` progress frames, then `finished ok` | frames only | `900%`, `finished ok` | oppi |
| `{"cmd": "echo hi"}` | asked to approve an empty command, then `exit 0` | runs it | oppi: aliases |
| `{"script": "echo hi"}` | the same | not asked; the model is told what the tool takes | oppi: arguments checked first |
| `"timeout_s": "5"` | ignored | 5 s | oppi |
| an argument the tool lacks (`workdir`) | ignored | runs, and the result says it was ignored | |
| `read x </dev/tty`, Cube in a terminal | waits for the whole timeout; a prompt lands on Cube's screen | fails in 56 ms | maki: `setsid` |
| `kill -SEGV $$` | `exit signal` | `killed by signal 11` | oppi |
| a command with `\r`, `ESC[2K` or U+202E in it | the approval hides part of it | written out (`\u{1b}`) | goose flags obfuscated Unicode |

## What changed

- **Output** (`cube_frame::output`, every OS): the first and last 128 KB of each stream stay in memory, the rest is counted. The model sees 6,000 bytes over both streams (was 2,000 + 1,000), about 2k tokens, less than a look. stderr always has a third; a stream takes what the other leaves. Empty streams aren't listed.
- **Redaction before the cut.** With the tail shown, a private key can lose its BEGIN line to the cut and keep its body, and the rule needs BEGIN. `call` returns the uncut `Ran`; `note_shell` redacts, then cuts.
- **Timeout** up to 600 s (was 120), since background processes end with the command and nothing longer could run at all. The approval shows a limit over the default. Always-on shows Acting while a command runs, not Looking. Pausing or Esc still stops it.
- **macOS**: the command gets its own session. Linux already had that (`bwrap --new-session`).
- **Windows**: a command that can't be put in its job isn't run (goose does the same); before, no timeout could have ended it.

## Looked at and left

- Saving long output to a file (all three): a disk write, and unredacted. The cut tells the model to filter, or write a file itself.
- Background processes that outlive the command (oppi's largest finding: 0–6% on service tasks for harnesses that kill them). Cube ends them on purpose, on every OS, so that stopping Cube stops everything it started (on macOS that wasn't so until lab 63). It does mean the model can't start a local server and then open it in the browser.
- Separate read, edit, grep and list tools (all three): schema tokens on every look, for a tool most looks don't use.
- Live output while a command runs (goose, maki): the model can't use it; a person could.
- Approval by command prefix, from a parsed command line (maki, tree-sitter): a C dependency per shell, and none for PowerShell.
- Rewriting commands through `rtk` (maki): what runs is no longer what was approved.

## Tests

- macOS: clippy and all tests. The table above was measured in a pseudo-terminal; the byte count was checked against outputs of known size (2,000,000,001 bytes counted exactly).
- Linux: `cube-core` and `cube-frame` tests in a Debian container with bubblewrap 0.12, clippy through `xcheck`. The bwrap tests return early where bwrap is missing, and CI doesn't install it.
- Windows: clippy through `xcheck`; the CLIXML functions were run on their own, on macOS. The rest hasn't run on a Windows machine (CI will).
- `a_secret_is_hidden_before_the_cut` fails when the cut comes first.

## Left

- A live task that uses the shell, with Haiku 5.5: is 6,000 bytes enough, and does it follow "filter the output"?
- `CONIN$` prompts on Windows still wait for the timeout.
