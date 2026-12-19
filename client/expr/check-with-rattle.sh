#!/usr/bin/env bash
# The real-Rattle counterpart of ./check-with-rustc.sh: an unproved build
# (`rattle build --unproved`: no Bazel, no proofs; the type checker, and so
# linearity, still runs) of cascabel_core + client_expr + tests/self_check.rs,
# with the standard library compiled from source, then runs the self-check
# (it asserts the three hash vectors of DESIGN-SERVER-CALLS.md §2.3 first),
# proxy/prim_diff.js on the Rattle-built binary's cases (integer operators and
# the Utf8Len / IsInt / ToInt string operators), and, if antt is present, the
# spec checks (specs/Lib.antt, the generated Examples.antt by `refl`, and
# proofs/Twins.antt with holes allowed). The last line is
# `expr check: all passed`; anything else exits non-zero.
#
#   OUT=${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/next/expr ./check-with-rattle.sh
#
# RATTLE (default build/rattle, else build/stage2/rattle), RATTLE_LIBRARY and
# RATTLE_FLAGS (e.g. "--threads 8" or -O3) override the defaults.
# Note: plain-Rattle code (src/lib.rt) built unproved has NO run-time bounds or
# overflow checks (see ../RATTLE-COMPILE.md).
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
checkout=${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}
if [ -z "${RATTLE:-}" ]; then
    RATTLE=$checkout/build/rattle
    [ -x "$RATTLE" ] || RATTLE=$checkout/build/stage2/rattle
fi
: "${RATTLE_LIBRARY:=$checkout/library}"
out=${OUT:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/next/expr}
lib=$RATTLE_LIBRARY
mkdir -p "$out"
echo "rattle: $RATTLE"
"$RATTLE" build --unproved ${RATTLE_FLAGS:-} --crate-name self_check --output "$out/self_check" \
    --library-crates core,os,access,global,alloc,heap,std \
    "core=$lib/core/src/lib.rt" \
    "os=$lib/os/src/lib.rt,core" \
    "access=$lib/access/src/lib.rt,core,os" \
    "global=$lib/global/src/lib.rt,core" \
    "alloc=$lib/alloc/src/lib.rt,core,global" \
    "heap=$lib/heap/src/lib.rt,core,access,os" \
    "std=$lib/std/src/lib.rt,core,access,alloc,global,heap,os" \
    "cascabel_core=$root/core/src/lib.rt,core,std" \
    "client_expr=$here/src/lib.rt,core,std,cascabel_core" \
    "self_check=$here/tests/self_check.rs,core,std,cascabel_core,client_expr"
"$out/self_check" --self-check
node=${NODE:-$(command -v node || true)}
if [ -x "$node" ]; then
    "$out/self_check" --prim-cases 200000 > "$out/prim_cases.txt"
    "$node" "$here/proxy/prim_diff.js" "$out/prim_cases.txt"
else
    echo "node not found at $node: NOT RUN prim_diff.js"
    exit 1
fi
antt=${ANTT:-$checkout/build/cargo/release/antt}
logic=$checkout/logic
# specs/Lib.antt now maps the crate's own types (`Rattle.client_expr.types`) to
# the spec data, and has a child module (specs/Facts.antt), so the standalone
# antt project below can no longer load it: the Bazel build
# (//client/expr:client_expr, see PROOF-STATUS.md) elaborates specs/ and proofs/
# instead. Set STANDALONE_ANTT=1 to try the old check anyway.
if [ "${STANDALONE_ANTT:-0}" != 1 ]; then
    echo "standalone antt spec check: NOT RUN (specs/ needs the Rattle build; see PROOF-STATUS.md)"
elif [ -x "$antt" ] && [ -d "$logic/generated" ]; then
    proj="$out/antt"
    mkdir -p "$proj/src" "$out/antt-cache"
    cat > "$proj/antt-project.json" <<JSON
{
  "name": "ClientExprSpecs",
  "src": "src",
  "mounts": {
    "RattleGenerated": "$logic/generated",
    "RattleIntegers": "$logic/semantics/integers",
    "native": "$logic/../../antt/lib/native",
    "std": "$logic/../../antt/lib"
  },
  "native-extensions": ["nat", "char", "string"]
}
JSON
    printf 'pub mod Specs\npub mod Examples\npub mod Twins\n' > "$proj/src/Lib.antt"
    cp "$here/specs/Lib.antt" "$proj/src/Specs.antt"
    sed 's/^from SPECS use/from ClientExprSpecs.Specs use/' "$here/proofs/Twins.antt" > "$proj/src/Twins.antt"
    "$out/self_check" --antt-examples | sed 's/^from SPECS use/from ClientExprSpecs.Specs use/' > "$proj/src/Examples.antt"
    status=0
    (cd "$proj" && ANTT_CACHE_DIR="$out/antt-cache" TERM=dumb "$antt" check --no-cache src/Examples.antt) > "$out/antt.log" 2>&1 || status=$?
    grep -v warning "$out/antt.log" | grep -E "admitted|rejected|rror" | cut -c1-160 || true
    if [ "$status" != 0 ]; then echo "antt check FAILED (exit $status), see $out/antt.log"; exit 1; fi
    echo "ok antt: specs/Lib.antt and the generated Examples.antt check"
    status=0
    (cd "$proj" && ANTT_CACHE_DIR="$out/antt-cache" TERM=dumb "$antt" check --no-cache --allow-holes src/Twins.antt) > "$out/antt-twins.log" 2>&1 || status=$?
    grep -v warning "$out/antt-twins.log" | grep -E "admitted|rejected|rror" | cut -c1-160 || true
    if [ "$status" != 0 ]; then echo "antt check of proofs/Twins.antt FAILED (exit $status), see $out/antt-twins.log"; exit 1; fi
else
    echo "antt not found at $antt: NOT RUN the spec checks"
    exit 1
fi
echo "expr check: all passed"
