# Installation

Use `berth sync --dry-run` to inspect changes after adding an agent profile.
See [Installing](../README.md#installing) for the files each agent uses.

## Requirements

---

<a id="01M9T4XFTA53DH8NQX98M9M366"></a>

### Preview changes without writing them

| Type | Requirement |
| --- | --- |
| ID | REQ-DRY-RUN |
| Status | Accepted |
| Enforcement | Behavioral |
| Contributes to | [GOAL-AGENT-CONTROL](product.mara.md#01M9T4WTFT353FVQVT65V76B60) |

With `--dry-run`, `install`, `sync`, and `uninstall` show the plan and leave
the installation and agent profiles unchanged.

---

<a id="01M9T4XFTRW4H06CBY7B5YRXKM"></a>

### Preserve unrelated settings across setup and removal

| Type | Requirement |
| --- | --- |
| ID | REQ-HOOK-SETUP |
| Status | Accepted |
| Enforcement | Behavioral |
| Contributes to | [GOAL-AGENT-CONTROL](product.mara.md#01M9T4WTFT353FVQVT65V76B60) |

Setup preserves unrelated settings and hooks. Repeating a completed setup
with the same binary and inputs changes nothing. Uninstall removes Berth's
registrations and keeps unrelated hooks and settings.
