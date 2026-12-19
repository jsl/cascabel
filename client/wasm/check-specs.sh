#!/usr/bin/env bash
# Type-checks client_wasm's AnTT with the standalone checker (no Rattle compiler), in ONE
# scratch project `CW` that also holds copies of client_expr's specs (as CW.CExpr) and of
# wasm_spec's specs (as CW.WSyntax, CW.WBinary, ...), with the RattleGenerated / RattleIntegers
# mounts client/expr/check-with-rustc.sh uses. The files name each other as a Rattle build
# would (`Rattle.client_wasm.specs.X`, `Rattle.client_expr.specs`, `Rattle.wasm_spec.specs.X`);
# the copies rename those paths.
#
#   checked strictly (no holes allowed):  Stream, Layout, proofs/StreamExamples, proofs/LayoutExamples
#   checked with --allow-holes:           Blob, Dom, View, Correct, proofs/BlobExamples (named holes;
#                                         the summary line counts the declarations with holes)
#
#   OUT=${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/wasm/wasm/antt ./check-specs.sh
set -euo pipefail
shopt -s nullglob
here=$(cd "$(dirname "$0")" && pwd)
out=${OUT:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/wasm/wasm/antt}
antt=${ANTT:-${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/build/cargo/release/antt}
logic=${RATTLE_LOGIC:-${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/logic}
[ -x "$antt" ] || { echo "no antt at $antt" >&2; exit 2; }
proj=$out/project
rm -rf "$proj/src"; mkdir -p "$proj/src" "$out/cache"
cat > "$proj/antt-project.json" <<JSON
{
  "name": "CW",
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
ren() {
    sed -e 's/Rattle\.client_expr\.specs/CW.CExpr/g' \
        -e 's/Rattle\.client_wasm\.specs\./CW./g' \
        -e 's/Rattle\.wasm_spec\.specs\.\([A-Za-z]*\)/CW.W\1/g' "$1" > "$2"
}
mods=(CExpr)
cp "$here/../expr/specs/Lib.antt" "$proj/src/CExpr.antt"
if [ -d "$here/../wasm_spec/specs" ]; then
    for f in Syntax Binary Valid Exec Logic Host; do
        ren "$here/../wasm_spec/specs/$f.antt" "$proj/src/W$f.antt"; mods+=("W$f")
    done
fi
for f in "$here"/specs/*.antt "$here"/proofs/*.antt; do
    b=$(basename "$f" .antt)
    [ "$b" = Lib ] && continue
    ren "$f" "$proj/src/$b.antt"; mods+=("$b")
done
: > "$proj/src/Lib.antt"
for m in "${mods[@]}"; do printf 'pub mod %s\n' "$m" >> "$proj/src/Lib.antt"; done
status=0
check() {   # check FLAGS FILE...
    local flags=$1; shift
    for f in "$@"; do
        [ -f "$proj/src/$f.antt" ] || { echo "skip $f (absent)"; continue; }
        if (cd "$proj" && ANTT_CACHE_DIR="$out/cache" TERM=dumb "$antt" check $flags "src/$f.antt") > "$out/$f.log" 2>&1; then
            echo "ok   $f ${flags:+($flags)}: $(grep -oE '[0-9]+ declaration\(s\) admitted, [0-9]+ rejected, [0-9]+ with holes' "$out/$f.log" | tail -1)"
        else
            echo "FAIL $f ${flags:+($flags)} (see $out/$f.log):"; grep -vE '^src/[A-Za-z]*\.antt:[0-9:]*: warning' "$out/$f.log" | head -20; status=1
        fi
    done
}
check "" Stream Layout StreamExamples LayoutExamples
check "--allow-holes" Blob Dom View Correct BlobExamples
exit $status
