---
name: agent-swarm
description: Split a large task among many background agents. Use when the user asks for a swarm or many agents, or when a task has many independent parts that each take real work. Not for small tasks, as every agent costs more.
metadata:
  cube-needs: agents
---

Lead the agents: split the work, check it and put it together. Leave the parts to them.

1. Look at the task yourself first, enough to split it well: list the files, pages or cases there are.
2. Split it into parts that don't wait for each other. Each should be worth an agent's while. Join small ones, and do what is left over yourself.
3. Give each agent files of its own. If several must change the same repository, give each a worktree.
4. If you aren't sure of the instructions, try them on one or two parts before you start the rest.
5. Write each task so that it stands alone: the goal, the facts it needs, what it must not touch, the user's limits, how to check the result and what to report in which form. Ask for the same form from all of them.
6. Start all that can run at the same time. Meanwhile, do work that doesn't overlap with theirs.
7. Don't take a report for proof. Check the results that matter, and for findings that are easy to get wrong, have another agent try to disprove them.
8. If an agent fails or drifts, write to it with what is missing, or do that part yourself. Don't start the same task again unchanged.

At the end, merge the work, check that the whole holds together and remove worktrees nobody needs. Give the user one result: what was done, what was checked and what is left, not a list of reports.
