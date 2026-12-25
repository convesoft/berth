---
title: Run the Codex tests in CI
status: todo
type: task
priority: low
discovered_from: berth-s527s8
created_at: 2026-12-25T15:13:38Z
---

CI runs the suite with `--skip needs_codex`, because the runners have no Codex. The six tests in
the `needs_codex` module of `tests/install.rs` therefore run only on machines with Codex. They are
part of the evidence for REQ-HOOK-SETUP and REQ-DRY-RUN.

- [ ] Install a pinned Codex in both CI jobs and drop the filter, or record why these tests stay local
