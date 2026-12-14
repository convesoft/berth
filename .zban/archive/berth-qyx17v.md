---
title: Add keyboard setup and terminal reports with plain and JSON output
status: done
type: feature
created_at: 2026-12-14T12:43:02Z
closed_at: 2026-12-14T12:56:09Z
---

Use terminal palette colors and arrow keys for setup. Keep hooks and launched commands transparent.

- [x] Add setup choices and cancellation before writes.
- [x] Format reports and help, with plain output for pipes and JSON for agents.
- [x] Document and verify terminal, hook, and unattended behavior.

## Summary of Changes

Install and sync use inline arrow keys, Enter, and cancellation before writes. The terminal palette and NO_COLOR control help and reports. The three inspection commands also support JSON. Plain setup with explicit policies remains unattended. The launcher and agent adapters bypass presentation.

Kept the current dependencies. A trial in a narrow terminal exposed repeated paths and long check details. Shorter terminal summaries keep the full diffs available with --dry-run. External SIGINT and SIGTERM could leave echo disabled. The prompt now restores terminal and signal settings on cancellation.

Verified with cargo build --locked, cargo fmt --check, cargo clippy --all-targets -- -D warnings and cargo test -- --show-output (183 passed). Used a temporary sccache for the cache checks. Verified terminal restoration, profile defaults and link repair in real pseudo-terminals. Repeated setup and removal in disposable homes. Compared rewrite and pass events with the previous binary for Claude Code, Codex and Antigravity. Stdout and stderr matched byte for byte. Plain status and a mixed-command explanation matched too.

Mara schema and project validation, enforcement-map and zban check passed. Covered REQ-CLI-OUTPUT, REQ-SETUP-MENU, REQ-EXPLAIN, REQ-HOOK-FAILURE, REQ-HOOK-SETUP, REQ-DRY-RUN and REQ-COMMAND.
