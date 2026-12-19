#!/usr/bin/env bash
# Runs db_sqlite's self-check through the rustc PROXY (NOT a Rattle build; DESIGN.md section 8):
# the conformance suite on MemBackend and on SqliteBackend, the differential cases between
# them, a concurrency stress test on each, and the migration and recovery checks. The SQLite
# backend is linked against the system library (no headers needed):
# /usr/lib/x86_64-linux-gnu/libsqlite3.so.0. c/cascabel_sqlite.c is bundled into the rlib by
# proxy-build.sh.
#
#   scripts/rustc-check.sh [SCRATCH]     SCRATCH defaults to ${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/db/db_sqlite
#
# Database files go to $CASCABEL_DB_SCRATCH (default SCRATCH/run) and are removed afterwards.
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
scratch=${1:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/db/db_sqlite}
libsqlite=${LIBSQLITE3:-/usr/lib/x86_64-linux-gnu/libsqlite3.so.0}
proxy=$scratch/proxy
mkdir -p "$proxy"
bash "$here/scripts/proxy-build.sh" "$proxy"
rustc --edition 2024 -O --crate-name check -L "$proxy" \
    --extern db_sqlite="$proxy/libdb_sqlite.rlib" \
    -C link-arg="$libsqlite" \
    -o "$proxy/check" "$here/check/src/main.rs"
export CASCABEL_DB_SCRATCH=${CASCABEL_DB_SCRATCH:-$scratch/run}
"$proxy/check"
