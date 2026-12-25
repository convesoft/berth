---
title: Decide which README promises become Mara contracts
status: done
type: task
tags:
  - maintainer
discovered_from: berth-0fp5gz
created_at: 2026-12-25T15:13:12Z
closed_at: 2026-12-25T15:16:11Z
---

These README promises have tests but no requirement. Mara's `test-changes` view reports a
removed test, but it cannot say which promise lost its check, and `tests-passed` cannot gate it.

- [x] A killed `berth` frees its slot or its place in the queue at once. A daemon it leaves
      behind holds no slot. Tests: `killed_holder_frees_its_slot`,
      `killed_waiter_leaves_the_queue`, `daemon_left_behind_by_the_command_holds_no_slot`.
- [x] Project slices apply the configured CPU weight and memory ceilings. Berth never changes a
      slice it nests under. Tests: `slice_limits_follow_the_configuration`,
      `nests_under_a_listed_slice`.
- [x] Signals sent to `berth` reach the command. Test: `signals_sent_to_berth_reach_the_command`.

Recommendation: accept all three. The first matters most, because a stuck slot would block every
agent on the machine.

## Summary of Changes

The maintainer accepted all three on 2026-12-25. Added REQ-SLOT-RELEASE, REQ-SLICE-LIMITS and
REQ-SIGNALS to `docs/execution.mara.md` and linked them to the code and the tests above.
REQ-SIGNALS also covers a signal that ends the wait for a slot, as README promises. Its test is
`signal_while_waiting_ends_berth_and_leaves_no_queue_entry`.

Proof: `cargo nextest run` passed all 186 tests. In separate copies, the linked tests failed when
the command inherited the ticket lock, when dead tickets counted as held, when no slice limit was
set, when Berth changed the slice it nests under, when signals were not passed on, and when a
signal did not end the wait. `mara project validate` and `zban check` passed.

Ruled out: linking `default_configuration_nests_under_t3_code`, because it only runs inside
T3 Code.
