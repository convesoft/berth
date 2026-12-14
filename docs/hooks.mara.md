# Hooks

Run `berth explain cargo test` in the checkout to see which rule applies.
See [Choosing a rule](../README.md#choosing-a-rule) for configuration examples.

## Requirements

---

<a id="01M9T4XFQMZGGD6WQ0XHPGA14E"></a>

### Queue only commands that match a rule

| Type | Requirement |
| --- | --- |
| ID | REQ-CLASSIFICATION |
| Status | Accepted |
| Enforcement | Behavioral |
| Contributes to | [GOAL-AGENT-CONTROL](product.mara.md#01M9T4WTFT353FVQVT65V76B60) |

A matching machine rule takes precedence over all checkout rules. Within
each set, `skip` wins over `exclusive`, which wins over `shared`. A lone
`no_cache` match selects a shared slot. Unmatched commands pass unchanged.

---

<a id="01M9T4XFR8EJDTYDV6JA5ZZJBJ"></a>

### Limit checkout settings to command patterns

| Type | Requirement |
| --- | --- |
| ID | REQ-CHECKOUT-RULES |
| Status | Accepted |
| Enforcement | Structural |
| Contributes to | [GOAL-AGENT-CONTROL](product.mara.md#01M9T4WTFT353FVQVT65V76B60) |

The checkout file accepts only the `shared`, `exclusive`, `skip`, and
`no_cache` pattern lists. If it contains other keys, the hook ignores the
whole file and still applies machine rules.

---

<a id="01M9T4XFRQTFW43J136XYGHB67"></a>

### Add the prefix once or explain a refusal

| Type | Requirement |
| --- | --- |
| ID | REQ-REWRITE |
| Status | Accepted |
| Enforcement | Behavioral |
| Contributes to | [GOAL-AGENT-CONTROL](product.mara.md#01M9T4WTFT353FVQVT65V76B60) |

For a matched command, the hook inserts the missing prefix or flags where
safe. The rewritten command passes on the next call. If the hook detects a
match where insertion is unsafe, it refuses and shows a command to run.

---

<a id="01M9T4XFSF0VQJK3FWTAYCJR5K"></a>

### Let the agent continue on hook errors

| Type | Requirement |
| --- | --- |
| ID | REQ-HOOK-FAILURE |
| Status | Accepted |
| Enforcement | Behavioral |
| Contributes to | [GOAL-AGENT-CONTROL](product.mara.md#01M9T4WTFT353FVQVT65V76B60) |

For invalid event JSON, invalid machine settings, or bad hook arguments,
`berth hook` exits 0 and writes nothing to stdout.

---

<a id="01M9T4XFSY7KSF15HJWYRER1MZ"></a>

### Preview the hook decision without running the command

| Type | Requirement |
| --- | --- |
| ID | REQ-EXPLAIN |
| Status | Accepted |
| Enforcement | Behavioral |
| Contributes to | [GOAL-AGENT-CONTROL](product.mara.md#01M9T4WTFT353FVQVT65V76B60) |

For the same command, directory, and rules, `berth explain` reports the
hook decision and any matching rules. It takes no slot and runs no command.

---

## Decisions

---

<a id="01M9T4XFVEYYMVM0TP65M15HWC"></a>

### Keep resource policy on the machine

| Type | Decision |
| --- | --- |
| ID | ADR-RULE-OWNERSHIP |
| Status | Accepted |
| Justifies | [REQ-CHECKOUT-RULES](#01M9T4XFR8EJDTYDV6JA5ZZJBJ) |
| Justifies | [REQ-CLASSIFICATION](#01M9T4XFQMZGGD6WQ0XHPGA14E) |

A checkout can name expensive commands, but only the machine owner can set
limits and environment variables. Loading the full machine configuration
from a checkout would let a repository change how other commands run.
