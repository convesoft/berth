# Working on Berth

Read [README.md](README.md) first. It specifies the CLI and hook behavior. Keep it current
when the interface changes. Read [RELEASE.md](RELEASE.md) for packaging and publishing work.

## Issues and contracts

- Search prior work with `zban list --all --search <term>`. Claim or create an issue for
  nontrivial changes. Record the outcome and checks before marking it done. Commit the
  issue with the change.
- Before editing, run `mara query view file-grounding --input path=<path>` with a path
  relative to the checkout root. If empty, try the parent directory and `mara search <term>`.
  Read the matching contracts with `mara get <ID>`.
- Keep [Mara contracts](docs/index.mara.md) in sync with the README. Link new requirements
  to a goal or another accepted basis. Mark the implementation with `@mara implements`,
  tests with `@mara verifies`, and structural checks with `@mara enforces`, followed by the
  item ID. Accept a draft once its checks pass.

## Design

- Keep the launcher and hooks in one fast Rust 2024 binary on stable Rust. The npm launcher
  selects a native binary. Installed agent hooks must work without Node or the npm cache.
- Hook classification is opt-in. Keep project command rules in the Git checkout's
  `.berth.toml` and machine limits in the user configuration. Use the same analysis for
  `berth explain` and the hooks. Keep examples and precedence tests aligned.
- Follow the README's failure behavior. A broken hook must let the agent continue, shared
  commands fail open, and an exclusive measurement must never run unguarded by accident.
  Handle environmental errors without `unwrap` or `expect`. Prefix diagnostics with `berth:`
  on stderr.
- Avoid new dependencies unless needed. Explain additions and check the package license
  notices. Do not copy code from fgate, mr-boxington/mbx or cargo-hauler.

## Shared machines

- Keep edits in this checkout. Leave other repositories, live installations, agent profiles,
  shell settings, mise and Cargo configuration alone unless specifically asked to change them.
  Never print, log or commit credentials.
- Use disk-backed `$TMPDIR` or a private `$HOME/.tmp` with mode 0700. Create scratch space with
  `mktemp -d "$TMPDIR/agent.XXXXXXXX"`. Keep reusable build outputs in `target/`. For Unix
  sockets use a fresh directory under `$XDG_RUNTIME_DIR` and keep paths under 108 bytes.
  Clean up only your own temporary files and processes.
- Isolate tests with per-test `BERTH_CONFIG`, `BERTH_RUNTIME_DIR`, and unique systemd slice
  names. Stop the slices you create. Use disposable homes for installer and agent tests,
  including `CLAUDE_CONFIG_DIR`, `CODEX_HOME`, `GEMINI_HOME` and `T3CODE_HOME`. Check dry runs,
  idempotence, symlinks and preservation of unrelated settings.
- Exercise real locks, commands and scopes with small workloads. Avoid artificial load and
  long benchmarks. If the task calls for building another project, cap it at eight jobs and
  mention it in the report.

## Verification and delivery

- Use [.agents/skills/verify-berth/SKILL.md](.agents/skills/verify-berth/SKILL.md) for CLI and hook checks.
- Run `mara schema validate`, `mara project validate`, and `zban check`. Use
  `mara query view enforcement-map` to review coverage.
- Keep unit tests beside the code and process-level tests in `tests/`. Run `cargo fmt --check`,
  `cargo clippy --all-targets -- -D warnings` and `cargo test`. For packaging changes also run
  `cargo build --release --locked`, `node npm/pack.mjs` and `node npm/smoke.mjs` on Linux.
  Report results, skipped checks and any material assumptions.
- Commit scoped changes with conventional subjects on a feature branch. For PR delivery,
  push the feature branch and open or update a PR against `convesoft/berth`'s `main`.
  Respect requests to keep work local. Never push directly to `main` or rewrite shared
  history. Merge by squash through GitHub after both Linux checks pass and the user
  authorizes the merge. Write the PR title and body as the eventual commit message.
- Publishing needs separate authorization. Use the Release workflow on `main` with the
  protected `release` environment and npm trusted publishing. Dry-run first. Release
  candidates use `next` and stable versions use `latest`. Never publish from a PR.
