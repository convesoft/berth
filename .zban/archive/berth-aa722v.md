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

Six reviews found that the first wordings promised more than Berth does. The requirements and
README now state these limits, and Berth's behavior is unchanged:

- A measurement waits only for commands in the queue. It does not see a command whose `berth` was
  killed or that runs directly, for example with `BERTH_BYPASS=1` or after the queue failed.
- A refused limit is reported, and the command still runs.
- `berth` reads the configuration before it waits, so a waiter can set older limits again.
- A signal that arrives while `berth` takes the queue mutex comes too late to end the wait if that
  look at the queue ends it, with a slot or at the wait limit. The command may start. `berth` then passes on one such signal, unless
  the command has already finished.
- A signal that the caller ignores or blocks does not end the wait.

Added tests for limits that hold while the first command runs, a refused limit, an ignored SIGHUP,
a signal that comes too late to end the wait, and a measurement beside commands outside the queue.
Extended two tests to a measurement after a killed holder, and to SIGHUP and SIGQUIT while waiting.

Proof: on the merged code, `cargo nextest run` passed all 192 tests with every prerequisite
present. In separate copies, a linked test failed for each of these breakages: the command inherits
the ticket lock, dead tickets count as held, limits are missing or come after the command, a
refused limit stops the command, Berth changes the slice it nests under, signals are not passed on
while the command runs or from just before its start, all four signals or only SIGHUP and SIGQUIT
do not end the wait, an ignored signal is handled, and `BERTH_BYPASS=1` joins the queue.
`mara project validate` and `zban check` passed.

The late-signal test also passed with pauses of 4.4 s before it takes the queue mutex, before it
looks for the waiting `berth`, before and after it sends the signal, and, on every other attempt,
just before it stops `berth`. A pause there on every attempt fails the test, because Berth gives up
on the mutex after 3 s.

Ruled out: linking `default_configuration_nests_under_t3_code`, because it only runs inside
T3 Code.
