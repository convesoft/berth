---
title: Diagnose the x64 runner's systemd user manager failure
status: in-progress
type: task
created_at: 2026-12-14T12:11:41Z
---

Both x64 attempts on edbd0b0 failed to restart user@1001.service before
Cargo tests started. ARM64 passed. Keep the CPU and memory controller
checks and run the real scope tests on both architectures.
