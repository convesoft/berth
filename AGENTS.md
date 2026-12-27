# Working on Berth

Read [README.md](README.md) first. It specifies the CLI and hook behavior. Keep it current
when the interface changes. Read [RELEASE.md](RELEASE.md) for packaging and publishing work.

## Commands

[dev.toml](dev.toml) declares these commands and [`dev`](https://github.com/convesoft/dev) runs
them. Add or change one with `/set-up-project-commands`. On a machine without `dev`, run a task's
`run` commands from `dev.toml` in the checkout root. Durations are on a 32-thread machine after
one source file changed.

| Command | Tools and environment | Duration | Tests run | Report format and path if any |
| --- | --- | --- | --- | --- |
| `dev build` | cargo: the debug build. | Under 1 s | None | None |
| `dev test` | cargo-nextest, a systemd user manager, sccache, Codex and T3 Code's agent slice. Filter out what you lack, as below. | 6 s | 201 | JUnit in `target/nextest/default/junit.xml` |
| `dev check` | rustfmt and Clippy: formatting and lints. | 1 s | None | None |
| `dev check --variant assumptions` | `mara` with the cached Rust grammar, and `zban`. | Under 1 s | None | None |
| `dev verify npm` | Node 24 or later and npm on Linux x64 or arm64: release build, packages and an offline install. | 4 s | A smoke test | None |
| `dev checks` | All of the above for `dev check`, its `assumptions` variant and `dev test`. It runs all three even if one fails. | 7 s | 201 | As for `dev test` |

- A test whose prerequisite is missing fails and names it. Such tests live in modules called
  `needs_sccache`, `needs_codex`, `needs_user_bus`, `needs_t3code_slice` and `needs_non_root`.
  Never return early from a test instead.
- To run the suite without a prerequisite, leave out its module. Filtered tests are missing from
  the report, so `tests-passed` does not pass for a contract that needs them. Name the modules
  you left out when you report results.

```sh
dev test -- -E 'not test(/needs_(sccache|codex)/)'
cargo test --locked -- --skip needs_sccache --skip needs_codex
```

- To run one file of `tests/`, name it without its path or extension, as in
  `dev test -- --test slots`. A path matches no test.
- Without a systemd user manager, leave out `needs_user_bus`, `needs_t3code_slice` and
  `needs_sccache`, which all use it.
- CI installs a pinned sccache and leaves out only `needs_codex`.
- CI calls the scripts and Cargo directly, without `dev`. It runs `scripts/check-assumptions.sh`
  in the x64 job. To update its tools, change `MARA_VERSION` and `ZBAN_VERSION` in
  [ci.yml](.github/workflows/ci.yml). After a Mara update, run `mara code update rust` with that
  version.
- To gate contracts on the report, run `dev test` on a clean commit and then these commands.
  Repeat `--id` for more contracts.

```sh
cargo metadata --format-version 1 --no-deps > target/metadata.json
mara results read target/nextest/default/junit.xml --reporter nextest \
  --cargo-metadata target/metadata.json --candidate "$(git rev-parse HEAD)" \
  --output target/cases.json
mara query gate tests-passed --id REQ-QUEUE-ORDER --input test_case=@target/cases.json \
  --input candidate="$(git rev-parse HEAD)" --complete test_case
```

## Issues and contracts

- Search prior work with `zban list --all --search <term>`. Claim or create an issue for
  nontrivial changes. Before marking it done, record the proof command, its verdict and the
  approaches you ruled out. File deferred work with `--discovered-from`. Commit the issue
  with the change.
- Before editing, run `mara query view file-grounding --input path=<path>` with a path
  relative to the checkout root. If empty, try the parent directory and `mara search <term>`.
  Read the matching contracts with `mara get <ID>`.
- Keep [Mara contracts](docs/index.mara.md) in sync with the README. Link new requirements
  to a goal or another accepted basis. Mark the implementation with `@mara implements`,
  tests with `@mara verifies`, and structural checks with `@mara enforces`, followed by the
  item ID. Accept a draft once its checks pass.
- Write a new or changed goal, requirement or decision before its production code. Never
  strip `@mara` comments. To waive a check, record an accepted risk with
  `Kind: verification-gap` and an accepted decision that accepts it.
- Ground a known contract with `mara query view grounding --id <ID>`. Use the Mara and zban
  MCP tools if loaded, otherwise the CLI.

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
- For changed paths, `mara query view affected-tests --input path=<path>` lists the files that
  test their contracts. Also run `dev verify npm` for `npm/`, `Cargo.toml` and `Cargo.lock`.
- For changes to the queue in `src/slots.rs` or to file writes in `src/install/`, show that a
  test fails without the changed guard. A passing suite alone does not prove either.
- Run `dev check --variant assumptions`. Use `mara query view enforcement-map` to review
  coverage. On a new machine, first cache the pinned Rust grammar with `mara code add rust`.
- Keep unit tests beside the code and process-level tests in `tests/`. Run `dev checks`.
  Report results, skipped checks and any material assumptions.
- Commit scoped changes with conventional subjects on a feature branch. By default, push the
  feature branch and open or update a PR against `convesoft/berth`'s `main`, without asking.
  Respect requests to keep work local. Never push directly to `main` or rewrite shared
  history. Write the PR title and body as the eventual commit message.
- Review: every pushed head gets an independent review. Exempt: changes to `.zban/` only.
  Sensitive paths, where any change gets `thermo-nuclear-review`: `.github/workflows/`,
  `npm/`, `src/hook/`, `src/install/`, `src/slots.rs` and `src/launch.rs`.
- When the review clears the change, enable squash auto-merge without asking. GitHub merges
  once both Linux checks pass. Disable auto-merge before you push an edit, and when a check
  fails or the branch conflicts. Follow each PR through merge.
- Publishing needs separate authorization. Use the Release workflow on `main` with the
  protected `release` environment and npm trusted publishing. Dry-run first. Release
  candidates use `next` and stable versions use `latest`. Never publish from a PR.

## Delegation

Defaults for the children that this project's threads start, under the names
`orchestrator_capabilities` lists. A model or reasoning level named in the request overrides
them. Keep three different models in the reviewer, second opinion and fallback rows, and
different vendors in the first two.

| Child | Provider and model | Reasoning level |
| --- | --- | --- |
| Worker | Claude `claude-opus-5-6` | `medium` |
| Reviewer | Codex `gpt-6.3-astra` | `high` |
| Explorer (read-only) | Claude `claude-sonnet-5-6` | `low` |
| Second opinion or judge | Antigravity `gemini-4-neon` | `high` |
| Fallback | Claude `claude-fable-5-2` | `medium` |
