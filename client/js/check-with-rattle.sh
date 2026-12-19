#!/usr/bin/env bash
# The real-Rattle counterpart of ./check-with-rustc.sh: unproved builds
# (`rattle build --unproved`: no Bazel, no proofs; the type checker, and so
# linearity, still runs) of cascabel_core + client_expr + client_js with
#   1. proxy/self_check.rs  (push_js_string cases, the Safety statement tested), run;
#   2. tests/gen_traces.rs  (writes NAME.js and *.trace.json into $OUT/traces), run;
# then, if Node is present, the same JavaScript runs as check-with-rustc.sh:
# escape_check.js, `node --check` of every island, the counter's HTML under the
# stub runtime, and the replay of every trace against the stub runtime and
# client/runtime/runtime.js. If REF is set to a directory holding a previous
# run's traces/ (e.g. the rustc proxy's $OUT), every file there is compared
# byte for byte with this run's.
#
#   OUT=${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/next/js/run ./check-with-rattle.sh
#   REF=${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/next/js/ref OUT=... ./check-with-rattle.sh
#   CLIENT_EXPR=/path/to/client_expr/src/lib.rt OUT=... ./check-with-rattle.sh
#
# CLIENT_EXPR selects the client_expr root (default: the repo's ../expr). Until
# the client_expr lane lands DESIGN-SERVER-CALLS.md §2-§3, this crate builds only
# against the stub at ${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/next/js/stub/client_expr (see README).
# With REF, every file of REF/traces must exist here byte-identical; files that
# are new in this run (the procedure/channel islands) are listed, not failed.
# The JavaScript of islands with procedures or channels is also replayed, and
# its validators checked (proxy/dec_check.js); against client/runtime/runtime.js
# only once that file has the DESIGN-SERVER-CALLS.md §4 `P` functions.
#
# RATTLE (default build/rattle, else build/stage2/rattle), RATTLE_LIBRARY and
# RATTLE_FLAGS (e.g. "--threads 8" or -O3) override the defaults.
# Note: plain-Rattle code (src/lib.rt) built unproved has NO run-time bounds or
# overflow checks (see ../RATTLE-COMPILE.md).
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
checkout=${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}
if [ -z "${RATTLE:-}" ]; then
    RATTLE=$checkout/build/rattle
    [ -x "$RATTLE" ] || RATTLE=$checkout/build/stage2/rattle
fi
: "${RATTLE_LIBRARY:=$checkout/library}"
out=${OUT:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/next/js/run}
client_expr=${CLIENT_EXPR:-$root/client/expr/src/lib.rt}
node=${NODE:-$(command -v node || true)}
lib=$RATTLE_LIBRARY
mkdir -p "$out/traces"
echo "rattle: $RATTLE"
echo "client_expr: $client_expr"

crates=(
    "core=$lib/core/src/lib.rt"
    "os=$lib/os/src/lib.rt,core"
    "access=$lib/access/src/lib.rt,core,os"
    "global=$lib/global/src/lib.rt,core"
    "alloc=$lib/alloc/src/lib.rt,core,global"
    "heap=$lib/heap/src/lib.rt,core,access,os"
    "std=$lib/std/src/lib.rt,core,access,alloc,global,heap,os"
    "cascabel_core=$root/core/src/lib.rt,core,std"
    "client_expr=$client_expr,core,std,cascabel_core"
    "client_js=$here/src/lib.rt,core,std,cascabel_core,client_expr"
)
# build NAME ROOT: a binary crate over std and the three Cascabel crates.
build() {
    "$RATTLE" build --unproved ${RATTLE_FLAGS:-} --crate-name "$1" --output "$out/$1" \
        --library-crates core,os,access,global,alloc,heap,std \
        "${crates[@]}" "$1=$2,core,std,cascabel_core,client_expr,client_js"
}
build self_check "$here/proxy/self_check.rs"
build gen_traces "$here/tests/gen_traces.rs"

"$out/self_check" "$out"
"$out/gen_traces" "$out/traces"

if [ -n "${REF:-}" ]; then
    n=0
    for f in "$REF"/traces/*; do
        cmp "$f" "$out/traces/$(basename "$f")"
        n=$((n + 1))
    done
    cmp "$REF/escape_check.js" "$out/escape_check.js"
    echo "ok: all $n files in $REF/traces and escape_check.js are byte-identical in this run"
    for f in "$out"/traces/*; do
        [ -e "$REF/traces/$(basename "$f")" ] || echo "  new in this run: $(basename "$f")"
    done
fi

if [ ! -x "$node" ]; then
    echo "Node not found at $node: skipped the JavaScript runs"
    exit 0
fi
echo "node: $("$node" --version)"
"$node" "$here/proxy/escape_check.js" "$out"
for f in "$out"/traces/*.js; do "$node" --check "$f"; done
echo "counter view at count = 0 under the stub runtime:"
(cd "$out/traces" && "$node" -e '
  globalThis.Cascabel = require(process.argv[1]); require("./counter.js");
  console.log(Cascabel.html("counter", {count: 0}));' "$here/proxy/stub_runtime.js")
t="$out/traces"
for rt in "$here/proxy/stub_runtime.js" "$root/client/runtime/runtime.js"; do
    [ -f "$rt" ] || { echo "skip: no $rt"; continue; }
    echo "replay against $rt:"
    "$node" "$here/proxy/replay.js" "$rt" "$t/counter.js" "$t/counter.trace.json" "$t/counter-saturate.trace.json" "$t/counter-saturate-low.trace.json"
    "$node" "$here/proxy/replay.js" "$rt" "$t/stopwatch.js" "$t/stopwatch.trace.json" "$t/stopwatch-skew.trace.json"
    "$node" "$here/proxy/replay.js" "$rt" "$t/notes.js" "$t/notes.trace.json"
    if ! "$node" -e 'const r = require(process.argv[1]); process.exit(r.prim && r.prim.fint && r.prim.vRec && r.prim.utf8len && r.listens ? 0 : 1)' "$rt"; then
        echo "skip: $rt has no DESIGN-SERVER-CALLS.md §4 prims yet (stopwatch_laps, echo_form, feed not replayed against it)"
        continue
    fi
    for island in stopwatch_laps echo_form feed; do
        "$node" "$here/proxy/replay.js" "$rt" "$t/$island.js" "$t/$island.trace.json"
        "$node" "$here/proxy/dec_check.js" "$rt" "$t/$island.js" "$t/$island.dec.json"
    done
    # client/DESIGN.md §12: form controls and P.path (the runtime's, not the stub's).
    if [ "$rt" = "$root/client/runtime/runtime.js" ]; then
        "$node" "$here/proxy/replay.js" "$rt" "$t/topic_notes.js" "$t/topic_notes.trace.json"
    fi
done
echo "js check: all passed"
