---
name: agent-swarm
description: Coordinate multiple agents when requested or when a large task has independent parts worth doing in parallel.
metadata:
  cube-needs: agents
---

1. Inspect the scope and dependencies. Group small tasks together and handle minor work yourself. Each agent costs extra.
2. Give each agent a self-contained assignment with a goal, context, constraints, verification steps and a common reporting format. Assign separate files. Use separate worktrees for concurrent edits to one repository.
3. If the plan is uncertain, try one assignment first. Run independent tasks in parallel and work on a separate part while they run.
4. Verify results directly. Ask another agent to challenge uncertain findings. If an agent gets stuck, clarify the assignment or finish that part yourself.
5. Integrate the work, test the combined result and clean up temporary worktrees once their changes are safe.

Give the user one summary of the result, checks and remaining issues.
