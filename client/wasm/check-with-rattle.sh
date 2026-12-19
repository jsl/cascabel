#!/usr/bin/env bash
# The real-Rattle check of crate `client_wasm` (WASM-DESIGN.md §10): unproved builds
# (./build.sh), then
#   1. wasm_self_check                 module shape, blobs, messages, read_stream, dom, errors
#   2. gen_wtraces OUT/traces          NAME.wasm, NAME.rebuild.wasm, *.wtrace.json from client_expr
#   3. interp_diff (if ../wasm_spec)   every trace under wasm_spec's REFERENCE INTERPRETER,
#                                      streams through read_stream + dom::Dom; writes *.interp.json
#   4. node test/wrun.js               every trace under V8 (WebAssembly.validate, no imports,
#                                      instantiate, the same four checks with an independent JS
#                                      model DOM), and byte-identical streams to step 3
#
#   OUT=${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/wasm/wasm/build ./check-with-rattle.sh
# NODE defaults to node (step 4 is skipped without it).
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
out=${OUT:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/wasm/wasm/build}
node=${NODE:-$(command -v node || true)}
export OUT=$out
"$here/build.sh" wasm_self_check gen_wtraces
have_spec=0
if [ -f "$here/../wasm_spec/src/lib.rs" ]; then
    have_spec=1
    RATTLE_FLAGS="${RATTLE_FLAGS:--O3}" "$here/build.sh" interp_diff
fi
echo "== wasm_self_check"
"$out/wasm_self_check"
echo "== gen_wtraces (standard + rpc)"
rm -rf "$out/traces"; mkdir -p "$out/traces" "$out/traces/rpc"
"$out/gen_wtraces" "$out/traces" | tail -1
"$out/gen_wtraces" --rpc "$out/traces/rpc" | tail -1
for d in "$out/traces" "$out/traces/rpc"; do
    traces=$(cd "$d" && ls *.wtrace.json)
    echo "$d: $(ls "$d"/*.wasm | wc -l) modules, $(echo $traces | wc -w) traces"
    if [ $have_spec = 1 ]; then
        echo "== interp_diff ($d)"
        (cd "$d" && "$out/interp_diff" . $traces)
    else
        echo "SKIPPED interp_diff: ../wasm_spec/src/lib.rs does not exist"
    fi
    if [ -x "$node" ]; then
        echo "== node $("$node" --version): test/wrun.js ($d)"
        (cd "$d" && for t in $traces; do
            w=$("$node" -e 'console.log(JSON.parse(require("fs").readFileSync(process.argv[1])).wasm)' "$t")
            for m in "$w" "${w%.wasm}.rebuild.wasm"; do
                [ -f "$m" ] || continue
                interp=${t%.wtrace.json}.${m%.wasm}.interp.json
                if [ -f "$interp" ]; then "$node" "$here/test/wrun.js" "$m" "$t" "$interp"; else "$node" "$here/test/wrun.js" "$m" "$t"; fi
            done
        done)
    fi
done
echo "client_wasm rattle check: all passed"
