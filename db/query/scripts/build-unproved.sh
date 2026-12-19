#!/usr/bin/env bash
# Builds and runs db_query's self-check with `rattle build --unproved` (no Bazel, no proofs, no
# verdict). The standard library is compiled from source in the same command.
# RUN 2026-12-18 with build/rattle and build/stage2/rattle: no errors or warnings, and the binary
# prints `self-check: all passed (240 checks)`. See RATTLE-COMPILE.md.
# Usage: scripts/build-unproved.sh [RATTLE_BINARY] [RATTLE_CHECKOUT] [OUTPUT_DIR]
# Nothing is written outside OUTPUT_DIR.
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
rattle=${1:-${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/build/rattle}
checkout=${2:-${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/..}
out=${3:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/db/db_query/unproved}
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
    "db_schema=$here/../schema/src/lib.rt,core,std" \
    "db_query=$here/src/lib.rt,core,std,db_schema" \
    "check=$here/check/src/main.rs,core,std,db_schema,db_query"
"$out/check"
