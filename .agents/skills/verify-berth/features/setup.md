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

## Driving it headless

Use a fresh probe home with no machine config and no terminal.

1. Run `probe install --plain --no-codex --suggested-config --dry-run`. Check that the plan
   shows a new `config.toml` and that no file appears in the probe home.
2. Run the same command without `--dry-run`. Check that `config.toml` exists and holds the
   suggested limits. Run it again and check that nothing changes.
3. Edit `config.toml`, rerun with `--suggested-config`, and check that the edit survives.
4. Run `probe install --plain --suggested-config --config some.toml`. Check exit 2 and an
   example invocation on stderr.
5. Build three T3 profiles under `$proof/.t3/userdata/providers/antigravity/`. Give `missing`
   no `hooks.json`, `separate` a regular `hooks.json` without the `berth` hook, and `broken`
   a symlink to a nonexistent file.
6. Run `probe sync --plain --no-codex --agy-profiles=auto`. Check that `missing` and `broken`
   link to the main `hooks.json`, that `separate` is still a regular file with the `berth`
   hook added, and that the exit status is 0.
7. Run the command again and check that it changes nothing.

## Gotchas

A pipe disables menus. Keep all three streams attached for manual choices.
The automated tests use a pseudo-terminal. Codex trust checks need a real Codex binary.
