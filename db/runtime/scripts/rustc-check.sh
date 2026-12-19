#!/usr/bin/env bash
# NOT a Rattle build. Compiles db_runtime and its upstream crates with rustc (the proxy of
# DESIGN.md section 8), then builds and runs check/src/main.rs, exiting with its status. It
# catches type and logic errors (and races the self-check provokes) and says nothing about
# whether Rattle accepts the code.
# Usage: scripts/rustc-check.sh [SCRATCH]   (default ${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/db/db_runtime)
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
scratch=${1:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/db/db_runtime}
proxy=$scratch/proxy
mkdir -p "$proxy"
bash "$here/scripts/proxy-build.sh" "$proxy"
rustc --edition 2024 --crate-name check -L "$proxy" \
    --extern db_runtime="$proxy/libdb_runtime.rlib" \
    -o "$proxy/check" "$here/check/src/main.rs"
"$proxy/check"
