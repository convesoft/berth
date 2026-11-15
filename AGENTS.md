# Rules for agents working on berth

`README.md` is the specification of the interface. Read it first.

## Scope

- Do the task in your brief and nothing else. If the brief and `README.md` disagree, or a
  requirement cannot be met, stop and report it instead of choosing silently.
- Keep it small: one Rust binary, no daemon, no abstraction for a need that does not exist yet.
  New dependencies need a reason stated in your report; the current ones are `libc`, `serde`,
  `serde_json` and `toml`.
- `berth` sits in front of every heavy command: it must start fast and must never make a command
  fail that would have worked without it (it fails open; see `README.md`).
- Do not adopt or copy code from `fgate`, `mr-boxington`/`mbx` or `cargo-hauler`.

## This machine is shared

Other agents are building and testing on this machine while you work.

- Change nothing outside this checkout and your temporary directories. Never edit
  `~/.claude/*`, `~/.codex/*`, `~/.cargo/config.toml`, `~/.config/*`, shell profiles or mise
  configuration, and never install `berth` anywhere. Other repositories are read-only.
- Temporary files, test projects and build output go under `$TMPDIR` (`mktemp -d
  "$TMPDIR/berth-XXXX"`) or in this checkout, never under `/tmp`, which is small and RAM-backed.
- Tests never touch the live state. Every test sets `BERTH_CONFIG` and `BERTH_RUNTIME_DIR` to
  paths in its own temporary directory, and a `slice` name of its own (for example
  `berthtest<pid>`) wherever systemd is involved, and stops the slices it created.
- A Unix socket path must stay under 108 bytes: sockets and lock files of tests that need short
  paths go in a fresh directory under `$XDG_RUNTIME_DIR`, removed afterwards.
- Start no artificial load and no long benchmark. Test commands are small (`sleep`, `true`, a
  tiny Cargo or pnpm project). If your task needs a real build of another project, cap it
  (`-j 8`) and say so in your report.
- To test against Claude Code or Codex, use a disposable `CLAUDE_CONFIG_DIR` or `CODEX_HOME`
  under `$TMPDIR`, as your brief describes. Never print, log or commit credentials.

## Code

- Rust 2024, stable toolchain. Errors that the user sees go to stderr and start with `berth:`.
- No `unwrap`/`expect` on anything that depends on the environment (files, locks, systemd,
  parsing); such failures follow the fail-open rule.
- Unit tests sit beside the code; tests that start processes go in `tests/`. A feature is done
  when the real workflow runs: real commands, real locks, real systemd scopes.
- Comments say why, not what. No commented-out code.

## Before you report

- `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings` and `cargo test` pass.
- `README.md` matches what the code does: remove *(planned)* from what now works and correct
  anything you implemented differently, with the reason in your report.
- Commit on your branch with a conventional subject (`feat: ...`, `fix: ...`, `test: ...`).
  Do not push, merge or rebase onto other branches.
- Report: what works and how you verified it (commands and their output), what does not work or
  was not verified, and every decision you took that the brief left open.
