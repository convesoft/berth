---
title: Fail a test reliably when the queue lock is lost
status: done
type: task
created_at: 2026-12-25T17:42:41Z
closed_at: 2026-12-25T17:53:35Z
---

Without a working queue mutex, Berth can grant too many slots or run a measurement beside other
work. No test reliably notices: with `lock_queue` in `src/slots.rs` releasing its `flock` right
after taking it, the slots tests failed in only 3 of 8 runs.

- [x] Add a test to `tests/slots.rs` that starts many short shared and `-x` commands together and
      checks the slot limit and exclusivity from an append-only log. Link it to REQ-QUEUE-ORDER
- [x] Without the lock: run it at least 10 times in a scratch clone and count the failures
- [x] Show that it fails when a measurement ignores one running command
- [x] Unchanged code: run it at least 20 times, some during a build, without a failure

## Summary of Changes

Added `a_crowd_of_commands_never_exceeds_the_slots_or_overlaps_a_measurement` to
`tests/slots.rs`, linked to REQ-QUEUE-ORDER. 24 callers run 100 commands, 14 of them `-x`, in
three slots. No product change.

Proof: `cargo nextest run --locked --test slots -E 'test(crowd)'`

- `lock_queue` releasing its `flock` at once: failed in 12 of 12 runs, each with an overlap in the
  log. In 8 of them commands also waited for good, and the 30 s limit ended the test.
- `may_start` letting a measurement ignore one running command: failed in 5 of 5 runs.
- Unchanged code: passed 30 of 30 runs, 15 of them beside release builds, in 3.3 to 4.0 s.
- `check` passed. `test` passed with all 193 tests.

After review the callers no longer wait for each other at a barrier, which hung the test when a
thread could not start. Without the lock the test still failed in 12 of 12 runs, each with an
overlap. Unchanged code passed 12 of 12. With `TasksMax=12` the test now fails at once.

Ruled out:

- 120 commands with 17 measurements caught the missing lock as often, but took up to 5.0 s.
- Reporting only the failed commands hid the overlap behind the wait limit in most runs.
- A systemd scope per command. The test gives `berth` a PATH without `busctl`, so it runs each
  command outside a scope and needs no user bus.

Remaining limit: a `berth` that cannot get the queue lock for 3 s runs a shared command without a
slot, by design. The test reports that as a failure. It did not happen in these runs.
