#!/usr/bin/env bash
# The Rattle route for integration/src/main.rs: `rattle build --unproved` of db_runtime over
# db_sqlite's MemBackend (no C, the `sqlite` feature/FFI is off), with std and every upstream crate
# compiled from source in one command, then runs it. No proofs, no verdict.
# RUN 2026-12-18 with build/rattle against the db_sqlite source as it stood then:
# `integration: all passed (13 checks)`. See RATTLE-COMPILE.md.
# Usage: scripts/integration-unproved.sh [RATTLE_BINARY] [RATTLE_CHECKOUT] [OUTPUT_DIR]
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
repo=$(cd "$here/.." && pwd)
rattle=${1:-${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/build/rattle}
checkout=${2:-${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/..}
out=${3:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/db/db_runtime/integration-unproved}
lib=$checkout/rattle/library
mkdir -p "$out"
if [ ! -x "$rattle" ]; then
    echo "integration-unproved: no Rattle compiler at $rattle" >&2
    exit 2
fi
cd "$out"
"$rattle" build --unproved ${RATTLE_FLAGS:-} --crate-name integration --output "$out/integration" \
    --library-crates core,os,access,global,alloc,heap,std \
    "core=$lib/core/src/lib.rt" \
    "os=$lib/os/src/lib.rt,core" \
    "access=$lib/access/src/lib.rt,core,os" \
    "global=$lib/global/src/lib.rt,core" \
    "alloc=$lib/alloc/src/lib.rt,core,global" \
    "heap=$lib/heap/src/lib.rt,core,access,os" \
    "std=$lib/std/src/lib.rt,core,access,alloc,global,heap,os" \
    "db_schema=$repo/schema/src/lib.rt,core,std" \
    "db_query=$repo/query/src/lib.rt,core,std,db_schema" \
    "db_sqlite=$repo/sqlite/src/lib.rs,core,std,db_schema,db_query" \
    "db_runtime=$here/src/lib.rs,core,std,db_schema,db_query" \
    "integration=$here/integration/src/main.rs,core,std,db_schema,db_query,db_sqlite,db_runtime"
"$out/integration"
