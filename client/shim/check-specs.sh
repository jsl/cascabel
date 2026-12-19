#!/usr/bin/env bash
# Type-checks specs/Shim.antt and proofs/Examples.antt with the standalone AnTT checker (no
# Rattle compiler), the way client/js/check-specs.sh does: specs -> scratch project `cshim`,
# proofs -> `cshimproofs` (mounts cshim). The files name the spec `Rattle.client_shim.specs.Shim`
# (what a Rattle build calls it); the copies rename that to `cshim.Shim`. Extra arguments go to
# `antt check` (e.g. --no-cache).
#
#   OUT=${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/wasm/shim ./check-specs.sh
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
out=${OUT:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/wasm/shim}
antt=${ANTT:-${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/build/cargo/release/antt}
lib=${ANTT_LIB:-${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/../antt/lib}
export ANTT_CACHE_DIR=${ANTT_CACHE_DIR:-$out/antt-cache}
s=$out/antt-specs p=$out/antt-proofs
rm -rf "$s/src" "$p/src"
mkdir -p "$s/src" "$p/src"
cp "$here/specs/Shim.antt" "$s/src/Shim.antt"
printf 'pub mod Shim\npub from Shim use *\n' > "$s/src/Lib.antt"
printf '{"name": "cshim", "src": "src", "mounts": {"std": "%s", "native": "%s/native"}, "native-extensions": ["nat"]}\n' "$lib" "$lib" > "$s/antt-project.json"
sed -e 's/Rattle\.client_shim\.specs\.Shim/cshim.Shim/' "$here/proofs/Examples.antt" > "$p/src/Examples.antt"
printf 'pub mod Examples\n' > "$p/src/Lib.antt"
printf '{"name": "cshimproofs", "src": "src", "mounts": {"std": "%s", "native": "%s/native", "cshim": "%s"}, "native-extensions": ["nat"]}\n' "$lib" "$lib" "$s" > "$p/antt-project.json"
set +e
"$antt" check "$@" "$p" > "$out/antt-check.log" 2>&1
status=$?
set -e
grep -E "antt-(specs|proofs)/src|checked together|error" "$out/antt-check.log" | grep -v warning || true
[ $status = 0 ] && echo "antt: specs/Shim.antt and proofs/Examples.antt type-check (exit 0)" || { echo "antt check failed (exit $status), log: $out/antt-check.log"; exit $status; }
