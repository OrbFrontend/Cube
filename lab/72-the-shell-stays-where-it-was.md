# 72: The shell stays where it was

Date: 2026-12-25. Code: `cube-core` (`tools.rs`, `ambient.rs`, `agent.rs`). All three OSes.

## Why

Every command started in the work dir. Of 140 shell calls in the audit log, 114 began with `cd`, and 88 of those went to the folder the last `cd` went to.

## What changed

- A command starts in the folder the last one ended in. Only that carries over: no variables, no functions.
- The shell says where it is as it exits, in a file in the work dir that Cube reads and removes. In sh, bash and zsh that is an EXIT trap on the command's own first line; in PowerShell, lines after the command that keep its exit code.
- The model hears where the next command starts when that changes, and when a command couldn't say: one that was stopped, replaced its shell (`exec`), set its own EXIT trap, had a syntax error, or in PowerShell used `exit` or an uncaught `throw`. The folder then stays as it was.
- **A folder that is gone**: the command isn't run, since a relative path would mean another file elsewhere. The next one starts in the work dir.
- Approvals show the folder the command would run in, and the audit log has it (`dir`): the command itself no longer does.
- **Settings changed in a conversation** make a new `Tools`, and with it came a new work dir, while the model still took itself to be in the old one. The folder is now kept, also while the shell is off. Clearing the conversation goes back to the work dir.

## Checked

28 commands with and without the addition, compared by exit code, stdout, stderr and folder: the same in bash, dash and zsh 5.9, line numbers in errors included. On a line of its own the trap moved every line number by one. 18 commands in PowerShell 7.7 on Linux: the same but for `if (`, which now prints its parse error.

## Live run

The folder held for all 9 commands, but the model didn't use it: 8 of the 8 that already started in the repository began with `cd` to it all the same. Harmless, and no shorter than before.

## Not tested

- macOS, and Windows PowerShell 5.1. `a_command_starts_where_the_last_one_ended` runs on both in CI.
- The folder being kept when settings change: read, not run.
