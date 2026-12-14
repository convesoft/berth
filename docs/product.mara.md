# Product goals

## Goals

---

<a id="01M9T4WHM56TGHD87PXD1X6WN5"></a>

### Coordinate heavy work across agents and worktrees

| Type | Goal |
| --- | --- |
| ID | GOAL-SHARED-MACHINE |
| Status | Accepted |

Let builds share a Linux machine while measurements wait for a quiet machine.
Keep the queue independent of any one agent or checkout.

---

<a id="01M9T4WTFT353FVQVT65V76B60"></a>

### Keep agents in control of their commands

| Type | Goal |
| --- | --- |
| ID | GOAL-AGENT-CONTROL |
| Status | Accepted |

Users choose which commands enter the queue. An agent can inspect that choice
and keep its existing shell, settings, and unrelated hooks.
