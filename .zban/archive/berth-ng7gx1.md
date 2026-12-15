---
title: Harden Berth CLI for agents and prepare 0.1.0
status: done
type: feature
created_at: 2026-12-14T21:07:33Z
closed_at: 2026-12-15T05:44:23Z
---

Address the cli-for-agents evaluation gaps and prepare Berth 0.1.0 for npm latest.

- [x] Add `--suggested-config` and `--agy-profiles=auto` for headless setup.
- [x] Add per-subcommand `--help` with concrete examples and concise usage errors.
- [x] Print `advice` in `doctor --plain` and reject `doctor --dry-run`.
- [x] Bump version to 0.1.0, update README and RELEASE docs, and verify CLI and npm packages.

## Summary of Changes

Added unattended setup options, per-subcommand help with examples, concise usage errors, and plain-text doctor repair advice, and prepared Berth 0.1.0 for npm latest.

- Modeled setup config selection with `ConfigSource` (`Ask`, `Suggested`, `File`) and added `--suggested-config`, which writes suggested hardware settings when no config exists, never overwrites an existing file, and conflicts with `--config FILE` (exit 2). Ruled out overloading `--config=suggested` to avoid ambiguity with relative filenames.
- Added `--agy-profiles=auto` to link missing and broken T3 Antigravity profiles while updating existing profile files in place, and replaced the interactive-sync hint on policy conflicts with flag suggestions. Ruled out per-state policy flags to keep the option surface small.
- Replaced shared help blobs with per-subcommand `--help` pages listing only valid flags and bare examples, rendered through shared `ui::print_help`. Rejected `--dry-run` on `doctor` (exit 2) and replaced full-usage dumps on setup errors with concise error lines plus example invocations.
- Printed `berth: advice:` after each error in `doctor --plain` and removed the plain-only inline instruction branch so plain, terminal, and JSON reports match.
- Bumped `Cargo.toml` and `Cargo.lock` to `0.1.0` and updated `README.md`, `RELEASE.md`, and `.agents/skills/verify-berth/features/`.

Verified with `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test` (185 passed with default SIGHUP), `cargo build --release --locked`, `node npm/pack.mjs`, `node npm/smoke.mjs` (`@convesoft/berth@0.1.0`), disposable `verify-berth` manual CLI probes, `mara schema validate`, `mara project validate`, `mara query view enforcement-map`, and `zban check`. Touched Mara IDs: REQ-CLI-OUTPUT, REQ-SETUP-MENU, REQ-DRY-RUN, REQ-HOOK-SETUP.
