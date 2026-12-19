#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."
export OUT=${OUT:-$PWD/build}/supervision
./build.sh hello > /dev/null
args=()
for d in core os access heap global alloc std; do args+=("$d=$OUT/crates/$d.rti"); done
"$(cat "$OUT/rattle.path")" build --unproved --crate-name worker_test --library-crates core,os,access,global,alloc,heap,std \
  --output "$OUT/worker" "${args[@]}" cascabel_worker=runtime/supervision/src/lib.rs,core,std \
  worker_test=runtime/supervision/tests/worker.rs,core,std,cascabel_worker
python3 -B runtime/supervision/test_supervision.py
