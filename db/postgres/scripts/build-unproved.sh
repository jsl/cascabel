#!/usr/bin/env bash
# Builds db_postgres_wire (plain Rattle), db_postgres (the Rust-dialect shell), the self-check
# `pg_check` and the USAGE example `pg_example` with the real compiler, unproved
# (`rattle build --unproved`). Rattle checks types and linearity and skips contract proofs.
# These crates get run-time bounds and overflow checks by default. No foreign code is needed.
#
#   db/postgres/scripts/build-unproved.sh [OUT]      (default ${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/db/db_postgres)
#
# RATTLE          the compiler (default ${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/build/rattle)
# RATTLE_LIBRARY  the library folder (default ${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/library)
# ONLY            build only this binary (pg_check, pg_example, or pg_pool_example)
# PG_DIR          the db/postgres folder to build from (default: this script's)
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
root=$(cd "$here/../.." && pwd)
# PG_DIR: build the db/postgres sources from another folder (scripts/planted.sh uses a copy).
here=${PG_DIR:-$here}
RATTLE=${RATTLE:-${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/build/rattle}
lib=${RATTLE_LIBRARY:-${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/library}
out=${1:-${OUT:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/db/db_postgres}}
case "$out" in /tmp/*) echo "build-unproved: refusing a build under /tmp (RAM-backed)" >&2; exit 2 ;; esac
[ -x "$RATTLE" ] || { echo "build-unproved: no Rattle compiler at $RATTLE" >&2; exit 2; }
mkdir -p "$out"

std=(core="$lib/core/src/lib.rt" os="$lib/os/src/lib.rt,core" access="$lib/access/src/lib.rt,core,os"
     heap="$lib/heap/src/lib.rt,core,access,os" global="$lib/global/src/lib.rt,core"
     alloc="$lib/alloc/src/lib.rt,core,global" std="$lib/std/src/lib.rt,core,access,alloc,global,heap,os")
crates=(cascabel_crypto="$root/crypto/src/lib.rt,core,std"
        db_schema="$root/db/schema/src/lib.rt,core,std"
        db_query="$root/db/query/src/lib.rt,core,std,db_schema"
        db_sqlite="$root/db/sqlite/src/lib.rs,core,std,db_schema,db_query"
        db_runtime="$root/db/runtime/src/lib.rs,core,std,db_schema,db_query"
        db_postgres_wire="$here/src/lib.rt,core,std,db_schema,db_query,cascabel_crypto"
        db_postgres="$here/shell/src/lib.rs,core,std,db_schema,db_query,cascabel_crypto,db_postgres_wire")

build() {   # NAME ROOT DEPS
    local name=$1 rootfile=$2 deps=$3
    "$RATTLE" build --unproved ${RATTLE_FLAGS:-} --crate-name "$name" --output "$out/$name" \
        --library-crates core,os,access,heap,global,alloc,std "${std[@]}" "${crates[@]}" "$name=$rootfile,$deps"
}

only=${ONLY:-all}
if [ "$only" = all ] || [ "$only" = pg_check ]; then
    build pg_check "$here/tests/self_check.rs" core,std,db_schema,db_query,db_sqlite,db_runtime,cascabel_crypto,db_postgres_wire,db_postgres
    echo "built $out/pg_check"
fi
if [ "$only" = all ] || [ "$only" = pg_example ]; then
    build pg_example "$here/examples/minimal.rs" core,std,db_schema,db_query,db_runtime,db_postgres
    echo "built $out/pg_example"
fi
if [ "$only" = all ] || [ "$only" = pg_pool_example ]; then
    build pg_pool_example "$here/examples/pool.rs" core,std,db_schema,db_query,db_postgres
    echo "built $out/pg_pool_example"
fi
