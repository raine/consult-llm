---
name: phased-implement
description: Coordinate a large implementation as phases run by workmux worktree agents. The coordinator plans phases and merges them; each phase agent plans with consulted LLMs, implements, gets an LLM review, and commits.
allowed-tools: Bash, Read, Write, Glob, Grep
---

When invoked directly, load the workmux `coordinator` skill for launching,
monitoring, and merging worktree agents. When invoked by
`phased-implement-gasm`, use the gasm coordinator instructions it supplies
for those operations.

Run each phase in its own worktree. As coordinator, plan, dispatch, review
results, and merge. Phase agents edit the source. Keep track of active agents
across interruptions.

Arguments are `$ARGUMENTS`. Everything is the task description, except
`--plan <path>`, which loads an existing plan instead of writing one.

## 1. Plan

Check `git status` and stop if uncommitted changes would make merging unsafe.
Record the start commit with `git rev-parse HEAD`.
Create `history/<YYYY-MM-DD>-phased-<slug>/` for the plan and phase prompts.
Keep these files uncommitted. If the plan is outside the worker's checkout
and `history/` is not shared, include the relevant plan text in its prompt.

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
coordinator instructions. In the prompt, explicitly instruct the agent to use the
`implement` skill for the assigned phase. Include the phase id, goal, scope
boundaries, plan path or excerpt, acceptance checks, and validation command.
Use worktree-relative paths for files the agent needs to read.

## 3. Review and merge

When a phase finishes, capture its output and read the report. Check that the
branch has a commit and that the diff matches the phase goal.

- If the phase succeeded, follow the coordinator's merge instructions. Merge one
  phase at a time and confirm it landed before starting the next merge.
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
