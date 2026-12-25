---
title: Give the two "refused" scope tests their own sandboxes
status: done
type: bug
priority: low
discovered_from: berth-v17f8y
created_at: 2026-12-25T17:48:13Z
closed_at: 2026-12-25T17:53:22Z
---

`cargo test --locked --test scope` often fails in
`a_refused_limit_is_reported_once_and_the_command_runs_in_its_scope`: in 5 of 7 runs at 6e04dfc.
It and `refused_scope_runs_the_command_once` both call `Sandbox::new("refused")`. The directory
and slice names come from the pid and that tag, so as threads of one process the tests delete
each other's files. cargo-nextest runs each test in its own process and is not affected.

- [x] Give one of the two tests another tag and run `cargo test --locked --test scope` ten times

## Summary of Changes

`refused_scope_runs_the_command_once` has its own sandbox tag. The scope tests passed in 10 of 10 runs as threads of one process, and the full suite passed under cargo-nextest.
