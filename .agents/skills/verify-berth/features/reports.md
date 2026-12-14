# Reports

## Sub-features

Check REQ-CLI-OUTPUT and REQ-EXPLAIN.

## How to get to it (user POV)

Run `berth doctor`, `berth status`, `berth explain`, or `berth --help`.

## Driving it with the terminal

Start in this checkout with an empty probe home.

- Run `probe doctor --no-codex`. Check for missing files and repair advice.
- Compare `probe explain cargo bench` with `probe explain --json cargo bench`.
  Both should report the exclusive rule in this checkout.
- Run `cargo test --test install terminal_output` to compare colored and uncolored reports.
- Run `cargo test --test doctor` and `cargo test --test slots status_` to check exit codes,
  queue order, and JSON with real jobs.

## Gotchas

The fresh home has no installation. Expect doctor to exit 1. Check for an
`error` field before interpreting a queue report as empty.
