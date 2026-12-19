#!/usr/bin/env bash
# OPTIONAL, not part of rustc-check.sh. NOT a Rattle build: rustc proxy. Builds db_sqlite with
# its own proxy-build.sh (which builds db_schema and db_query), then db_runtime, then
# integration/src/main.rs, and runs it: db_runtime over db_sqlite::MemBackend with the worked
# example. Skips (exit 0) when db_sqlite has no proxy-build.sh yet.
# Usage: scripts/integration-mem.sh [SCRATCH]   (default ${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/db/db_runtime)
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
scratch=${1:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/db/db_runtime}
sqlite_build=$here/../sqlite/scripts/proxy-build.sh
if [ ! -f "$sqlite_build" ]; then
    echo "integration: SKIPPED (no $sqlite_build yet)"
    exit 0
fi
out=$scratch/integration
mkdir -p "$out"
out=$(cd "$out" && pwd)
bash "$sqlite_build" "$out"
CASCABEL_DB_PREBUILT_UPSTREAM=1 bash "$here/scripts/proxy-build.sh" "$out"
rustc --edition 2024 --crate-name integration -L "$out" \
    --extern db_schema="$out/libdb_schema.rlib" --extern db_query="$out/libdb_query.rlib" \
    --extern db_sqlite="$out/libdb_sqlite.rlib" --extern db_runtime="$out/libdb_runtime.rlib" \
    -C link-arg=/usr/lib/x86_64-linux-gnu/libsqlite3.so.0 \
    -o "$out/integration" "$here/integration/src/main.rs"
"$out/integration"
