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
registrations and keeps unrelated hooks and settings. Setup can replace an
installed Berth while it runs a command, without disturbing that command.

---

<a id="01M9T98PSJ2Z7T9ZRFJN21WS3N"></a>

### Keep terminal reports readable and automation predictable

| Type | Requirement |
| --- | --- |
| ID | REQ-CLI-OUTPUT |
| Status | Accepted |
| Enforcement | Behavioral |
| Contributes to | [GOAL-AGENT-CONTROL](product.mara.md#01M9T4WTFT353FVQVT65V76B60) |

On a terminal, Berth groups help and reports and uses the terminal palette.
A nonempty `NO_COLOR` disables color. Piped output and `--plain` use plain text.
Each subcommand provides its own `--help` with valid flags and concrete examples.
`doctor`, `status`, and `explain` also accept `--json`. They report the same
findings, repair advice, and exit status in each format. Usage errors fail fast
with an example invocation. Hooks and launched commands keep their existing
streams and arguments.

---

<a id="01M9T98PSY7XPR3QGV96T87ZQS"></a>

### Choose setup actions with the keyboard

| Type | Requirement |
| --- | --- |
| ID | REQ-SETUP-MENU |
| Status | Accepted |
| Enforcement | Behavioral |
| Contributes to | [GOAL-AGENT-CONTROL](product.mara.md#01M9T4WTFT353FVQVT65V76B60) |

In an interactive terminal, `install` and `sync` offer arrow keys and Enter
for hardware settings and profile choices. Linking shares all hooks in both
directions. Existing files and broken links default to Skip. Esc or Ctrl+C
at a prompt cancels the plan before any installation changes. Dry runs,
`--plain`, and unattended setup never prompt. Unattended setup accepts
`--suggested-config` to write suggested hardware settings when no configuration
exists and `--agy-profiles=auto` to link missing or broken profiles while
updating existing profile files in place.
