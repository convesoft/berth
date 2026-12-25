#!/bin/sh
# Static checks: formatting and lints.
set -eu
CDPATH='' cd -- "$(dirname -- "$0")/.."
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
