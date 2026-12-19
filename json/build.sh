#!/usr/bin/env bash
# Unproved Rattle build of cascabel_json and its demo (no Bazel, no proofs).
#
#   RATTLE=/path/to/rattle RATTLE_LIBRARY=/path/to/rattle-checkout/rattle/library ./build.sh
#
# Same conventions as ../build.sh: each NAME=ROOT,DEPENDENCY... names a crate's root and
# its direct dependencies. `--unproved` skips every proof, but the type checker still runs,
# so this is where linearity of `Frame` and `Stack` is first enforced.
set -euo pipefail
JSON_CRATE=cascabel_json
APP_CRATE=json_demo

here=$(cd "$(dirname "$0")" && pwd)
: "${RATTLE:?set RATTLE to the rattle compiler binary}"
: "${RATTLE_LIBRARY:?set RATTLE_LIBRARY to the library folder of a Rattle checkout}"
out=${OUT:-$here/build}
mkdir -p "$out"
lib=$RATTLE_LIBRARY

"$RATTLE" build --unproved ${RATTLE_FLAGS:-} \
    --crate-name "$APP_CRATE" --output "$out/$APP_CRATE" \
    --library-crates core,os,access,heap,global,alloc,std \
    core="$lib/core/src/lib.rt" \
    os="$lib/os/src/lib.rt,core" \
    access="$lib/access/src/lib.rt,core,os" \
    heap="$lib/heap/src/lib.rt,core,access,os" \
    global="$lib/global/src/lib.rt,core" \
    alloc="$lib/alloc/src/lib.rt,core,global" \
    std="$lib/std/src/lib.rt,core,access,alloc,global,heap,os" \
    "$JSON_CRATE=$here/src/lib.rt,core,std" \
    "$APP_CRATE=$here/demo/main.rs,core,std,$JSON_CRATE"

echo "built $out/$APP_CRATE"
