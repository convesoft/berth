---
title: "Adopt govern-verification: protect settings saved during setup"
status: done
type: task
related:
  - berth-rkxkxq
created_at: 2026-12-25T15:13:12Z
closed_at: 2026-12-25T15:13:12Z
---

Find the checks behind Berth's most consequential promises and add the smallest one missing.

## Summary of Changes

- README promises that setup leaves a file alone if it changed after the plan was made. Setup
  can wait at a prompt in between, and an overwrite would lose settings an agent just saved.
  No test covered it: with the guard in `FileChange::write` removed, all 185 tests passed.
  Added a test that saves settings through a stand-in `codex` between plan and write. It
  checks an existing and a missing file, that setup still writes without a save, and that the
  next run succeeds and keeps the saved settings. It fails without the guard.
- Linked that test and `FileChange::write` to REQ-HOOK-SETUP.
- Linked the unit test `exclusive_waits_for_everything_running` to REQ-QUEUE-ORDER. It is the
  only check that a measurement waits for a command that runs past its wait limit.
- Filled in the verification rules in AGENTS.md.

Checked and kept: without the backup before a write, three tests fail.

Formal verification: not needed now. Tickets start under one kernel lock and `may_start` is a
pure function of the queue with direct tests. The one change made without the lock is a shared
command that passes its wait limit while the lock is stuck. README lets such a command run
beside a measurement. Reassess if another change leaves the lock, or a ticket state or kind is
added.

Remaining limits: a save in the short time between the check and the rename, which includes
writing the backup, is still lost. The new test covers `install` with Claude Code settings. The
other harnesses and `uninstall` share `FileChange::write`.
