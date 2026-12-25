---
title: Make a measurement wait for a ticket it cannot read
status: todo
type: bug
priority: low
discovered_from: berth-aa722v
created_at: 2026-12-25T16:41:30Z
---

`scan` in `src/slots.rs` skips a ticket that it cannot open or decode. A measurement can then start
while that ticket's command runs. The review reproduced it with a ticket created under
`umask 0477`. A usual umask leaves tickets readable.

AGENTS.md says that an exclusive measurement must never run unguarded by accident. REQ-QUEUE-ORDER
limits its promise to readable tickets today.

- [ ] Decide how a measurement treats an unreadable ticket: wait, or refuse with status 75
- [ ] Set the ticket's mode regardless of the umask
- [ ] Update README, REQ-QUEUE-ORDER and its tests
