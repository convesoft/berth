---
title: Stop tests with missing tools from counting as passed
status: done
type: bug
discovered_from: berth-rkxkxq
created_at: 2026-12-25T15:04:27Z
closed_at: 2026-12-25T15:18:56Z
---

Four of the five tests in `tests/cache.rs` return early when sccache is missing and
count as passed. CI does not install sccache, so they never run there. One of them
is the only check of REQ-NO-CACHE, so `tests-passed` can pass without evidence.
Tests in `tests/scope.rs` and `tests/install.rs` skip the same way without the user
bus, the T3 Code slice or Codex.

With sccache 0.23.0 on `PATH`, all 185 tests pass and none skips.

- [x] Install sccache in CI, or decide that these tests run only locally
- [x] Make a missing prerequisite visible in the test result

## Summary of Changes

A test whose prerequisite is missing now fails and names it. These tests live in `needs_*`
modules, so contributors leave them out by name with `cargo test` or nextest. CI installs
sccache 0.23.0, checked by SHA-256, and runs the suite inside `app-t3code-agents.slice`. It
leaves out only `needs_codex` (berth-d3vkce).

Proof, `cargo nextest run --locked --no-fail-fast`:

- Without sccache: 182 passed, the 4 sccache tests failed. `tests-passed` for REQ-NO-CACHE failed.
- With `needs_sccache` and `needs_codex` filtered out: `tests-passed` for REQ-NO-CACHE failed
  with `not_run`.
- With sccache 0.23.0: all 186 passed, and so did `tests-passed` for REQ-NO-CACHE.
- Without a user bus and without the three modules that use it: 167 passed.
- CI run 51805349263: the 4 sccache tests ran and passed on x64 and arm64.

Review found that the bus check rejected a valid address with a `guid`, and that eight tests in
`tests/slots.rs` needed the bus without saying so. The check now asks the user manager through
`busctl`, and those tests moved into `needs_user_bus`.

Ruled out: `#[ignore]`, because a default run would then leave the tests out even where the tools
exist. An environment variable that turns skips back on, because skipped tests would count as
passed again. Keeping the sccache tests local, because the pinned download takes about a second.
