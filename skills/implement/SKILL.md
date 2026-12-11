---
name: implement
description: Implement one task in the current worktree with LLM consultation on design choices and a final diff review. Use when the user invokes /implement or another skill delegates to it.
allowed-tools: Bash, Glob, Grep, Read, Edit, Write
---

Use `$ARGUMENTS` as the task description. Read any referenced plan and use the
supplied acceptance checks and validation command. If the caller assigns one
phase, stay within its scope. For a standalone task, derive the checks from the
requested behavior and the repository's instructions.

1. For a new feature or a design with real alternatives, use the `consult`
   skill before forming your own design. Give the goal, fixed decisions, and
   known facts. Ask one open question about how to implement it so each
   consultant can develop an independent approach. Choose the approach using
   their input. Skip this planning consultation for a bug fix with a clear
   reproduction or a mechanical change.
2. Implement the smallest complete change that meets the acceptance checks.
   Reuse existing code. Run the validation command and fix failures.
3. Exercise the changed behavior through the CLI, app, or nearest real
   consumer. Check the observed result against the acceptance criteria.
4. Use the `consult` skill to review the task's diff against those criteria.
   Ask about bugs, regressions, missed requirements, and unnecessary or
   duplicated code. For behavioral findings, ask for the triggering input or
   state and the expected and actual behavior.
5. Before editing, try to reproduce each reported failure yourself on the
   current diff. Run the CLI with the reported input, exercise the app, or
   write a small script or focused test that calls the real implementation.
   Compare the observed result with the requirement. If the scenario behaves
   correctly, leave the code alone. If you cannot exercise the trigger,
   report the finding as unverified and explain why. Use source inspection
   for static claims such as duplicated logic. Skip style nits and
   speculative suggestions.
   For a confirmed failure, apply the smallest fix and rerun the same
   reproduction to show the expected behavior, then rerun the affected checks.
6. Commit the completed change. Report `RESULT: success` or `RESULT: blocked`,
   what changed, how you exercised it, the validation result, and any open
   concerns. Include the commit if successful or the blocker otherwise.
