---
title: Run Berth's commands through dev.toml (set-up-project-commands)
status: done
type: task
related:
  - berth-rkxkxq
created_at: 2026-12-27T09:45:52Z
closed_at: 2026-12-27T09:46:30Z
---

Berth declares its commands in `t3.json`, which only T3 Code reads. Declare them in `dev.toml`
so that `dev` runs them with the same results. The scripts stay, and CI keeps calling them
directly because `dev` is not installed there.

- [x] Declare build, test, check, its assumptions variant, verify npm and checks in `dev.toml`
- [x] Remove `t3.json`, which has no worktree hook
- [x] Use the new names in AGENTS.md and the verify-berth skill
- [x] Compare each `dev` command with the direct one, for a pass and for a failure

## Summary of Changes

`dev.toml` declares the commands, and `t3.json` is gone. Weights follow `.berth.toml`: every task
takes a shared slot except the assumptions variant, which is `light`.

Proof: `dev` 0.2.1 and the direct commands ran side by side, the failures in two clean clones.
Exit statuses and test counts were equal. The output differed only in build progress, times and
run IDs.

| Case | Exit status, direct and `dev` | Tests |
| --- | --- | --- |
| build, test, check, assumptions, verify npm | 0 | 201 passed |
| `-E` filter without sccache and Codex | 0 | 191 passed |
| Filter that matches nothing | 4 | 0 |
| Failing unit test | 100 | 201 passed, 1 failed |
| Formatting error | 1 | None |
| Unused function in `check` | 101 | None |
| Invalid zban status | 1 | None |
| `npm/smoke.mjs` exits 3 | 3 | None |
| Syntax error in `build` | 101 | None |

`dev checks` ran all three tasks after failures and exited 1. `berth explain` leaves `dev` calls
unchanged. `berth status` showed one slot for each running `dev` task, also while the tests
started Berth themselves.

Ruled out: `dev test <path>`, because nextest matches a path against test names and finds none.
`[setup]`, because a fresh checkout needs no preparation. `affected`, because Berth has no command
that selects and runs affected tests.
