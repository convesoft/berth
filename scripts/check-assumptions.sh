#!/bin/sh
# Structural checks: Mara contracts and zban issues. Runs all of them before failing.
set -u
CDPATH='' cd -- "$(dirname -- "$0")/.." || exit 1
status=0
mara schema validate || status=1
mara project validate || status=1
zban check || status=1
exit "$status"
