---
title: Prepare Berth 0.1.0-rc.2 for npm next
status: done
type: task
created_at: 2026-12-14T13:00:39Z
closed_at: 2026-12-14T13:01:17Z
---

Ship keyboard setup and readable reports in the second release candidate.

- [x] Set the package and lockfile version to 0.1.0-rc.2.
- [x] Verify the CLI and the local release packages before opening the PR.

## Summary of Changes

Set Cargo.toml and Cargo.lock to 0.1.0-rc.2. The launcher and both native packages derive their exact version from Cargo. No dependency or channel changes.

Verified on Linux x64 with cargo check, cargo fmt --check, cargo clippy --all-targets -- -D warnings, cargo test -- --show-output (183 passed), cargo build --release --locked, node npm/pack.mjs and node npm/smoke.mjs. The package installed and upgraded in a disposable home. The native copy survived removal of the npm tree. Mara schema, project validation, enforcement-map and zban check passed for REQ-CLI-OUTPUT, REQ-SETUP-MENU, REQ-DRY-RUN and REQ-HOOK-SETUP.

The release workflow verifies both architectures after merge. Use next for this candidate.
