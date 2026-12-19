#!/usr/bin/env bash
# Everything this crate checks, in order. Unproved builds only (see README.md, Status).
#  1. shim.js budget and forbidden constructs (test/budget.js), and that the check FAILS on an
#     over-budget copy, a non-empty import object and a use of JSON.
#  2. shim.js loads under Node with no DOM and defines exactly mountAll/attach/send.
#  3. Hand-assembled fixture modules (test/fixture, NOT client_wasm output: a regression test
#     of the shim alone); their traces are made from the server evaluator's traces
#     (client/runtime/test/fixtures) and run through the REAL shim (wdiff).
#  4. test/units.js (54 checks), then shim mutants that the tests must catch.
#  5. Rattle build (../../build.sh): shim_self_check, sha256/base64 against Node's crypto,
#     stopwatch_wasm --self-check.
#  6. client_wasm's gen_wtraces + interp_diff (same build), and wdiff on every trace for both
#     module variants with streams byte-identical to the reference interpreter's.
#  7. SPECS=1 (default when the antt binary exists): check-specs.sh, the AnTT statement of the
#     message bytes / hex / header / refs, with refl examples equal to what units.js observes.
#  8. BROWSER=1: test/browser.sh (headless Chromium) on stopwatch_wasm.
#
#   OUT=${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/wasm/shim/build ./check-with-rattle.sh
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
out=${OUT:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/wasm/shim/build}
node=${NODE:-$(command -v node || true)}
shim=$here/src/shim.js
fx=$out/fixtures mut=$out/mutants
mkdir -p "$fx" "$mut"
[ -x "$node" ] || { echo "Node not found at $node" >&2; exit 2; }
echo "== node $("$node" --version)"

echo "== 1. budget"
"$node" "$here/test/budget.js" "$shim"
{ head -n -1 "$shim"; echo "// one line too many"; tail -1 "$shim"; } > "$mut/over.js"
sed 's/(m, {})/(m, imports)/' "$shim" > "$mut/imports.js"
sed 's/return { mountAll/const j = JSON.parse("1"); return { mountAll/' "$shim" > "$mut/json.js"
for f in over imports json; do
    if "$node" "$here/test/budget.js" "$mut/$f.js" > "$mut/$f.log"; then echo "FAIL: the budget check accepted $f.js" >&2; exit 1; fi
    echo "budget refuses $f.js: $(head -1 "$mut/$f.log" | sed 's/^FAIL budget [^:]*: //')"
done

echo "== 2. loads without a DOM"
"$node" -e 'const C = require(process.argv[1]); if (typeof document !== "undefined" || Object.keys(C).join() !== "mountAll,attach,send") process.exit(1); console.log("shim.js under Node: exports " + Object.keys(C).join(", ") + ", no DOM touched")' "$shim"

echo "== 3. fixtures and differential test of the shim"
"$node" "$here/test/fixture/mk.js" "$fx"
"$node" "$here/test/fixture/wtraces.js" "$fx" "$fx" "$repo"/client/runtime/test/fixtures/*.trace.json
for t in counter counter-saturate counter-saturate-low stopwatch counter-badblob; do
    "$node" "$here/test/wdiff.js" "$shim" "$fx/${t%%-*}.wasm" "$fx/$t.wtrace.json"
done
"$node" "$here/test/wdiff.js" "$shim" "$fx/stopwatch_tiny.wasm" "$fx/stopwatch_tiny-trap.wtrace.json"

echo "== 4. unit checks and mutants"
"$node" "$here/test/units.js" "$shim" "$fx"
mutants=(
    'r.splice(c + 1, 0, undefined)@@r.splice(c, 0, undefined)'
    'r.splice(c + 1, 1)@@r.splice(c, 1)'
    '{ r.length = Math.min(r.length, 1); }@@{}'
    'if (ev === 2) e.preventDefault();@@'
    'el.toggleAttribute(name, v)@@el.setAttribute(name, "")'
    '(f ? /^(checked|selected)$/.test(name) : name === "value") && @@false && '
    'if (n.classList.contains("cascabel-wasm")) return;@@'
    'stop(isl); }@@}'
    'setInterval(() => tick(isl, c), b)@@setInterval(() => tick(isl, c), 1000)'
    'case 16: return post(isl, a, 0, null);@@case 16: return send(isl, a, 0, null);'
    'dv.setBigInt64(isl.ip + 8, BigInt(Date.now()), true);@@'
    'WebAssembly.instantiate(m, {})@@WebAssembly.instantiate(m, { m: { f() {} } })'
    'for (const s of isl.ns) ids.forEach@@for (const s of []) ids.forEach'
    'default: bad("unknown op " + op);@@default: return;'
    'r.read < p.length ? -1@@false ? -1'
    'span(isl, c).slice()@@span(isl, c)'
    'hd(r, "X-Cascabel-Stale") === "1"@@false'
    'if (slot.__busy) return (slot.__again = [isl, target, href, ok, fail]);@@'
    '"&since=" + E(P.last)@@""'
    't.startsWith("c-")@@false'
    'case 21: delete isl.l[a]; return syncPush();@@case 21: return;'
)
caught=0
for pair in "${mutants[@]}"; do
    from=${pair%%@@*} to=${pair#*@@}
    "$node" -e 'const fs = require("fs"), [src, dst, a, b] = process.argv.slice(1); const s = fs.readFileSync(src, "utf8");
        if (!s.includes(a)) { console.error("mutant pattern not found: " + a); process.exit(2); } fs.writeFileSync(dst, s.replace(a, b));' \
        "$shim" "$mut/shim.js" "$from" "$to"
    if "$node" "$here/test/units.js" "$mut/shim.js" "$fx" > "$mut/units.log" 2>&1 \
        && "$node" "$here/test/wdiff.js" "$mut/shim.js" "$fx/counter.wasm" "$fx/counter.wtrace.json" > "$mut/w1.log" 2>&1 \
        && "$node" "$here/test/wdiff.js" "$mut/shim.js" "$fx/stopwatch.wasm" "$fx/stopwatch.wtrace.json" > "$mut/w2.log" 2>&1; then
        echo "FAIL: mutant survived: $from -> $to" >&2; exit 1
    fi
    caught=$((caught + 1))
done
echo "mutants: $caught of ${#mutants[@]} caught by units.js / wdiff.js"

echo "== 5. Rattle build (unproved, ../../build.sh)"
OUT=$out "$here/build.sh" shim_self_check stopwatch_wasm gen_wtraces interp_diff
"$out/shim_self_check"
"$out/shim_self_check" --sha-cases "${SHA_CASES:-2000}" > "$out/sha_cases.txt"
"$node" "$here/test/sha_diff.js" "$out/sha_cases.txt"
"$out/stopwatch_wasm" --self-check

echo "== 6. the shim on client_wasm's modules and traces"
tr_dir=$out/wtraces
rm -rf "$tr_dir"; mkdir -p "$tr_dir" "$tr_dir/rpc"
"$out/gen_wtraces" "$tr_dir" > "$out/gen.log" 2>&1
"$out/gen_wtraces" --rpc "$tr_dir/rpc" > "$out/gen-rpc.log" 2>&1
"$out/interp_diff" "$tr_dir" "$tr_dir"/*.wtrace.json > "$out/interp.log" 2>&1
"$out/interp_diff" "$tr_dir/rpc" "$tr_dir/rpc"/*.wtrace.json > "$out/interp-rpc.log" 2>&1
echo "client_wasm gen_wtraces: $(ls "$tr_dir"/*.wtrace.json "$tr_dir/rpc"/*.wtrace.json | wc -l) traces; interp_diff: $(($(grep -c '^ok' "$out/interp.log") + $(grep -c '^ok' "$out/interp-rpc.log"))) ok"
runs=0
for d in "$tr_dir" "$tr_dir/rpc"; do
    for tr in "$d"/*.wtrace.json; do
        b=$(basename "$tr" .wtrace.json)
        w=$("$node" -e 'console.log(JSON.parse(require("fs").readFileSync(process.argv[1], "utf8")).wasm)' "$tr")
        for v in "${w%.wasm}" "${w%.wasm}.rebuild"; do
            [ -f "$d/$v.wasm" ] || continue
            "$node" "$here/test/wdiff.js" "$shim" "$d/$v.wasm" "$tr" "$d/$b.$v.interp.json"
            runs=$((runs + 1))
        done
    done
done
echo "client_wasm modules: $runs wdiff runs passed"

antt=${ANTT:-${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/build/cargo/release/antt}
if [ "${SPECS:-auto}" = 1 ] || { [ "${SPECS:-auto}" = auto ] && [ -x "$antt" ]; }; then
    echo "== 7. AnTT specs (type-check only)"
    OUT=$out "$here/check-specs.sh"
fi

if [ "${BROWSER:-0}" = 1 ]; then
    echo "== 8. headless Chromium"
    OUT=$out "$here/test/identity.sh"
    OUT=$out PORT=${BROWSER_PORT:-4756} "$here/test/browser.sh"
fi
echo "client_shim check: all passed"
