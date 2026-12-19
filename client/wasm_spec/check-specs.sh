#!/usr/bin/env bash
# Type-checks specs/*.antt and proofs/*.antt with the standalone AnTT checker (no Rattle
# compiler), the way client/js/check-specs.sh does:
#   specs/{Syntax,Binary,Valid,Exec,Logic,Host}.antt -> scratch project `wspec`
#   proofs/*.antt, lemmas/*.antt                     -> scratch project `wproofs` (mounts wspec)
# The files name each other as `Rattle.wasm_spec.specs.NAME` (what a Rattle build calls them);
# the copies rename that to `wspec.NAME`. Extra arguments go to `antt check` (e.g. --no-cache).
#
#   OUT=${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/wasm/spec ./check-specs.sh
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
out=${OUT:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/wasm/spec}
antt=${ANTT:-${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/build/cargo/release/antt}
lib=${ANTT_LIB:-${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/../antt/lib}
export ANTT_CACHE_DIR=${ANTT_CACHE_DIR:-$out/antt-cache}
s=$out/antt-specs p=$out/antt-proofs
rm -rf "$s/src" "$p/src"
mkdir -p "$s/src" "$p/src"
for f in Syntax Binary Valid Exec Logic Host; do
    sed -e 's/Rattle\.wasm_spec\.specs\./wspec./g' "$here/specs/$f.antt" > "$s/src/$f.antt"
done
grep -v '^pub mod Lemmas$' "$here/specs/Lib.antt" > "$s/src/Lib.antt"   # lemmas/ are checked with the proofs here
printf '{"name": "wspec", "src": "src", "mounts": {"std": "%s", "native": "%s/native"}, "native-extensions": ["nat"]}\n' "$lib" "$lib" > "$s/antt-project.json"
: > "$p/src/Lib.antt"
for f in $(ls "$here"/proofs/*.antt "$here"/lemmas/*.antt 2>/dev/null); do
    b=$(basename "$f" .antt)
    [ "$b" = Lib ] && continue   # proofs/Lib.antt is the Rattle build's proof root
    sed -e 's/Rattle\.wasm_spec\.specs\.Lemmas\./wproofs./g' -e 's/Rattle\.wasm_spec\.specs\./wspec./g' "$f" > "$p/src/$b.antt"
    printf 'pub mod %s\n' "$b" >> "$p/src/Lib.antt"
done
printf '{"name": "wproofs", "src": "src", "mounts": {"std": "%s", "native": "%s/native", "wspec": "%s"}, "native-extensions": ["nat"]}\n' "$lib" "$lib" "$s" > "$p/antt-project.json"
set +e
"$antt" check "$@" "$p" > "$out/antt-check.log" 2>&1
set -e
log=$out/antt-check.log
grep -E "antt-(specs|proofs)/src/[A-Za-z]+\.antt: |checked together" "$log" | sed -e "s|$out/||" -e 's/ (unchanged since.*/ (cached)/'
# Success: nothing rejected, the run did not stop early, and no declaration has a hole (the
# four derived rules of specs/Logic.antt are proved there since lane/wasm-p8-p9).
if grep -qE "[1-9][0-9]* rejected|stopped before the end" "$log"; then
    echo "check-specs: FAILED (see $log)"; exit 1
fi
if grep -qE "with holes \([1-9]" "$log" || ! grep -qE "checked together: .*, 0 not," "$log"; then
    echo "check-specs: FAILED: a declaration has a hole or was not admitted (see $log)"; exit 1
fi
echo "check-specs: everything admitted, no holes (Logic.antt's exec_mono, invoke_mono, triple_seq, triple_block proved)"
