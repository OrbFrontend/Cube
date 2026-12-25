# 68: Shell output kept, and no look for a view that didn't change

Date: 2026-12-25. From comparing Cube with oppi and goose again (lab 62 was the first pass). Code: `cube-frame` (`output.rs`), `cube-core` (`tools.rs`, `agent.rs`, `ambient.rs`).

## Why

- In one always-on conversation of 29 shell results, 17 were cut at 6,000 bytes (66 KB not shown), and the model ran commands again to read the rest.
- Every command brought a full look, screenshot and listing (about 6,700 characters), of a page that was nearly the same.

## What changed

- **Output**: the model sees 12,000 bytes (was 6,000). A stream that is cut is saved in the work dir (`cube-output-PID-N-stdout.txt`), and the cut names the file. This reverses lab 62, which left it out as a disk write, and unredacted: the security rules now run before the write, the file is the user's only (0600), the newest 20 are kept, and all go when the session ends.
- **A gap**: past 256 KB a stream has lost its middle. The file leaves out the first 16 KB after the gap, where a private key could have lost the BEGIN line its rule needs.
- **Always-on, after a command**: the usual check compares the view with the last look. Changed: a full look, as before. Unchanged: the model gets the result with a line saying its last screenshot and ids still hold, and can act on them. A full look comes anyway when there is a message, a wake or a run, when the view is zoomed, moved or another one, or when that screenshot has left the conversation.

## Left

- If Cube is killed, the saved files stay in the work dir.
- Task mode (`cube agent`) still looks every turn.
- A live run of the unchanged path.
