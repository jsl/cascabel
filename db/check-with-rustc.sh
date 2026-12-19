#!/usr/bin/env bash
# Whole-workspace check through the rustc PROXY. NOT a Rattle build: contracts, ghost fields
# and Rattle-only attributes are stripped (scripts/proxy_strip.py in each crate) and the
# result is compiled with rustc. It catches type and logic errors only; it says nothing about
# Rattle's own rules or about proofs (DESIGN.md section 8).
#
#   ./check-with-rustc.sh [SCRATCH]          SCRATCH defaults to ${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/db/workspace
#
# Steps, each of which must pass:
#   1. proxy-build db_schema, db_query, db_sqlite, db_runtime once each, in dependency order;
#   2. build and run each crate's self-check binary;
#   3. build and run runtime/integration (db_runtime over db_sqlite::MemBackend);
#   4. build and run examples/notes against the in-memory backend and real SQLite;
#   5. unless NO_ANTT=1: type-check the schema and query spec files with antt.
# LIBSQLITE3 overrides the SQLite shared library (default: the system libsqlite3.so.0).
# ANTT overrides the antt binary. Never writes under /tmp or inside the Rattle checkout.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
scratch=${1:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/db/workspace}
libsqlite=${LIBSQLITE3:-/usr/lib/x86_64-linux-gnu/libsqlite3.so.0}
antt=${ANTT:-${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/build/cargo/release/antt}
out=$scratch/proxy
mkdir -p "$out" "$scratch/run"
out=$(cd "$out" && pwd)
export CASCABEL_DB_SCRATCH=$scratch/run

step() { printf '\n== %s\n' "$*"; }
externs() { for c in "$@"; do printf -- '--extern %s=%s/lib%s.rlib ' "$c" "$out" "$c"; done; }

step "proxy build (rustc $(rustc --version | cut -d' ' -f2))"
bash "$here/schema/scripts/proxy-build.sh" "$out"
CASCABEL_DB_PREBUILT_UPSTREAM=1 bash "$here/query/scripts/proxy-build.sh" "$out"
CASCABEL_DB_PREBUILT_UPSTREAM=1 bash "$here/sqlite/scripts/proxy-build.sh" "$out"
CASCABEL_DB_PREBUILT_UPSTREAM=1 bash "$here/runtime/scripts/proxy-build.sh" "$out"
ls "$out"/*.rlib

run_check() {   # crate dir, crate name, extra rustc args...
    local dir=$1 name=$2; shift 2
    step "self-check $name"
    # shellcheck disable=SC2046
    rustc --edition 2024 -O --crate-name check -L "$out" $(externs "$name") "$@" \
        -o "$out/check-$name" "$here/$dir/check/src/main.rs"
    "$out/check-$name"
}
run_check schema db_schema
run_check query db_query
run_check sqlite db_sqlite -C link-arg="$libsqlite"
run_check runtime db_runtime

step "integration: db_runtime over db_sqlite::MemBackend"
# shellcheck disable=SC2046
rustc --edition 2024 -O --crate-name integration -L "$out" $(externs db_schema db_query db_sqlite db_runtime) \
    -C link-arg="$libsqlite" -o "$out/integration" "$here/runtime/integration/src/main.rs"
"$out/integration"

step "example: examples/notes (in-memory backend and SQLite)"
# shellcheck disable=SC2046
rustc --edition 2024 -O --crate-name notes -L "$out" $(externs db_schema db_query db_sqlite db_runtime) \
    -C link-arg="$libsqlite" -o "$out/notes" "$here/examples/notes/src/main.rs"
"$out/notes" both "$scratch/run"

if [ "${NO_ANTT:-0}" != "1" ]; then
    if [ -x "$antt" ]; then
        step "antt: schema specs"
        bash "$here/schema/scripts/check-specs.sh" "$antt" "${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/.." "$scratch/antt-schema" 2>&1 | tail -3
        step "antt: query specs"
        bash "$here/query/scripts/check-specs.sh" "$antt" "${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/.." "$scratch/antt-query" 2>&1 | tail -3
    else
        step "antt: SKIPPED (no $antt)"
    fi
fi

printf '\ncheck-with-rustc: all steps passed (rustc proxy; not a Rattle build)\n'
