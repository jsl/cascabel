#!/usr/bin/env bash
# Build and run the neutral import demonstration: the adapter as crate `unicode_core` (deps:
# Rattle core and std only) and demo/neutral.rs against it, then compare its output on
# demo/sample.txt with CPython (demo/expect.py).
#
#   bash unicode/demo/build.sh GENERATED_DIR      (the output of unicode/generate.py)
#
# RATTLE / RATTLE_CHECKOUT as for unicode/check-with-rattle.sh.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
gen=$(cd "${1:?generated directory}" && pwd)
lib=${RATTLE_LIBRARY:-"${RATTLE_CHECKOUT:?}/library"}
compiler=${RATTLE:-"${RATTLE_CHECKOUT:?}/build/rattle"}
"$compiler" build --unproved --crate-name neutral_demo --output "$gen/neutral_demo" \
    --library-crates core,os,access,heap,global,alloc,std \
    core="$lib/core/src/lib.rt" os="$lib/os/src/lib.rt,core" access="$lib/access/src/lib.rt,core,os" \
    heap="$lib/heap/src/lib.rt,core,access,os" global="$lib/global/src/lib.rt,core" \
    alloc="$lib/alloc/src/lib.rt,core,global" std="$lib/std/src/lib.rt,core,access,alloc,global,heap,os" \
    "unicode_core=$gen/lib.rs,core,std" "neutral_demo=$here/neutral.rs,core,std,unicode_core"
"$gen/neutral_demo" < "$here/sample.txt" > "$gen/neutral_demo.out"
python3 -I "$here/expect.py" "$here/sample.txt" > "$gen/neutral_demo.expected"
cmp "$gen/neutral_demo.out" "$gen/neutral_demo.expected"
echo "neutral demo: unicode_core (core, std only) matched CPython on $(wc -l < "$here/sample.txt") sample lines"
