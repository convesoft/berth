# Command execution

Use `berth status` to see which commands hold slots and which are waiting.
See [wait limits](../README.md#wait-limits) before setting a command timeout.

## Requirements

---

<a id="01M9T4WTG1H75HATAA7X4H2X1S"></a>

### Give measurements priority over shared waiters

| Type | Requirement |
| --- | --- |
| ID | REQ-QUEUE-ORDER |
| Status | Accepted |
| Enforcement | Behavioral |
| Contributes to | [GOAL-SHARED-MACHINE](product.mara.md#01M9T4WHM56TGHD87PXD1X6WN5) |

Berth grants at most `slots` shared slots at once. A waiting exclusive command
blocks new shared grants and starts only after every running command in the queue
finishes, including one past its wait limit. A command is in the queue while its
`berth` is alive and holds a ticket, whatever the umask. If an exclusive command
could start but cannot read a ticket that may be live, it exits 75 without running.
A command that Berth runs directly has no ticket, for example with
`BERTH_BYPASS=1` or after configuration or queue access failed.
Within each mode, Berth grants slots in arrival order.

---

<a id="01M9T4XFN981MJ8Y77H5CQ88XE"></a>

### Protect measurements when the queue is unavailable

| Type | Requirement |
| --- | --- |
| ID | REQ-QUEUE-FAILURE |
| Status | Accepted |
| Enforcement | Behavioral |
| Contributes to | [GOAL-SHARED-MACHINE](product.mara.md#01M9T4WHM56TGHD87PXD1X6WN5) |

If configuration or queue access fails, or the applicable wait limit expires,
Berth warns and runs a shared command without a slot. Under the same conditions,
a top-level exclusive request exits 75 without running the command.
`BERTH_BYPASS=1` skips the queue in either mode.

---

<a id="01M9T4XFNN2FY1CM39Q2W03B2X"></a>

### Reuse a live outer slot

| Type | Requirement |
| --- | --- |
| ID | REQ-NESTED-SLOT |
| Status | Accepted |
| Enforcement | Behavioral |
| Contributes to | [GOAL-SHARED-MACHINE](product.mara.md#01M9T4WHM56TGHD87PXD1X6WN5) |

A nested invocation runs immediately when `BERTH_SLOT` identifies a live
running command. Stale or waiting tickets grant no access. Inside a shared
slot, a nested `--exclusive` request runs with a warning that it lacks exclusivity.

---

<a id="01M9T4XFP1J6P5QAC1H22X96ER"></a>

### Preserve the command and its result

| Type | Requirement |
| --- | --- |
| ID | REQ-COMMAND |
| Status | Accepted |
| Enforcement | Behavioral |
| Contributes to | [GOAL-AGENT-CONTROL](product.mara.md#01M9T4WTFT353FVQVT65V76B60) |

Berth preserves arguments, working directory, and standard streams. It returns
the command's exit status or 128 plus the signal number if a signal kills it.

---

<a id="01M9T4XFPMQD4E1TXENNPPRRZC"></a>

### Run once if systemd cannot create a scope

| Type | Requirement |
| --- | --- |
| ID | REQ-SCOPE-FAILURE |
| Status | Accepted |
| Enforcement | Behavioral |
| Contributes to | [GOAL-AGENT-CONTROL](product.mara.md#01M9T4WTFT353FVQVT65V76B60) |

If Berth cannot enter a systemd scope, it reports the failure once on stderr.
It runs the command once outside the scope and returns the command's status.

---

<a id="01M9T4XFQ48MD69N8BH2K9D7AV"></a>

### Keep cold builds in the queue

| Type | Requirement |
| --- | --- |
| ID | REQ-NO-CACHE |
| Status | Accepted |
| Enforcement | Behavioral |
| Contributes to | [GOAL-SHARED-MACHINE](product.mara.md#01M9T4WHM56TGHD87PXD1X6WN5) |

`--no-cache` and `BERTH_NO_CACHE=1` disable the sccache wrapper and tell Nx
to skip its cache. The command keeps its queue and scope rules. Nested calls
inherit the cache settings.

---

<a id="01MAPW9P64QCGFKK60AWR3FH1G"></a>

### Free the slot when Berth is killed

| Type | Requirement |
| --- | --- |
| ID | REQ-SLOT-RELEASE |
| Status | Accepted |
| Enforcement | Behavioral |
| Contributes to | [GOAL-SHARED-MACHINE](product.mara.md#01M9T4WHM56TGHD87PXD1X6WN5) |

If `berth` is killed, its slot or its place in the queue is free at once. Its
command may keep running without a slot, and a measurement does not wait for it.
A process that a finished command leaves behind holds no slot.

---

<a id="01MAPW9P8VKXMQZ78D28MN1T4H"></a>

### Apply limits only to Berth's own slices

| Type | Requirement |
| --- | --- |
| ID | REQ-SLICE-LIMITS |
| Status | Accepted |
| Enforcement | Behavioral |
| Contributes to | [GOAL-SHARED-MACHINE](product.mara.md#01M9T4WHM56TGHD87PXD1X6WN5) |

Before a command starts in its systemd scope, Berth sets the configured CPU
weight and soft memory ceiling on the project's slice, and the ceilings for all
heavy work on the parent slice. It uses the configuration from when `berth` was
called, before any wait. A changed or removed value takes effect with the next
call, until a command that was called earlier starts and sets the older values
again. If systemd refuses a value, Berth reports it once and runs the command in
its scope anyway. Berth never changes a slice it nests under.

---

<a id="01MAPW9PAW88Q8MJSK08Z0XJHM"></a>

### Pass signals on to the command

| Type | Requirement |
| --- | --- |
| ID | REQ-SIGNALS |
| Status | Accepted |
| Enforcement | Behavioral |
| Contributes to | [GOAL-AGENT-CONTROL](product.mara.md#01M9T4WTFT353FVQVT65V76B60) |

SIGINT, SIGTERM, SIGHUP, and SIGQUIT sent to `berth` reach the running command.
While `berth` waits for a slot, the signal ends the wait, removes its place in
the queue, and the command does not start. If the signal arrives as the wait
ends for another reason, the command may still start, with or without a slot.
Berth then passes on the signal, or only one of them if several arrived, unless
the command has already finished. None of this holds for a signal that the
caller of `berth` ignores or blocks. An ignored signal stays ignored for the
command too.
