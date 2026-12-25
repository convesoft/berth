---
title: Adopt project commands in t3.json (set-up-project-commands)
status: done
type: task
related:
  - berth-fmtfj7
created_at: 2026-12-25T15:02:22Z
closed_at: 2026-12-25T15:04:27Z
---

Register Berth's commands under the names Increment uses, so agents and T3 Code
run the same checks. Commit the nextest configuration that writes the JUnit
report Mara's `tests-passed` gate reads.

- [x] Register `test`, `check`, `check:assumptions` and `verify:npm` in `t3.json`
- [x] Run each from a clean checkout
- [x] Record them in the Commands section of AGENTS.md

## Summary of Changes

Registered the four commands. `check`, `check:assumptions` and `verify:npm` run scripts
in `scripts/`, because a command in `t3.json` holds no shell logic. `.berth.toml` queues
the two that build. `.config/nextest.toml` writes the JUnit report. The rules in AGENTS.md
now name the commands.

Proof: each command, read from `t3.json`, exited 0 in its own clean clone. `test` ran 185
tests and wrote the report. `check` failed on a formatting error and on an unused function.
`check:assumptions` failed on an invalid zban status and on an unknown Mara ID. With
sccache 0.23.0 on `PATH`, no test skipped and all 185 passed. `tests-passed` passed for all
15 requirements on a run without sccache, where the check of REQ-NO-CACHE had skipped.

Review found that an exported `CDPATH` could send the scripts to another checkout. They now
clear it.

Ruled out: `cargo test` for `test`, because it writes no JUnit report. `test:files`,
`test:affected`, `test:regression` and `benchmark:<name>`, because Berth has no such command.
