# Setup and removal

## Sub-features

Check REQ-SETUP-MENU, REQ-DRY-RUN, and REQ-HOOK-SETUP.

## How to get to it (user POV)

Run `berth install`, `berth sync`, or `berth uninstall`.

## Driving it with the terminal

Start with a fresh probe home and a terminal.

1. Run `mkdir -p "$proof/.t3/userdata/providers/antigravity/demo/config"`.
2. Run `probe sync --dry-run --no-codex`. Check for a pending choice and no installed binary.
3. Run `probe install --no-codex`. Accept the settings, then press Esc at the profile.
   Check exit 130 and the absence of both the settings and the binary.
4. Repeat and accept the link. Inspect `readlink "$proof/.t3/userdata/providers/antigravity/demo/config/hooks.json"`.
5. Run `probe sync --no-codex` again, then `probe uninstall --no-codex`.
   Confirm no repeated choices and that the link remains.
6. Run `cargo test --test install` for the automated terminal and file checks.

## Gotchas

A pipe disables menus. Keep all three streams attached for manual choices.
The automated tests use a pseudo-terminal. Codex trust checks need a real Codex binary.
