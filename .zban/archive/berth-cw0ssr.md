---
title: Pin the Rust grammar and test query for Mara
status: done
type: task
related:
  - berth-tfsmgp
created_at: 2026-12-25T14:54:37Z
closed_at: 2026-12-25T14:54:37Z
---

Mara's test result views and the `tests-passed` gate need a pinned Rust grammar
and test query. The lean template leaves them to each project.

## Summary of Changes

Ran `mara code add rust`, which pinned both in `.mara/config.toml`. Code links now
name the declaration that owns the marker, except the one above `impl Format` in
`src/ui.rs`, which resolves to the file. AGENTS.md says to cache the grammar on
a new machine. Rust is the only language with `@mara` markers, so no other
language needs a pin.

Proof: `mara schema validate`, `mara project validate` and `zban check` passed.
`enforcement-map` prints the same rows as before. `cargo nextest run` passed all
185 tests with a JUnit report from a temporary configuration. `mara results read`
converted it, `unmatched-cases` returned no rows, and `tests-passed` passed for all
15 requirements. It fails for ADR-RULE-OWNERSHIP, which declares no enforcement and
has no linked test.

Not covered: a committed nextest configuration for the JUnit report, which belongs
to `set-up-project-commands`.
