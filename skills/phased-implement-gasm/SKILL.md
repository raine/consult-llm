---
name: phased-implement-gasm
description: Run a phased implementation with gasm worktree agents. Use when the user asks for phased implementation through gasm or invokes /phased-implement-gasm.
allowed-tools: Bash, Read, Write, Glob, Grep
---

Run `gasm skill coordinator` and follow its instructions for managing agents.
Read the [phased-implement workflow](../phased-implement/SKILL.md) and follow
it with the original `$ARGUMENTS`, including `--plan <path>` if supplied.

- Dispatch from the named branch that will receive the phase commits. Use
  `gasm agent new --branch <phase-id> --base <integration-branch> --file <prompt>`.
  If targeting another gasm project, pass its name with `--project`. Track
  the returned agent address alongside the phase id.
- Use `gasm agent wait` and `gasm agent read` to collect the worker's
  `/implement` report. A timeout leaves the phase pending. Review its commit
  and diff against the integration branch before authorizing a merge.
- For a reviewed phase, tell its worker to run `gasm skill merge` and follow
  the throwaway-worktree ending on the integration branch. That merge removes
  the worker. Confirm the phase's changes on the integration branch before
  releasing dependent phases. Keep blocked worktrees available for inspection.
