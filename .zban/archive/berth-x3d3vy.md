---
title: Run the Mara and zban checks in CI
status: done
type: task
related:
  - berth-tfsmgp
  - berth-s527s8
created_at: 2026-12-25T17:42:40Z
closed_at: 2026-12-25T17:43:31Z
---

`scripts/check-assumptions.sh` runs only when a contributor remembers it. CI never runs Mara
or zban, so a pull request can break a contract link or an issue and still merge.

- [x] Run the script in the x64 job of `Checks`, before the tests, with pinned tools
- [x] Show that an unknown marker ID, a lost check and a malformed issue each fail

## Summary of Changes

The x64 job of `Checks` installs Mara 0.4.1-rc.3 and zban 1.0.0 from npm into `RUNNER_TEMP`, runs
`mara code add rust` and then `scripts/check-assumptions.sh`, before Clippy and the tests. The
steps are part of `Checks (ubuntu-22.04)`, which the ruleset requires. Mara needs Node 26.1, so
these steps use Node 26 and the package steps keep Node 24.

`mara code add rust` downloads the grammar and test query and checks them against the BLAKE3 pins
in `.mara/config.toml`. `git diff --exit-code` fails the step if it changes a tracked file.

Proof: the step's `run` text, extracted from `ci.yml`, in scratch clones with an empty `HOME`:

- Unchanged: exit 0 in 3 s, and the checkout stays clean.
- `@mara verifies REQ-NOPE` added in `tests/hook.rs`: exit 1, `unresolved-marker`.
- The only `@mara verifies REQ-EXPLAIN` removed: exit 1, `requirement-enforced`.
- `status: bogus` in an issue: exit 1, `invalid_value`.
- Another checksum for the test query: exit 1, `checksum-mismatch`. For the grammar: exit 1,
  `unknown-grammar`, because the pin must also match Mara's catalog.

Not run: the workflow on GitHub, because the branch was not pushed.

Ruled out: a separate job that `Checks` needs, because GitHub skips `Checks` when it fails and a
skipped required job counts as passed. Running on arm64 too, because the result does not depend
on the architecture.
