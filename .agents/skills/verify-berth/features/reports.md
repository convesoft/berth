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
- Run `probe <command> --help` for `install`, `sync`, `uninstall`, `doctor`, `status`, and
  `explain`. Each page must list that command's flags and at least one concrete example.
- Run `probe doctor --plain --no-codex` and `probe doctor --json --no-codex`. Each error in
  the plain output must be followed by its repair advice line, and the lines must match the
  `advice` fields in the JSON.
- Run `probe doctor --dry-run`. Check exit 2, the `--dry-run is not used with doctor` error,
  and an example on stderr.
- Run `cargo test --test install terminal_output` to compare colored and uncolored reports.
- Run `cargo test --test doctor` and `cargo test --test slots status_` to check exit codes,
  queue order, and JSON with real jobs.

## Gotchas

The fresh home has no installation. Expect doctor to exit 1. Check for an
`error` field before interpreting a queue report as empty.
