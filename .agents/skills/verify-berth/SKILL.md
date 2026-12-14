---
name: verify-berth
description: Drive the Berth CLI in a disposable terminal and verify setup, reports, and agent protocols.
---

# Verify Berth

## Launch

Run `cargo build --locked` in the checkout. Use a writable, disk-backed
`TMPDIR`. If needed, run `mkdir -p -m 700 "$HOME/.tmp" && export TMPDIR="$HOME/.tmp"`
on disk. In a fresh Bash subshell, prepare a home for manual probes.

```bash
proof=$(mktemp -d "$TMPDIR/agent.XXXXXXXX") || exit 1
bin="$PWD/target/debug/berth"
probe() {
    env HOME="$proof" XDG_CONFIG_HOME="$proof/.config" \
        CLAUDE_CONFIG_DIR="$proof/.claude" CODEX_HOME="$proof/.codex" \
        GEMINI_HOME="$proof/.gemini" T3CODE_HOME="$proof/.t3" \
        BERTH_CONFIG="$proof/.config/berth/config.toml" BERTH_RUNTIME_DIR="$proof/run" \
        PATH="$proof/.local/bin:$PATH" "$bin" "$@"
}
```

## Doctor

Check `probe --version` against Cargo.toml. Run `probe status --json`.
A fresh runtime should have empty `running` and `queue` arrays. No daemon is needed.

## Drive

Use the [feature map](features/README.md). The Rust process tests create their
own isolated fixtures. Run Cargo outside the probe home. Each terminal test
launches a new process and waits for its prompt before sending keys.

## Evidence

Record commands, stdout, stderr, exit codes, and observed file changes.
Keep scratch logs under `$proof`. Compare files or links before and after a dry
run or cancellation. Include the relevant output in the verification report
before cleanup. Never include credentials.

## Cleanup

Tests clean up their own fixtures. After manual probes, remove only the directory
you created with `rm -rf -- "${proof:?}"`. Exit the subshell. Keep the report and
normal Cargo build outputs.
