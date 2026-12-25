#!/bin/sh
# Build the release binary, pack the npm packages and smoke-test an offline install.
set -eu
CDPATH='' cd -- "$(dirname -- "$0")/.."
cargo build --release --locked
node npm/pack.mjs
node npm/smoke.mjs
