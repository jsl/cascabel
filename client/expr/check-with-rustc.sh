#!/usr/bin/env bash
# A PROXY check, not a Rattle build. Strips contracts and ghost fields from
# cascabel_core and client_expr (../../proxy_strip.py), compiles with rustc,
# and runs the self-check binary. (The repo-wide ../../check-with-rustc.sh
# builds every crate together; this script adds the antt spec checks.) It catches
# type errors and logic bugs; it says nothing about Rattle's rules or proofs.
#
#   OUT=${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/client-expr ./check-with-rustc.sh
# If antt is available (ANTT=..., default the Rattle checkout's build), it
# type-checks specs/Lib.antt against the real RattleGenerated.Prelude in a
# scratch AnTT project under $OUT/antt, and checks the generated theorems
# ($OUT/antt/src/Examples.antt) that the spec twins compute what this code
# computed on the example islands (by `refl`).
# If node is available (NODE=..., default node),
# it also runs proxy/prim_diff.js: the server's integer operators against the
# §6.2 JavaScript formulas.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
out=${OUT:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/client-expr}
mkdir -p "$out/src"
python3 "$root/proxy_strip.py" "$root/core/src/lib.rt" "$out/core.rs"
python3 "$root/proxy_strip.py" "$here/src/lib.rt" "$out/src/lib.rs"
cp "$here/src/examples.rs" "$out/src/examples.rs"
python3 "$root/proxy_strip.py" "$here/src/wire.rt" "$out/src/wire.rs"
rustc --edition 2024 --crate-type lib --crate-name cascabel_core -o "$out/libcascabel_core.rlib" "$out/core.rs"
rustc --edition 2024 --crate-type lib --crate-name client_expr -L "$out" \
    --extern cascabel_core="$out/libcascabel_core.rlib" -o "$out/libclient_expr.rlib" "$out/src/lib.rs"
rustc --edition 2024 --crate-name self_check -L "$out" \
    --extern cascabel_core="$out/libcascabel_core.rlib" --extern client_expr="$out/libclient_expr.rlib" \
    -o "$out/self_check" "$here/tests/self_check.rs"
"$out/self_check" --self-check
node=${NODE:-$(command -v node || true)}
if [ -x "$node" ]; then
    "$out/self_check" --prim-cases 200000 > "$out/prim_cases.txt"
    "$node" "$here/proxy/prim_diff.js" "$out/prim_cases.txt"
else
    echo "node not found at $node: skipped prim_diff.js"
fi
antt=${ANTT:-${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/build/cargo/release/antt}
logic=${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/logic
if [ -x "$antt" ] && [ -d "$logic/generated" ]; then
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
    rm -f "$proj/src/Probe.antt"
    cp "$here/specs/Lib.antt" "$proj/src/Specs.antt"
    sed 's/^from SPECS use/from ClientExprSpecs.Specs use/' "$here/proofs/Twins.antt" > "$proj/src/Twins.antt"
    "$out/self_check" --antt-examples | sed 's/^from SPECS use/from ClientExprSpecs.Specs use/' > "$proj/src/Examples.antt"
    status=0
    (cd "$proj" && ANTT_CACHE_DIR="$out/antt-cache" TERM=dumb "$antt" check src/Examples.antt) > "$out/antt.log" 2>&1 || status=$?
    grep -v warning "$out/antt.log" | grep -E "admitted|rejected|rror" | cut -c1-120
    if [ "$status" != 0 ]; then echo "antt check FAILED (exit $status), see $out/antt.log"; exit 1; fi
    echo "ok antt: specs/Lib.antt and the generated Examples.antt type-check"
    # proofs/Twins.antt has stated-but-unproved holes, so it is checked with
    # --allow-holes; the summary line counts the declarations with holes.
    status=0
    (cd "$proj" && ANTT_CACHE_DIR="$out/antt-cache" TERM=dumb "$antt" check --allow-holes src/Twins.antt) > "$out/antt-twins.log" 2>&1 || status=$?
    grep -v warning "$out/antt-twins.log" | grep -E "admitted|rejected|rror" | cut -c1-120
    if [ "$status" != 0 ]; then echo "antt check of proofs/Twins.antt FAILED (exit $status), see $out/antt-twins.log"; exit 1; fi
else
    echo "antt not found at $antt: skipped the spec checks"
fi
