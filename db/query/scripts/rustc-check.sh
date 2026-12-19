#!/usr/bin/env bash
# Runs db_query's self-check through the rustc PROXY (NOT a Rattle build; DESIGN.md section 8).
#
#   scripts/rustc-check.sh [SCRATCH]      SCRATCH defaults to ${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/db/db_query
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
scratch=${1:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/db/db_query}
proxy=$scratch/proxy
"$here/scripts/proxy-build.sh" "$proxy"
rustc --edition 2024 --crate-name check -L "$proxy" \
    --extern db_schema="$proxy/libdb_schema.rlib" --extern db_query="$proxy/libdb_query.rlib" \
    -o "$proxy/check" "$here/check/src/main.rs"
"$proxy/check"
