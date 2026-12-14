---
title: Diagnose the x64 runner's systemd user manager failure
status: done
type: task
created_at: 2026-12-14T12:11:41Z
closed_at: 2026-12-14T12:14:37Z
---

Both x64 attempts on edbd0b0 failed to restart user@1001.service before
Cargo tests started. ARM64 passed. Keep the CPU and memory controller
checks and run the real scope tests on both architectures.

## Summary of Changes

The x64 journal on c344d8d showed an active manager. The restart stopped
it, then the new process exited with 219/CGROUP. Rerunning the workflow
had already failed at the same step.

CI now reexecutes a running user manager to refresh controller discovery.
It starts the service only if inactive. Both paths still require CPU and
memory delegation and run the existing systemd tests.

Actionlint with ShellCheck passed. A shell test with substitute commands
confirmed that the active and inactive paths select the intended operation
and propagate failures. Formatting, Clippy, and all 176 Rust tests passed
locally. GitHub Actions verifies the runner setup on both architectures.

No Berth contracts changed. REQ-SCOPE-FAILURE covers the command launcher.
