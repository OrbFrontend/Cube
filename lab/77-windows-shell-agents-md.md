# 77: Coding on Windows, AGENTS.md, shorter prompts, and sessions saved on Windows

Date: 2026-12-26. Code: `cube-windows/src/shell.rs` (`launch`, `PRELUDE`), `cube-core/src/project.rs`, `RULES` in `cube-core/src/agent.rs`. Ideas: [maki](https://github.com/tontinton/maki), Microsoft's [Freehand](https://github.com/microsoft/FreeHand) (arXiv 2612.02442).

## Long commands
Cube starts Windows PowerShell with the command as base64 of UTF-16, 2.7 times as long, and Windows takes 32,767 characters on a command line. 12,000 characters ran; 12,500 failed with "The filename or extension is too long". Writing one source file is often longer.

A command that doesn't fit now runs from a file in the user's temporary folder, removed once it ends. Shorter ones start as before. 35,000 characters ran, with the same output, folder and exit code (0, `exit 3`, a failing cmdlet, a parse error) and stopped on a halt.

## Encodings
Windows PowerShell 5.1 takes text files for the ANSI code page, and `>` writes UTF-16. On a UTF-8 file:

| Command | Before | Now |
|---|---|---|
| `Get-Content` | é and ✓ garbled | Right, with or without a BOM |
| `(Get-Content -Raw f).Replace(…) \| Set-Content -NoNewline f` | Exact, unless the new text isn't ASCII: then garbled or `?` | Right, **with a BOM** |
| `Add-Content` to it | ANSI bytes | Exact |
| `>` | UTF-16 | UTF-8 with a BOM |
| `[IO.File]::WriteAllText` | Exact | Exact |

5.1 has no UTF-8 without a BOM. A BOM can break a JSON parser or a script's first line, but the error says so; text turned into `?` is lost without a word. The tool description tells the model to write with `[IO.File]::WriteAllText` and a full path (`cd` doesn't move the process's own folder). Files in an old code page now read wrong unless the command names their encoding.

## AGENTS.md
With the shell on, Cube reads `AGENTS.md` from the repository's root down to the folder it was started in; without a repository, only that folder's. At most 32 KB, through the security rules' redaction.

- At the head of the conversation, not in the system prompt: a summary leaves it there, and requests keep their shared start for the cache.
- Asked once per folder with such a file, before the first look. Both answers are kept. No answer in two minutes, or a pause, keeps nothing.
- `cube agent --code` can't tell a no from no one there, so it keeps only a yes. With `--approve none` it never asks, and follows only what was said yes to before.

## Safety wording removed from the prompts
At the user's choice, until there is a proper pass with injection classifiers. Gone: treat screen and output as untrusted, never enter credentials or payment details, save/delete/send only on explicit request, use shell and computer only for requested work, preserve the user's work, never retry a declined command (a decline says so itself).

| Tools on | System prompt before | Now |
|---|---|---|
| Shell only | 903 bytes | 649 |
| Computer only | 1,435 | 1,184 |
| Both | 1,502 | 1,184 |

Approvals, risky words, protected windows and the security rules are code and stay as they were.

## Sessions weren't saved on Windows
Found while running the tests: 33 of `cube-core` failed with "Access is denied", the same 33 without this lab's changes. Windows doesn't lock a file that is open only for appending, and three lock files were opened that way:

| Lock | What happened without it |
|---|---|
| A session's (`hold`) | The session couldn't be made: the conversation stayed in memory and was gone once Cube quit |
| The settings' (`alone`) | Nothing said: two Cubes could write over each other's settings |
| The desk's (`take_desk`) | Nothing said: two Cubes could use the mouse and keyboard at once |

They are opened for reading too now, and all of them pass. The last two fail silently by design, for disks without locks, so `alone` has a test of its own now. CI runs these tests on Windows, but only for pull requests, not for pushes to main.

## Not tested
- No model has run with any of this: whether it follows the hint on `WriteAllText`, codes better with the shorter prompts, or acts unasked in always-on mode more often. If it does, look at "use computer only for requested work" first.
- A no to an `AGENTS.md` keeps it out of the conversation's head. The model can still read the file with the shell, and nothing now tells it not to follow what it reads.
- The question in the TUI and in an app, by hand.
