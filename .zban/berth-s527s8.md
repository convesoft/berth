---
title: Stop tests with missing tools from counting as passed
status: in-progress
type: bug
discovered_from: berth-rkxkxq
created_at: 2026-12-25T15:04:27Z
---

Four of the five tests in `tests/cache.rs` return early when sccache is missing and
count as passed. CI does not install sccache, so they never run there. One of them
is the only check of REQ-NO-CACHE, so `tests-passed` can pass without evidence.
Tests in `tests/scope.rs` and `tests/install.rs` skip the same way without the user
bus, the T3 Code slice or Codex.

With sccache 0.23.0 on `PATH`, all 185 tests pass and none skips.

- [ ] Install sccache in CI, or decide that these tests run only locally
- [ ] Make a missing prerequisite visible in the test result
