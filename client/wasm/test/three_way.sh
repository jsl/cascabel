#!/usr/bin/env bash
# The three-way differential test of the WebAssembly client, on Rattle-built binaries:
#   1. client_expr, the island evaluator: gen_wtraces writes, per step, the expected model,
#      html (render), timers (active_subs), effects and dispatches
#   2. wasm_spec's reference interpreter: interp_diff runs every module on every trace, applies
#      the streams to dom::Dom, checks them against (1), and writes the streams it saw
#   3. V8 under Node: test/wrun.js runs the same module (WebAssembly.validate, no imports),
#      checks against (1) with an independent JS model DOM, and requires streams
#      byte-identical to (2)
# Every emitted module must also pass `wasm_check` (wasm_spec's decoder + validator) and
# WebAssembly.validate. The fixed traces run first, together with the JavaScript backend's
# existing evaluator traces (client_js's gen_traces output and client/runtime/test/fixtures,
# converted by old_traces.js for islands that have a module); then each SEED reseeds the
# random walks (lists 600, stopwatch 300, counter 300 messages, malformed bytes included).
#
#   client/wasm/test/three_way.sh BUILD_DIR WORK_DIR [SEED...]
# BUILD_DIR holds gen_wtraces, interp_diff, wasm_check and gen_traces (../../build.sh output).
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../../.." && pwd)
bin=$1 work=$2
shift 2
node=${NODE:-$(command -v node || true)}
seeds=("default" "$@")
total_runs=0 total_steps=0
run_dir() {
    local d=$1 label=$2
    local traces=$(cd "$d" && ls *.wtrace.json)
    (cd "$d" && for m in *.wasm; do
        "$bin/wasm_check" "$m" > /dev/null || { echo "FAIL wasm_check $m" >&2; exit 1; }
        "$node" -e 'const b = require("fs").readFileSync(process.argv[1]); if (!WebAssembly.validate(b) || WebAssembly.Module.imports(new WebAssembly.Module(b)).length) process.exit(1)' "$m" \
            || { echo "FAIL WebAssembly.validate / imports $m" >&2; exit 1; }
    done)
    (cd "$d" && "$bin/interp_diff" . $traces > interp.log)
    local oks=$(grep -c '^ok' "$d/interp.log")
    local runs=0
    for t in $traces; do
        local w=$("$node" -e 'console.log(JSON.parse(require("fs").readFileSync(process.argv[1])).wasm)' "$d/$t")
        local steps=$("$node" -e 'console.log(JSON.parse(require("fs").readFileSync(process.argv[1])).steps.length)' "$d/$t")
        for m in "$w" "${w%.wasm}.rebuild.wasm"; do
            [ -f "$d/$m" ] || continue
            (cd "$d" && "$node" "$here/wrun.js" "$m" "$t" "${t%.wtrace.json}.${m%.wasm}.interp.json" > /dev/null)
            runs=$((runs + 1)) total_steps=$((total_steps + steps))
        done
    done
    [ "$oks" = "$runs" ] || { echo "FAIL $label: interp_diff ok $oks, V8 runs $runs" >&2; exit 1; }
    echo "$label: $(ls "$d"/*.wasm | wc -l) modules valid (wasm_check + WebAssembly.validate, 0 imports); $runs module x trace runs agree three ways"
    total_runs=$((total_runs + runs))
}
for seed in "${seeds[@]}"; do
    dir=$work/seed-$seed
    rm -rf "$dir"; mkdir -p "$dir" "$dir/rpc"
    if [ "$seed" = default ]; then
        "$bin/gen_wtraces" "$dir" > "$dir/gen.log"
        "$bin/gen_wtraces" --rpc "$dir/rpc" > "$dir/rpc/gen.log"
        mkdir -p "$dir/js"; "$bin/gen_traces" "$dir/js" > /dev/null
        "$node" "$here/old_traces.js" "$dir" "$dir" "$dir"/js/*.trace.json "$repo"/client/runtime/test/fixtures/*.trace.json
        "$node" "$here/old_traces.js" "$dir/rpc" "$dir/rpc" "$dir"/js/*.trace.json "$repo"/client/runtime/test/fixtures/*.trace.json
    else
        "$bin/gen_wtraces" "$dir" "$seed" > "$dir/gen.log"
        "$bin/gen_wtraces" --rpc "$dir/rpc" "$seed" > "$dir/rpc/gen.log"
    fi
    run_dir "$dir" "seed $seed"
    run_dir "$dir/rpc" "seed $seed (rpc/push/forms)"
done
echo "three-way: ${#seeds[@]} seed(s), $total_runs runs, $total_steps steps (mount included): evaluator = reference interpreter = V8, streams byte-identical"
