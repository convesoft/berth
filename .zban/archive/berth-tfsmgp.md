---
title: Update Mara rules to the lean template of 0.4.1-rc.3
status: done
type: task
related:
  - berth-80x4e8
created_at: 2026-12-25T14:44:49Z
closed_at: 2026-12-25T14:44:49Z
---

Berth copied its Mara schema and rules by hand before Mara shipped the `lean`
template. Bring them in line with the template of 0.4.1-rc.3.

## Summary of Changes

Added `results.dl`, `changes.dl`, and the views and `tests-passed` gate that use
them. Updated `grounding.dl` with the views for affected tests, enforcement,
risks, gaps and impact. The schema and invariants already matched. Only the
`[code]` section of `.mara/config.toml` differs from the template.

`mara schema validate`, `mara project validate` and `zban check` passed.
`enforcement-map` and `file-grounding` for `src` print the same rows as before.
The new path views and `verification-snapshot` run. The test result views need
a pinned Rust grammar (`mara code add rust`) and a nextest report, which are not
set up. No Rust code changed, so Cargo checks were not run.
