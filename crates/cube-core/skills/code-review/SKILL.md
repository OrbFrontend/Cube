---
name: code-review
description: Review a file, diff, branch or pull request for bugs, regressions and missing tests.
metadata:
  cube-needs: shell
---

Review without editing unless the user asks for changes.

1. State the scope. By default, review uncommitted changes. If the working tree is clean, review changes since the branch diverged from the main branch.
2. Check the intended behavior against the project instructions, commit messages and change description. Read the full diff, affected callers and tests.
3. Trace edge cases, error paths, races and resource cleanup. Check compatibility with existing data and supported platforms. Look for unsafe input handling, exposed secrets and permission changes.
4. Verify each finding with a concrete execution path or a focused test. Check whether the tests would catch the regression.

Lead with the most serious findings. Give the file and line, trigger, impact and a concise fix for each. Flag uncertainty and skip style nits. If you find no issues, say so. Note any gaps in coverage.
