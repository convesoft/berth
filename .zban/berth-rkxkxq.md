---
title: Adopt project commands in t3.json (set-up-project-commands)
status: in-progress
type: task
related:
  - berth-fmtfj7
created_at: 2026-12-25T15:02:22Z
---

Register Berth's commands under the names Increment uses, so agents and T3 Code
run the same checks. Commit the nextest configuration that writes the JUnit
report Mara's `tests-passed` gate reads.

- [ ] Register `test`, `check`, `check:assumptions` and `verify:npm` in `t3.json`
- [ ] Run each from a clean checkout
- [ ] Record them in the Commands section of AGENTS.md
