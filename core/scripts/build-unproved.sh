#!/usr/bin/env bash
# Builds cascabel_core and its self-check (check/main.rs) with real Rattle,
# `rattle build --unproved` (no Bazel, no proofs, no verdict), then runs it.
# The standard library is compiled from source in the same command.
# Usage: scripts/build-unproved.sh [RATTLE_BINARY] [RATTLE_CHECKOUT] [OUTPUT_DIR]
# Extra build flags (e.g. -O3, "--threads 8") go in RATTLE_FLAGS.
# Nothing is written outside OUTPUT_DIR.
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
default=${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/build/rattle
[ -x "$default" ] || default=${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/build/stage2/rattle
rattle=${1:-$default}
checkout=${2:-${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/..}
out=${3:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/compile/core}
lib=$checkout/rattle/library
mkdir -p "$out"
cd "$out"
"$rattle" build --unproved ${RATTLE_FLAGS:-} --crate-name core_check --output "$out/core_check" \
    --library-crates core,os,access,global,alloc,heap,std \
    "core=$lib/core/src/lib.rt" \
    "os=$lib/os/src/lib.rt,core" \
    "access=$lib/access/src/lib.rt,core,os" \
    "global=$lib/global/src/lib.rt,core" \
    "alloc=$lib/alloc/src/lib.rt,core,global" \
    "heap=$lib/heap/src/lib.rt,core,access,os" \
    "std=$lib/std/src/lib.rt,core,access,alloc,global,heap,os" \
    "cascabel_core=$here/src/lib.rt,core,std" \
    "core_check=$here/check/main.rs,core,std,cascabel_core"
"$out/core_check"
