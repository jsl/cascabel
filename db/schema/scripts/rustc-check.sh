#!/usr/bin/env bash
# Runs db_schema's self-check through the rustc PROXY (DESIGN.md section 8). NOT a Rattle build:
# the result says the logic passes its checks when compiled by rustc, nothing about Rattle.
#
# Usage: scripts/rustc-check.sh [SCRATCH]     (default ${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/db/db_schema)
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
scratch=${1:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/db/db_schema}
proxy=$scratch/proxy
"$here/scripts/proxy-build.sh" "$proxy"
rustc --edition 2024 -O --crate-name check -L "$proxy" \
    --extern db_schema="$proxy/libdb_schema.rlib" -o "$proxy/check" "$here/check/src/main.rs"
exec "$proxy/check"
