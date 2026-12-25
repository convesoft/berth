---
title: Decide which README promises become Mara contracts
status: draft
type: task
tags:
  - maintainer
discovered_from: berth-0fp5gz
created_at: 2026-12-25T15:13:12Z
---

These README promises have tests but no requirement. Mara's `test-changes` view reports a
removed test, but it cannot say which promise lost its check, and `tests-passed` cannot gate it.

- [ ] A killed `berth` frees its slot or its place in the queue at once. A daemon it leaves
      behind holds no slot. Tests: `killed_holder_frees_its_slot`,
      `killed_waiter_leaves_the_queue`, `daemon_left_behind_by_the_command_holds_no_slot`.
- [ ] Project slices apply the configured CPU weight and memory ceilings. Berth never changes a
      slice it nests under. Tests: `slice_limits_follow_the_configuration`,
      `nests_under_a_listed_slice`.
- [ ] Signals sent to `berth` reach the command. Test: `signals_sent_to_berth_reach_the_command`.

Recommendation: accept all three. The first matters most, because a stuck slot would block every
agent on the machine.
