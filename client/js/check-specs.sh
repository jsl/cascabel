#!/usr/bin/env bash
# Type-checks the standalone AnTT files with the standalone checker (no Rattle compiler):
#   specs/Js.antt                         -> scratch project `cjspec` (Lib.antt without Agrees)
#   proofs/Examples, Safety, PrintCounter -> scratch project `cjproofs`
# specs/Agrees.antt and proofs/Agreement.antt name client_expr's specs and are NOT checked.
# Extra arguments go to `antt check` (e.g. --no-cache).
#
#   OUT=${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/client-js ./check-specs.sh --no-cache
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
out=${OUT:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/client-js}
antt=${ANTT:-${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/build/cargo/release/antt}
lib=${ANTT_LIB:-${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/../antt/lib}
export ANTT_CACHE_DIR=${ANTT_CACHE_DIR:-$out/antt-cache}
s=$out/antt-specs p=$out/antt-proofs
mkdir -p "$s/src" "$p/src"
cp "$here/specs/Js.antt" "$s/src/Js.antt"
printf 'pub mod Js\npub from Js use *\n' > "$s/src/Lib.antt"
printf '{"name": "cjspec", "src": "src", "mounts": {"std": "%s", "native": "%s/native"}, "native-extensions": ["nat"]}\n' "$lib" "$lib" > "$s/antt-project.json"
for f in Examples Safety PrintCounter; do
    sed -e 's/Rattle\.client_js\.specs\.Js/cjspec.Js/' "$here/proofs/$f.antt" > "$p/src/$f.antt"
done
printf 'pub mod Examples\npub mod Safety\npub mod PrintCounter\n' > "$p/src/Lib.antt"
printf '{"name": "cjproofs", "src": "src", "mounts": {"std": "%s", "native": "%s/native", "cjspec": "%s"}, "native-extensions": ["nat"]}\n' "$lib" "$lib" "$s" > "$p/antt-project.json"
"$antt" check "$@" "$p" 2>&1 | grep -E "antt-(specs|proofs)/src|checked together|error" | grep -v warning
exit "${PIPESTATUS[0]}"
