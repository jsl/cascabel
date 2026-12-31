#!/usr/bin/env bash
# The client_runtime lane's real-Rattle check (DESIGN-SERVER-CALLS.md §11). Unproved builds
# only. `rattle build --unproved` checks types and linearity without Bazel or proofs.
# Every crate builds from source. Outside the standard library, Rattle checks bounds
# at run time by default.
#
#   OUT=${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/features/client_runtime ./client/runtime/check-with-rattle.sh
#
# 1. Builds `stopwatch` (examples/stopwatch) over cascabel_core, cascabel_json, client_expr,
#    cascabel, client_js and client_runtime, and runs:
#      stopwatch --self-check        (in process: routes, the page, save_lap's §5.2 answers,
#                                     the published frame through response.stream, link)
#      stopwatch --unlinked          (out of process: must exit 1 with both link problems)
#      stopwatch --duplicate-island  (out of process: must die with the panic message)
# 2. Node: prim.js (BigInt/TextEncoder reference), diff.js over the runtime's hand-written
#    fixtures, rpc.js and push.js (fake fetch / fake EventSource, then live against
#    test/fake_server.js on PORT_A/PORT_B), and the served stopwatch.js under diff.js.
# 3. Headless Chromium (if CHROME_LIBS or a working headless shell is present):
#    test/two_tabs.sh against the Rattle-built stopwatch (PORT_C) and the old 15-check
#    test/browser.sh (PORT_D). SKIP_BROWSER=1 skips this step and says so.
# The last line is `runtime check: all passed`, or the script exits 1.
#
# SIBLINGS=DIR builds the sibling crates from DIR (a snapshot with the same layout:
# core/ json/ server/ client/expr/ client/js/) instead of this checkout.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
sib=${SIBLINGS:-$root}
checkout=${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}
if [ -z "${RATTLE:-}" ]; then
    RATTLE=$checkout/build/rattle
    [ -x "$RATTLE" ] || RATTLE=$checkout/build/stage2/rattle
fi
lib=${RATTLE_LIBRARY:-$checkout/library}
out=${OUT:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/features/client_runtime}
node=${NODE:-$(command -v node || true)}
mkdir -p "$out"
echo "rattle: $RATTLE"
echo "siblings from: $sib"

crates=(
    "core=$lib/core/src/lib.rt"
    "os=$lib/os/src/lib.rt,core"
    "access=$lib/access/src/lib.rt,core,os"
    "global=$lib/global/src/lib.rt,core"
    "alloc=$lib/alloc/src/lib.rt,core,global"
    "heap=$lib/heap/src/lib.rt,core,access,os"
    "std=$lib/std/src/lib.rt,core,access,alloc,global,heap,os"
    "cascabel_core=$sib/core/src/lib.rt,core,std"
    "cascabel_json=$sib/json/src/lib.rt,core,std"
    "client_expr=$sib/client/expr/src/lib.rt,core,std,cascabel_core"
    "cascabel_crypto=$sib/crypto/src/lib.rt,core,std"
    "cascabel_flash=$sib/flash/src/lib.rt,core,std,cascabel_core,cascabel_crypto"
    "cascabel_accounts=$sib/accounts/src/lib.rt,core,std,cascabel_crypto"
    "cascabel_csrf=$sib/server/csrf/src/lib.rt,core,std,cascabel_core,cascabel_crypto"
    "shed_media_type=$sib/media_type/src/lib.rt,core,std"
    "cascabel=$sib/server/src/lib.rs,core,std,cascabel_core,cascabel_json,client_expr,cascabel_crypto,cascabel_flash,cascabel_accounts,cascabel_csrf,shed_media_type"
    "client_js=$sib/client/js/src/lib.rt,core,std,cascabel_core,client_expr"
    "client_runtime=$here/src/lib.rs,core,std,cascabel_core,cascabel_json,cascabel,client_expr,client_js"
)
echo "== rattle build --unproved stopwatch"
"$RATTLE" build --unproved ${RATTLE_FLAGS:-} --crate-name stopwatch --output "$out/stopwatch" \
    --library-crates core,os,access,global,alloc,heap,std \
    "${crates[@]}" "stopwatch=$root/examples/stopwatch/src/main.rs,core,std,cascabel_core,cascabel,client_expr,client_runtime"
echo "built $out/stopwatch"

echo "== self-checks (Rattle-built)"
"$out/stopwatch" --self-check
set +e
"$out/stopwatch" --unlinked > "$out/unlinked.log" 2>&1; code=$?
set -e
[ "$code" = 1 ] || { echo "FAIL: stopwatch --unlinked exited $code, expected 1" >&2; cat "$out/unlinked.log" >&2; exit 1; }
grep -q 'island stopwatch uses save_lap (UnknownProcedure)' "$out/unlinked.log" &&
    grep -q 'island stopwatch uses laps (UnknownChannel)' "$out/unlinked.log" &&
    ! grep -q BUG "$out/unlinked.log" || { echo "FAIL: --unlinked output" >&2; cat "$out/unlinked.log" >&2; exit 1; }
echo "stopwatch --unlinked: refused to serve, exit 1: $(grep -c 'link error' "$out/unlinked.log") link errors"
if "$out/stopwatch" --duplicate-island > "$out/duplicate.log" 2>&1; then
    echo "FAIL: stopwatch --duplicate-island exited 0" >&2; exit 1
fi
grep -q 'island "counter" added twice' "$out/duplicate.log" || { echo "FAIL: no duplicate-island panic message" >&2; exit 1; }
echo "stopwatch --duplicate-island: panicked as required"

if [ ! -x "$node" ]; then echo "FAIL: no Node at $node" >&2; exit 1; fi
echo "== node $("$node" --version)"
rt="$here/src/runtime.js"
lines=$(wc -l < "$rt")
[ "$lines" -le 430 ] || { echo "FAIL: runtime.js has $lines lines (budget 430)" >&2; exit 1; }
! grep -v '^ *//' "$rt" | grep -nE '\beval\(|new Function\(|setAttribute\("on' || { echo "FAIL: eval/inline handler in runtime.js" >&2; exit 1; }
echo "runtime.js: $lines lines (budget 430), no eval / new Function / inline handlers"
"$node" --check "$rt"
"$node" -e 'const C = require(process.argv[1]); if (typeof C.listens !== "function" || typeof C._call !== "function" || typeof C._push !== "function") process.exit(1);' "$rt"
echo "runtime.js loads in Node without a DOM; exports listens, _call, _push"
"$node" "$here/test/prim.js" "$rt" "${PRIM_CASES:-1000000}"
for trace in "$here"/test/fixtures/*.trace.json; do
    island=$(basename "$trace" .trace.json); island=${island%%-*}
    "$node" "$here/test/diff.js" "$rt" "$here/test/fixtures/$island.js" "$trace"
done
PORT=${PORT_A:-4721} "$node" "$here/test/rpc.js" "$rt"
PORT=${PORT_B:-4722} "$node" "$here/test/push.js" "$rt" 2> "$out/push.stderr"
# The island file the Rattle-built server serves, replayed against the hand-written trace.
mkdir -p "$out/served"
"$out/stopwatch" --page > "$out/served/page.html"
"$out/stopwatch" --island stopwatch > "$out/served/stopwatch.js"
"$node" --check "$out/served/stopwatch.js"
"$node" "$here/test/diff.js" "$rt" "$out/served/stopwatch.js" "$here/test/fixtures/stopwatch_laps.trace.json"
echo "served stopwatch.js (client_js output) agrees with the hand-written stopwatch_laps trace"
# The §11 differential: client_js's gen_traces (the server evaluator's traces and the compiled
# islands), built here with Rattle from the sibling sources, replayed under this runtime.
echo "== rattle build --unproved gen_traces (client_js lane's tests/gen_traces.rs)"
"$RATTLE" build --unproved ${RATTLE_FLAGS:-} --crate-name gen_traces --output "$out/gen_traces" \
    --library-crates core,os,access,global,alloc,heap,std \
    "${crates[@]:0:7}" "${crates[7]}" "${crates[9]}" "${crates[11]}" "gen_traces=$sib/client/js/tests/gen_traces.rs,core,std,cascabel_core,client_expr,client_js"
rm -rf "$out/traces"; mkdir -p "$out/traces"
"$out/gen_traces" "$out/traces" > /dev/null
for trace in "$out"/traces/*.trace.json; do
    island=$(basename "$trace" .trace.json); island=${island%%-*}
    "$node" "$here/test/diff.js" "$rt" "$out/traces/$island.js" "$trace"
done

if [ "${SKIP_BROWSER:-0}" = 1 ]; then
    echo "SKIPPED (SKIP_BROWSER=1): two_tabs.sh and browser.sh were not run"
else
    echo "== headless Chromium"
    MODE=rattle PORT=${PORT_C:-4723} BIN="$out/stopwatch" OUT="$out/two-tabs" "$here/test/two_tabs.sh"
    OUT="$out" PORT=${PORT_D:-4724} "$here/test/browser.sh"
fi
echo "runtime check: all passed"
