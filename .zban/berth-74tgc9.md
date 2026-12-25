---
title: Apply the current limits when a queued command starts
status: todo
type: bug
priority: low
discovered_from: berth-aa722v
created_at: 2026-12-25T16:41:30Z
---

`berth` reads its configuration before it waits for a slot. A command that was called before a
change and starts after it sets the older CPU weight and memory ceilings again. They then also
apply to commands that already run in the same slices, until the next call of `berth`.

REQ-SLICE-LIMITS and README describe this today.

- [ ] Read the limits again when the wait ends, or decide to keep the behavior
- [ ] Keep the failure behavior if the configuration has become invalid meanwhile
- [ ] Update README, REQ-SLICE-LIMITS and its tests
