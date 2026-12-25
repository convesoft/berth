---
title: Give the two "refused" scope tests their own sandboxes
status: todo
type: bug
priority: low
discovered_from: berth-v17f8y
created_at: 2026-12-25T17:48:13Z
---

`cargo test --locked --test scope` often fails in
`a_refused_limit_is_reported_once_and_the_command_runs_in_its_scope`: in 5 of 7 runs at 6e04dfc.
It and `refused_scope_runs_the_command_once` both call `Sandbox::new("refused")`. The directory
and slice names come from the pid and that tag, so as threads of one process the tests delete
each other's files. cargo-nextest runs each test in its own process and is not affected.

- [ ] Give one of the two tests another tag and run `cargo test --locked --test scope` ten times
