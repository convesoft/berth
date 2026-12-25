---
title: Make a measurement wait for a ticket it cannot read
status: done
type: bug
priority: low
discovered_from: berth-aa722v
created_at: 2026-12-25T16:41:30Z
closed_at: 2026-12-25T21:06:18Z
---

`scan` in `src/slots.rs` skips a ticket that it cannot open or decode. A measurement can then start
while that ticket's command runs. The review reproduced it with a ticket created under
`umask 0477`, and with a usual ticket and a measurement limited to five open descriptors. `scan`
skips a ticket whatever the reason that opening it failed.

AGENTS.md says that an exclusive measurement must never run unguarded by accident. REQ-QUEUE-ORDER
limits its promise to readable tickets today.

- [x] Decide how a measurement treats an unreadable ticket: wait, or refuse with status 75
- [x] Set the ticket's mode regardless of the umask
- [x] Cover other failures to open a ticket, such as too few descriptors
- [x] Update README, REQ-QUEUE-ORDER and its tests

## Summary of Changes

A measurement that could start beside a ticket it cannot open, probe, read or decode exits 75 and
names the file. A ticket gets mode 0600 whatever the umask. Shared commands still ignore an
unreadable ticket.

Proof: `cargo nextest run --locked --no-fail-fast`, 201 passed. `check` and `check:assumptions`
pass. Without the mode, the check on arrival or the check after waiting, at least one of the three
new tests in `tests/slots.rs` fails.

Ruled out: waiting for the unreadable ticket. A waiting measurement holds back shared commands, so
a leftover file would delay all of them until `wait_exclusive_secs`.
