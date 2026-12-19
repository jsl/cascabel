#!/usr/bin/env bash
# A PROXY check, not a Rattle build: the plain-Rattle sources (contracts stripped by the
# root proxy_strip.py) compiled by rustc WITH overflow checks and bounds checks, then
# gen_wtraces and wasm_self_check run, and every output file compared byte for byte with
# the Rattle-built run of check-with-rattle.sh (REF, default its OUT). An unproved Rattle
# build has no bounds checks in plain code, so this is what turns a silent out-of-bounds
# read in the compiler into a failure.
#
#   REF=${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/wasm/wasm/build OUT=${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/wasm/wasm/rustc ./check-with-rustc.sh
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
out=${OUT:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/wasm/wasm/rustc}
ref=${REF:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/wasm/wasm/build}
mkdir -p "$out/src" "$out/expr-src"
checks=(-C debug-assertions=on -C overflow-checks=on -C opt-level=1)
rc() { rustc --edition 2024 -L "$out" "$@"; }
strip() { python3 "$root/proxy_strip.py" "$1" "$2"; }
echo "== rustc: $(rustc --version)"
strip "$root/core/src/lib.rt" "$out/core.rs"
rc --crate-type lib --crate-name cascabel_core -o "$out/libcascabel_core.rlib" "$out/core.rs"
strip "$root/client/expr/src/lib.rt" "$out/expr-src/lib.rs"
cp "$root/client/expr/src/examples.rs" "$out/expr-src/examples.rs"
strip "$root/client/expr/src/wire.rt" "$out/expr-src/wire.rs"
rc --crate-type lib --crate-name client_expr --extern cascabel_core="$out/libcascabel_core.rlib" \
    -o "$out/libclient_expr.rlib" "$out/expr-src/lib.rs"
for f in "$here"/src/*.rt; do strip "$f" "$out/src/$(basename "${f%.rt}").rs"; done
cp "$here/src/dom.rs" "$out/src/dom.rs"
ext=(--extern cascabel_core="$out/libcascabel_core.rlib" --extern client_expr="$out/libclient_expr.rlib")
rc "${checks[@]}" --crate-type lib --crate-name client_wasm "${ext[@]}" -A warnings -o "$out/libclient_wasm.rlib" "$out/src/lib.rs"
ext+=(--extern client_wasm="$out/libclient_wasm.rlib")
rc "${checks[@]}" "${ext[@]}" -A warnings -o "$out/gen_wtraces" "$here/tests/gen_wtraces.rs"
rc "${checks[@]}" "${ext[@]}" -A warnings -o "$out/wasm_self_check" "$here/tests/self_check.rs"
"$out/wasm_self_check" | tail -1
rm -rf "$out/traces"; mkdir -p "$out/traces"
"$out/gen_wtraces" "$out/traces" > /dev/null
if [ -d "$ref/traces" ]; then
    n=0
    for f in "$out"/traces/*.wasm "$out"/traces/*.wtrace.json; do
        cmp "$f" "$ref/traces/$(basename "$f")"
        n=$((n + 1))
    done
    echo "ok: all $n modules and traces from the bounds-checked rustc proxy are byte-identical to the Rattle build's ($ref/traces)"
else
    echo "no $ref/traces to compare with (run check-with-rattle.sh first)"
fi
