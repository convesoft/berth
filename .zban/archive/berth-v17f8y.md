---
title: Protect the systemd deadline and the binary replacement with tests
status: done
type: task
related:
  - berth-aa722v
created_at: 2026-12-25T17:43:29Z
closed_at: 2026-12-25T17:48:13Z
---

Two README promises hold today, but breaking either one leaves all 192 tests passing.

- A user manager that does not answer within 5 seconds costs one line on stderr. The command
  then runs once outside a scope and keeps its own exit status. The deadline is in `read_stderr`
  in `src/launch/busctl.rs`.
- Setup replaces `<bin dir>/berth` through a temporary file and a rename, so it does not disturb
  a `berth` that is running a command. This is `write_atomic` in `src/install/mod.rs`.

- [x] Test the deadline in `tests/scope.rs`, linked to REQ-SCOPE-FAILURE
- [x] Test the replacement in `tests/install.rs`, linked to REQ-HOOK-SETUP
- [x] Show in scratch clones that each test fails when its promise is broken

## Summary of Changes

- `unanswered_scope_request_runs_the_command_once` uses a `busctl` that hangs. It checks the one
  line on stderr, the single run, the exit status, that berth gives up after 5 to 10 seconds, and
  that no `busctl` is left. The stand-in reads a FIFO that the test holds open, so it ends with the
  test. The other tests that run without a scope now have the same 30-second limit.
- `sync_replaces_a_binary_that_is_running_a_command` syncs while the installed binary runs a
  command. It checks that sync succeeds, that the new binary is in place, and that the command
  is still running after sync and then ends with its own status.
- REQ-HOOK-SETUP now covers the replacement. Its text did not mention it.

Proof: `cargo nextest run --locked --no-fail-fast` passed all 194 tests with no module left out.
The two new tests passed 10 more runs. `check` and `check:assumptions` passed.

Full suite in scratch clones, each with one breakage. Each time only the new test failed and
193 passed:

| Breakage | Failing test | Message |
| --- | --- | --- |
| Deadline check in `read_stderr` removed | `unanswered_scope_request_…` | still running after 30s |
| `SYSTEMD_TIMEOUT` of 60 s | `unanswered_scope_request_…` | still running after 30s |
| Deadline of 1 s or 10 s with the same message | `unanswered_scope_request_…` | gave up after 1 s or 10 s |
| `busctl` not killed on the deadline | `unanswered_scope_request_…` | berth left its busctl running |
| `write_atomic` writes in place | `sync_replaces_a_binary_…` | Text file busy (os error 26) |

Ruled out: a stand-in that sleeps, because it can outlive a failed test. Also ruled out: making the
binary stale from the test process, because under `cargo test` a fork in another thread can hold
it open for writing and stop it from starting.

Remaining limit: no test stops setup halfway through a write, so removing the old binary and then
writing the new one directly would still pass.
