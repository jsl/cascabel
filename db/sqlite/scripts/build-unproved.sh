#!/usr/bin/env bash
# The Rattle route for the parts that need no C: `rattle build --unproved` of the crate and its
# upstreams from source in one command, as $CASCABEL_ROOT/build.sh does. No proofs, no
# verdict.
# RUN 2026-12-18 and again 2026-12-19 with build/rattle: the binary prints
# `self-check: all passed (6811 checks)`. See RATTLE-COMPILE.md.
# This builds the crate WITHOUT `feature = "sqlite"`: MemBackend, the conformance suite and a
# MemBackend-only self-check. `rattle build` cannot link the SQLite backend, since a program
# that calls foreign code needs an `--image` and `build` takes none ("only `link` and `verdict`
# take an `--image`"); use scripts/build-ffi.sh for that.
# Usage: scripts/build-unproved.sh [RATTLE_BINARY] [RATTLE_CHECKOUT] [OUTPUT_DIR]
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
repo=$(cd "$here/.." && pwd)
rattle=${1:-${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/build/rattle}
checkout=${2:-${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/..}
out=${3:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/db/db_sqlite/unproved}
lib=$checkout/rattle/library
[ -x "$rattle" ] || { echo "build-unproved: no Rattle compiler at $rattle" >&2; exit 2; }
mkdir -p "$out"
cd "$out"
"$rattle" build --unproved ${RATTLE_FLAGS:-} --crate-name check --output "$out/check" \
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
    "db_sqlite=$here/src/lib.rs,core,std,db_schema,db_query" \
    "check=$here/check/src/main.rs,core,std,db_sqlite"
"$out/check"
