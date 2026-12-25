---
title: Let install tests pass when TMPDIR contains a space
status: todo
type: bug
priority: low
discovered_from: berth-0fp5gz
created_at: 2026-12-25T15:17:00Z
---

17 tests in `tests/install.rs` fail when `TMPDIR` contains a space. Berth quotes the path of its
executable in the hook command, but `berth_command` and some literal checks expect it unquoted.
The behavior of Berth is correct.

Reproduce with a `TMPDIR` such as `$HOME/.tmp/berth sp` and `cargo nextest run --test install`.

- [ ] Expect the quoted path in these tests
