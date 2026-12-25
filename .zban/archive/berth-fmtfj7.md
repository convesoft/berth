---
title: Add review, auto-merge and delegation rules to AGENTS.md
status: done
type: task
created_at: 2026-12-25T14:52:18Z
closed_at: 2026-12-25T14:52:18Z
---

Bring AGENTS.md up to date with the Increment template and Mara's workflow.

## Summary of Changes

Added the review policy with sensitive paths, PR as the default hand-in, squash
auto-merge after review, Mara waiver and grounding rules, and Mara's table of
models for delegated work. Enabled auto-merge in the GitHub repository settings.
The ruleset on `main` already required both Linux checks.

Proof: `zban check` and `mara project validate` passed, every named path exists,
and `orchestrator_capabilities` lists every model at its reasoning level.

Ruled out: a ban on `Co-Authored-By` trailers, by the maintainer's choice.
Not covered: the Commands table and `t3.json` (`set-up-project-commands`) and
`govern-verification adopt`.
