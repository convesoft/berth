---
title: Adopt Thin Mara and zban for Berth
status: done
type: task
created_at: 2026-12-14T11:26:05Z
closed_at: 2026-12-14T11:29:41Z
---

Install the Increment Mara template and configure Rust markers. Link core
Berth requirements to existing code and tests. Document how to find contracts,
track work, and validate both projects.

## Summary of Changes

Configured the Increment template for Rust. Linked queue, launch, hook, and
installation contracts to existing code and tests. Added lookup examples and
contributor instructions. Berth's runtime behavior is unchanged.

`mara schema validate`, `mara project validate`, and `zban check` passed.
The enforcement map shows 13 requirements with code and test links. In a
disposable copy, removing a test marker and a structural marker triggered
both expected validation errors.

`cargo fmt --check` and `cargo clippy --all-targets -- -D warnings` passed.
`cargo test -- --show-output` passed all 176 tests with a temporary copy of
sccache. The default Mara project initializer offers only the engineering
and empty templates, so we copied the supplied schema and rules directly.

## Mara items

GOAL-SHARED-MACHINE, GOAL-AGENT-CONTROL, REQ-QUEUE-ORDER, REQ-QUEUE-FAILURE,
REQ-NESTED-SLOT, REQ-COMMAND, REQ-SCOPE-FAILURE, REQ-NO-CACHE, REQ-CLASSIFICATION,
REQ-CHECKOUT-RULES, REQ-REWRITE, REQ-HOOK-FAILURE, REQ-EXPLAIN, REQ-DRY-RUN,
REQ-HOOK-SETUP, ADR-RULE-OWNERSHIP
