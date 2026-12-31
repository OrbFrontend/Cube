---
name: code-review
description: Review code changes for bugs and risks. Use when the user asks for a review of a diff, branch, pull request or file, or wants changes checked before a commit or merge.
metadata:
  cube-needs: shell
---

Find what is wrong with the change before the user ships it. Don't edit anything unless they ask.

1. Settle what to review. Without other word from the user, that is the uncommitted changes, or else the branch against where it left the main one. Say which you took.
2. Learn what the change is for from its commits, its description and the project's instructions.
3. Read the whole diff, then the code around it: the callers of what changed, the types it uses and the tests. Most real bugs show only there.
4. Look for, in this order:
   - wrong results: edge cases, empty or missing values, errors that are swallowed, off-by-one, races, resources left open
   - callers, saved data or other platforms that the change breaks
   - security: unchecked input, injection, secrets, permissions
   - tests that are missing for what can break, or that would pass without the change
   - code that is needlessly hard to follow
5. Check each finding before you report it. Trace the path that leads to it, or run a test or a small script. Drop what you can't support, or say that you are unsure and why.

Report the findings with the worst first. For each: the file and line, what goes wrong and when, and a fix in a sentence or a few lines. Keep matters of taste apart and few, and leave out what a formatter or linter would say. If you find nothing, say so, and say what you didn't check.
