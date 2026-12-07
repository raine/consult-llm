---
name: phased-implement
description: Coordinate a large implementation as phases run by workmux worktree agents. The coordinator plans phases and merges them; each phase agent plans with consulted LLMs, implements, gets an LLM review, and commits.
allowed-tools: Bash, Read, Write, Glob, Grep
---

Split a large task into phases and run each phase in its own workmux worktree
agent. You are the coordinator: you plan, dispatch, review results, and merge.
You do not edit source files.

Load the `coordinator` skill first and follow it for all workmux mechanics:
spawning, waiting, capturing, sending skills, merging one agent at a time, and
continuing to monitor across interruptions.

Arguments are `$ARGUMENTS`. Everything is the task description, except
`--plan <path>`, which loads an existing plan instead of writing one.

## 1. Plan

Check `git status` and stop if uncommitted changes would make merging unsafe.
Record the start commit with `git rev-parse HEAD`.
Create `history/<YYYY-MM-DD>-phased-<slug>/` for the plan and phase prompts.
`history/` is shared with worktrees and is not committed.

Unless the split is obvious, use the `consult` skill to ask how to split the
task into phases before writing the plan. Do not draft your own split first.
Combine the proposals into `plan.md` in that directory, choosing between them
where they disagree.

Keep the plan short and focused on scheduling. For each phase, write:

- **id**: short slug, used as the worktree handle
- **goal**: what the phase delivers and what it must not touch
- **depends on**: phase ids that must be merged first
- **done when**: a few concrete acceptance checks, plus a validation command

Phases that depend on nothing run in parallel. Give parallel phases separate
files where possible. When two phases must edit the same area, make one depend
on the other.

## 2. Dispatch

Start every phase whose dependencies are all merged. Write one prompt per phase
to `prompts/<id>.md`, then spawn it from the current branch as described in the
coordinator skill. The prompt includes the phase goal, the acceptance checks,
the plan path, and these instructions:

```markdown
You are implementing one phase of a larger plan. Stay inside this phase's
scope; other phases own the rest.

1. Plan. Use the `consult` skill to ask for an implementation approach only
   for a new feature or a design with real alternatives. Skip it for bug
   fixes with a clear repro and mechanical changes. When you consult, ask
   before forming your own design, so the answers are independent. Give the
   goal, fixed decisions, and known facts, then ask one open question. Do
   not add a numbered list of sub-questions or "X vs Y?" options: that
   outline is your design, and every consultant will fill it in instead of
   forming its own. Decide the approach using that input.
2. Implement the smallest complete change that meets the acceptance checks,
   reusing existing code before adding new layers. Run the validation command
   and fix failures.
3. Exercise the real result: run the CLI, app, or nearest real consumer
   against the acceptance checks, not only the tests.
4. Review. Use the `consult` skill to ask for a critical review of your diff,
   looking for bugs, regressions, missed acceptance checks, and code that is
   unnecessary or duplicates something existing. Treat findings as claims:
   confirm each in the source before changing anything. Skip style nits and
   speculative suggestions.
5. Commit your work.
6. Finish with a short report: `RESULT: success` or `RESULT: blocked`, what
   changed, how you exercised it, validation result, and any open concerns.
```

## 3. Review and merge

When a phase finishes, capture its output and read the report. Check that the
branch has a commit and that the diff matches the phase goal.

- If the phase succeeded, send it the merge skill. Merge one phase at a time and
  wait for each merge to finish before starting the next.
- If it is blocked, failed, or out of scope, do not merge it. Keep its worktree,
  and do not start any phase that depends on it. Let unrelated phases continue.

After each merge, start any phases whose dependencies are now all merged. Handle
every finished phase before spawning new ones so new phases branch from the
latest code.

## 4. Finish

When no more phases can run, run the overall validation command on the
integrated branch. If there was more than one phase, use the `consult` skill to
ask for a critical review of the combined diff since the start commit, with the
plan attached. Focus the review on whether the phases fit together. Send small, clear fixes to a follow-up phase agent; report anything
bigger.

Tell the user which phases merged, the validation result, review findings, and
any blocked phases with their worktree names.
