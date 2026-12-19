#!/usr/bin/env bash
# The Rattle route: `rattle build --unproved` of db_runtime's check binary, compiling the
# standard library and the upstream crates from source in one command. No proofs, no verdict.
# RUN 2026-12-18 with build/rattle and build/stage2/rattle (byte-identical output): no errors
# or warnings, and the binary prints `self-check: all passed (92 checks)`. RATTLE_FLAGS=-O3
# also passes. See RATTLE-COMPILE.md.
# Usage: scripts/build-unproved.sh [RATTLE_BINARY] [RATTLE_CHECKOUT] [OUTPUT_DIR]
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
repo=$(cd "$here/.." && pwd)
rattle=${1:-${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/build/rattle}
checkout=${2:-${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/..}
out=${3:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/db/db_runtime/unproved}
lib=$checkout/rattle/library
mkdir -p "$out"
if [ ! -x "$rattle" ]; then
    echo "build-unproved: no Rattle compiler at $rattle" >&2
    exit 2
fi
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
    "db_runtime=$here/src/lib.rs,core,std,db_schema,db_query" \
    "check=$here/check/src/main.rs,core,std,db_runtime"
"$out/check"
