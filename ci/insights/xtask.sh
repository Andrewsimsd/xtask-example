#!/bin/sh
# Shared entry point for a prebuilt binary or a locked local build.
set -eu
if [ -n "${XTASK_BIN:-}" ]; then
    exec "$XTASK_BIN" "$@"
fi
root=$(CDPATH= cd -P "$(dirname -- "$0")/../.." && pwd -P)
exec cargo run --quiet --locked --offline --manifest-path "$root/xtask/Cargo.toml" -- "$@"
