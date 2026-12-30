#!/usr/bin/env bash
# The real-Rattle counterpart of check-with-rustc.sh: builds every crate and binary
# with ./build.sh (`rattle build --unproved`), runs every self-check, checks that the
# deliberately broken JSON decoder is refused by linearity, then (if Node is present)
# runs the JavaScript side against the Rattle-built binaries' output: the primitives,
# the escape check, `node --check` on every compiled island, and the differential test.
#
#   OUT=/some/scratch/dir ./check-with-rattle.sh
#
# RATTLE, RATTLE_CHECKOUT, RATTLE_LIBRARY, RATTLE_FLAGS and REUSE go to build.sh.
# NODE defaults to node (the JS checks are skipped without it).
# The live-server checks are separate: live-with-rattle.sh (procedures, the event stream
# and two-tab Chromium for stopwatch and board), server/scripts/smoke-with-rattle.sh (hello),
# examples/stopwatch/smoke-with-rattle.sh; the replay browser test is client/runtime/test/browser.sh.
# WebAssembly client: examples/stopwatch_wasm/smoke-with-rattle.sh, client/shim/test/browser.sh,
# and the per-crate checks client/{wasm_spec,wasm,shim}/check-*.sh (AnTT checks, mutants, the
# bounds-checked rustc proxy). WASM_SEEDS (default "1 2 3") reseeds the random walks of the
# three-way differential test.
#
# LIBRARIES selects which libraries' own checks run (default all; see the libraries section).
# WITH_TLS=1 adds tls/scripts/test-hello-tls.sh (TLS_PORT, default 4711); skipped without cargo.
#
# Not covered by any of this: proofs, contracts (unproved builds only layout-check
# contract text), and run-time bounds/overflow checks in plain-Rattle code (an unproved
# build has none; see RATTLE-FINDINGS.md).
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
out=${OUT:-$here/build}
node=${NODE:-$(command -v node || true)}
export OUT=$out
"$here/build.sh"
[ "${REUSE:-1}" = 1 ] || REUSE=1 "$here/build.sh" core_check concurrency_check > /dev/null   # early_return and probes below link prebuilt crates

echo "== self-checks (Rattle-built)"
"$out/core_check"
"$out/ws_check"
"$out/authz_check"
"$out/config_check" > "$out/config_check.out" && tail -1 "$out/config_check.out"
"$out/concurrency_check"
"$out/json_selfcheck"
"$out/json_demo" > "$out/json_demo.out"
echo "json_demo: $(wc -l < "$out/json_demo.out") lines"
"$out/hello" --self-check
"$out/expr_self_check" --self-check
"$out/js_self_check" "$out"
rm -rf "$out/traces"; mkdir -p "$out/traces"
"$out/gen_traces" "$out/traces" > /dev/null
echo "gen_traces: $(ls "$out/traces"/*.js | wc -l) island files, $(ls "$out/traces"/*.trace.json | wc -l) traces from the server evaluator"
"$out/stopwatch" --self-check
"$out/wasm_spec_self_check"
"$out/wasm_self_check"
"$out/shim_self_check"
"$out/stopwatch_wasm" --self-check
"$out/todo" --self-check
# Islands::add must panic on a duplicate; under Rattle a panic aborts the process.
if { (ulimit -c 0; "$out/stopwatch" --duplicate-island) > "$out/duplicate.log" 2>&1; } 2> /dev/null; then
    echo "FAIL: stopwatch --duplicate-island exited 0" >&2; cat "$out/duplicate.log" >&2; exit 1
fi
grep -q 'island "counter" added twice' "$out/duplicate.log" || { echo "FAIL: no duplicate-island panic message" >&2; exit 1; }
echo "stopwatch --duplicate-island: panicked as required ($(head -c 60 "$out/duplicate.log" | tr '\n' ' ')...)"
# Islands::link must refuse an island whose procedures/channels the router lacks.
set +e; "$out/stopwatch" --unlinked > "$out/unlinked.log" 2>&1; code=$?; set -e
[ "$code" = 1 ] && grep -q 'save_lap (UnknownProcedure)' "$out/unlinked.log" && grep -q 'laps (UnknownChannel)' "$out/unlinked.log" ||
    { echo "FAIL: stopwatch --unlinked (exit $code)" >&2; cat "$out/unlinked.log" >&2; exit 1; }
echo "stopwatch --unlinked: refused to serve, exit 1, $(grep -c 'link error' "$out/unlinked.log") link errors"
"$out/server_check" --self-check
"$out/server_check" --hub-threads
python3 -B "$here/server/scripts/duplex.py" "$out/server_check"
for flag in --duplicate-proc --duplicate-chan; do
    if { (ulimit -c 0; "$out/server_check" $flag) > "$out/dup.log" 2>&1; } 2> /dev/null; then echo "FAIL: server_check $flag did not panic" >&2; exit 1; fi
    grep -q "duplicate" "$out/dup.log" || { echo "FAIL: $flag: no duplicate message" >&2; cat "$out/dup.log" >&2; exit 1; }
    echo "server_check $flag: panicked as required ($(grep -o 'duplicate.*' "$out/dup.log" | head -1))"
done
rm -rf "$out/island"; mkdir -p "$out/island"
"$out/forms_check" "$out/island"
"$out/board" --self-check
"$out/board" --wasm --self-check
"$out/board" --review > "$out/board-review.md"
grep -q '| card | delete |  | yes |' "$out/board-review.md" && grep -q '| STREAM | `cards` | card.view, own account' "$out/board-review.md" ||
    { echo "FAIL: board --review tables" >&2; cat "$out/board-review.md" >&2; exit 1; }
echo "board --review: policy, $(grep -c '^| [A-Z*]' "$out/board-review.md") registration rows, configuration"
# Missing required configuration: the board lists every problem (names, never values) and exits 1.
set +e; env -u SESSION_KEY -u DEMO_PASSWORD SESSION_TTL_SECONDS=0 "$out/board" > "$out/board-noconfig.log" 2>&1; code=$?; set -e
[ "$code" = 1 ] && grep -q 'SESSION_KEY: required secret is not set' "$out/board-noconfig.log" &&
    grep -q 'DEMO_PASSWORD: required secret is not set' "$out/board-noconfig.log" && grep -q 'SESSION_TTL_SECONDS: must be in' "$out/board-noconfig.log" ||
    { echo "FAIL: board without configuration (exit $code)" >&2; cat "$out/board-noconfig.log" >&2; exit 1; }
echo "board without SESSION_KEY/DEMO_PASSWORD: refused to start, exit 1, $(grep -c '^  ' "$out/board-noconfig.log") settings listed"

echo "== access control: what must not compile (authz/broken)"
refuse() {   # FILE PATTERN CRATE...
    local file=$1 pattern=$2; shift 2
    local args=() direct
    for c in core os access heap global alloc std "$@"; do args+=("$c=$out/crates/$c.rti"); done
    direct=$(tr ' ' ',' <<< "$*")
    if "$(cat "$out/rattle.path")" build --unproved --crate-name demo --output "$out/demo" \
        --library-crates core,os,access,heap,global,alloc,std "${args[@]}" "demo=$here/authz/broken/$file,core,std,$direct" > "$out/demo.log" 2>&1; then
        echo "FAIL: Rattle accepted authz/broken/$file" >&2; exit 1
    fi
    [ "$(grep -c '^error' "$out/demo.log")" = 1 ] && grep -qF "$pattern" "$out/demo.log" ||
        { echo "FAIL: authz/broken/$file: expected one error with: $pattern" >&2; cat "$out/demo.log" >&2; exit 1; }
    echo "authz/broken/$file: refused ($(grep -m1 '^error' "$out/demo.log"))"
}
server_crates="cascabel_core cascabel_json cascabel_ws cascabel_authz client_expr cascabel"
refuse show_secret.rs '`Secret` doesn'"'"'t implement `Display`' cascabel_authz
refuse unguarded_builder.rs 'has no member `builder`' $server_crates
refuse no_rule.rs 'has no method `page`' $server_crates
refuse unguarded_handler.rs 'expected `fn(&Cx, &u32, &Allowed)' $server_crates
refuse forge_tenant.rs '`Tenant` has no visible field `account`' $server_crates db_schema db_query db_sqlite db_runtime cascabel_scope

echo "== linearity: json/broken/early_return.rt must be refused"
cp "$here/json/broken/early_return.rt" "$out/early_return.rt"
printf '\nfn main() {}\n' >> "$out/early_return.rt"
if "$(cat "$out/rattle.path")" build --unproved \
    --crate-name early_return --output "$out/early_return" --library-crates core,os,access,heap,global,alloc,std \
    core="$out/crates/core.rti" os="$out/crates/os.rti" access="$out/crates/access.rti" heap="$out/crates/heap.rti" \
    global="$out/crates/global.rti" alloc="$out/crates/alloc.rti" std="$out/crates/std.rti" \
    "early_return=$out/early_return.rt,core,std" > "$out/early_return.log" 2>&1; then
    echo "FAIL: Rattle accepted json/broken/early_return.rt" >&2; exit 1
fi
lost=$(grep -c "a value that can't be dropped is lost here" "$out/early_return.log" || true)
total=$(grep -c '^error' "$out/early_return.log" || true)
[ "$lost" = 3 ] && [ "$total" = 3 ] || { echo "FAIL: expected exactly 3 linearity errors, got $lost of $total" >&2; cat "$out/early_return.log" >&2; exit 1; }
echo "broken/early_return.rt: refused with exactly 3 linearity errors"

echo "== concurrency: what must not compile (concurrency/broken)"
# As in tools/agent/check: one error, whose text has every `// expect:` line of the demo.
refuse_concurrency() {   # FILE
    local file=$1 want pattern
    want=$(sed -n 's|^// expect: *||p' "$here/concurrency/broken/$file")
    [ -n "$want" ] || { echo "FAIL: concurrency/broken/$file has no // expect: line" >&2; exit 1; }
    if "$(cat "$out/rattle.path")" build --unproved --crate-name probe --output "$out/conc_probe" \
        --library-crates core,os,access,heap,global,alloc,std \
        core="$out/crates/core.rti" os="$out/crates/os.rti" access="$out/crates/access.rti" \
        heap="$out/crates/heap.rti" global="$out/crates/global.rti" alloc="$out/crates/alloc.rti" \
        std="$out/crates/std.rti" cascabel_concurrency="$out/crates/cascabel_concurrency.rti" \
        "probe=$here/concurrency/broken/$file,core,std,cascabel_concurrency" > "$out/conc_probe.log" 2>&1; then
        echo "FAIL: Rattle accepted concurrency/broken/$file" >&2; exit 1
    fi
    while IFS= read -r pattern; do
        [ "$(grep -c '^error' "$out/conc_probe.log")" = 1 ] && grep -qF -- "$pattern" "$out/conc_probe.log" ||
            { echo "FAIL: concurrency/broken/$file: expected one error with: $pattern" >&2; cat "$out/conc_probe.log" >&2; exit 1; }
    done <<< "$want"
    echo "concurrency/broken/$file: refused ($(grep -m1 '^error' "$out/conc_probe.log"))"
}
for demo in "$here"/concurrency/broken/*.rt; do
    refuse_concurrency "$(basename "$demo")"
done

echo "== persistence: db/build.sh libs --run (schema, query, runtime self-checks, integration, MemBackend)"
OUT="$out/db" "$here/db/build.sh" libs --run > "$out/db.log" 2>&1 ||
    { echo "FAIL: db/build.sh libs --run (log $out/db.log)" >&2; tail -20 "$out/db.log" >&2; exit 1; }
grep -E 'all passed' "$out/db.log"

echo "== write capability: what must not compile (db/runtime/broken, scope/broken)"
# Each demo names its own expected error (`// expect:`), error count (`// errors:`) and crates
# (`// deps:`), the headers tools/agent/check reads. docs/concurrency.md §7 says what they show.
refuse_demo() {   # PATH (relative to the repository root)
    local file=$1 args=() direct="" c expect errors
    expect=$(sed -n 's|^// expect: *||p' "$here/$file" | head -1)
    errors=$(sed -n 's|^// errors: *||p' "$here/$file" | head -1)
    for c in core os access heap global alloc std; do args+=("$c=$out/crates/$c.rti"); done
    for c in $(sed -n 's|^// deps: *||p' "$here/$file"); do
        case $c in core|std) continue ;; esac
        args+=("$c=$out/crates/$c.rti"); direct+=",$c"
    done
    if "$(cat "$out/rattle.path")" build --unproved --crate-name demo --output "$out/demo" \
        --library-crates core,os,access,heap,global,alloc,std "${args[@]}" "demo=$here/$file,core,std$direct" > "$out/demo.log" 2>&1; then
        echo "FAIL: Rattle accepted $file" >&2; exit 1
    fi
    [ "$(grep -c '^error' "$out/demo.log")" = "${errors:-1}" ] && grep -qF "$expect" "$out/demo.log" ||
        { echo "FAIL: $file: expected ${errors:-1} error(s) with: $expect" >&2; cat "$out/demo.log" >&2; exit 1; }
    echo "$file: refused ($(grep -m1 '^error' "$out/demo.log"))"
}
for demo in "$here"/db/runtime/broken/*.rs "$here"/scope/broken/*.rs; do
    refuse_demo "${demo#"$here"/}"
done

echo "== libraries (docs/libraries.md): each folder's own check-with-rattle.sh, unproved"
# Each library's script builds its crates and binaries, runs its self-checks and USAGE
# example, and checks that every demo in its broken/ is refused with the expected error.
# The verified builds and planted bugs are off here (PROVE=0 PROOF=0 VERIFY=0 MUTATE=0; run
# ./verify.sh and each folder's prove/mutate script for those). Each script also rewrites its
# status.json; that file records the library's last run WITH its verified build, so it is put
# back afterwards and this check leaves the tree unchanged. LIBRARIES (default: all) picks
# some, LIBRARIES=none skips them.
libraries=${LIBRARIES:-crypto observe civil money jobs mail fetch files ratelimit lists pdf xlsx oauth admin flash richtext accounts mfa testkit css}
[ "$libraries" = none ] && libraries=""
for name in $libraries; do
    [ -x "$here/$name/check-with-rattle.sh" ] || { echo "FAIL: no $name/check-with-rattle.sh" >&2; exit 1; }
    mkdir -p "$out/libs"
    cp "$here/$name/status.json" "$out/libs/$name.status.json"
    set +e
    env PROVE=0 PROOF=0 VERIFY=0 MUTATE=0 FAST=1 CASCABEL_AGENT_OUT="$out/libs/$name" OUT="$out/libs/$name" "$here/$name/check-with-rattle.sh" > "$out/libs/$name.log" 2>&1
    code=$?
    set -e
    cp "$out/libs/$name.status.json" "$here/$name/status.json"
    [ "$code" = 0 ] || { echo "FAIL: $name/check-with-rattle.sh exit $code (log $out/libs/$name.log)" >&2; tail -20 "$out/libs/$name.log" >&2; exit 1; }
    echo "$name: passed; last line: $(tail -1 "$out/libs/$name.log" | cut -c1-140)"
done

echo "== bounded body streaming (http/body: unproved build, self-check, TCP backpressure loop on port 39281, demos)"
# Its verified build and planted bugs: tools/agent/check http/body --planted (and ./verify.sh).
set +e
CASCABEL_AGENT_OUT="$out/http-body" "$here/tools/agent/check" "$here/http/body" --fast > "$out/http-body.log" 2>&1
code=$?
set -e
[ "$code" = 0 ] || { echo "FAIL: tools/agent/check http/body --fast exit $code (log $out/http-body.log)" >&2; tail -20 "$out/http-body.log" >&2; exit 1; }
echo "http/body: passed"
echo "== chunked framing (http/stream: unproved build, self-check, test-only TCP loopback on port 39281, demos)"
# Not on any request path (docs/streaming.md §8). Verified build and planted bugs:
# tools/agent/check http/stream --planted (and ./verify.sh).
set +e
CASCABEL_AGENT_OUT="$out/http-stream" "$here/tools/agent/check" "$here/http/stream" --fast > "$out/http-stream.log" 2>&1
code=$?
set -e
[ "$code" = 0 ] || { echo "FAIL: tools/agent/check http/stream --fast exit $code (log $out/http-stream.log)" >&2; tail -20 "$out/http-stream.log" >&2; exit 1; }
echo "http/stream: passed"

echo "== scoped commands (scope/command/check-with-rattle.sh)"
OUT="$out/scope-command" "$here/scope/command/check-with-rattle.sh"

echo "== scoped transactions (scope/rule: the rule, unproved build + self-check + demo; scope/check-with-rattle.sh: memory and SQLite, and PostgreSQL when CASCABEL_PG_HOST is set)"
# The rule's verified build and planted bugs: tools/agent/check scope/rule --planted (and ./verify.sh).
cp "$here/scope/rule/status.json" "$out/scope-rule.status.json"
set +e
CASCABEL_AGENT_OUT="$out/scope-rule" "$here/tools/agent/check" "$here/scope/rule" --fast > "$out/scope-rule.log" 2>&1
code=$?
set -e
cp "$out/scope-rule.status.json" "$here/scope/rule/status.json"
[ "$code" = 0 ] || { echo "FAIL: tools/agent/check scope/rule --fast exit $code (log $out/scope-rule.log)" >&2; tail -20 "$out/scope-rule.log" >&2; exit 1; }
echo "scope/rule: passed"
OUT="$out" "$here/scope/check-with-rattle.sh"

echo "== route linking, command delivery, and bounded dispatch"
OUT="$out" "$here/link/routes/check-with-rattle.sh"
OUT="$out" "$here/link/commands/check-with-rattle.sh"
OUT="$out" "$here/runtime/dispatch/check-with-rattle.sh"
OUT="$out" "$here/runtime/dispatch/check-integrated.sh"
for d in scope/rule scope/command db/query db/schema link/routes link/routes/web link/commands link/commands/jobs runtime/dispatch pdf xlsx money oauth; do
    python3 -B "$here/tools/contracts/lock.py" "$d" --check
done

# Opt-in: the TLS building block (tls/, docs/tls.md): build with rustls linked, the in-memory
# self-check and the live HTTPS checks. It needs cargo, curl, openssl and the crates of
# tls/rust/Cargo.lock in cargo's local registry, and is skipped (not failed) without them.
if [ "${WITH_TLS:-0}" = 1 ]; then
    echo "== tls (WITH_TLS=1)"
    tls_status=0
    OUT=$out "$here/tls/scripts/test-hello-tls.sh" "${TLS_PORT:-4711}" || tls_status=$?
    case $tls_status in
        0) ;;
        3) echo "tls: skipped (no cargo, curl, openssl or crates)" ;;
        *) echo "FAIL: tls/scripts/test-hello-tls.sh (exit $tls_status)" >&2; exit 1 ;;
    esac
fi

if [ ! -x "$node" ]; then
    echo "Node not found at $node: skipped every JavaScript check"
    exit 0
fi
echo "== node $("$node" --version)"
rt="$here/client/runtime/src/runtime.js"
"$out/expr_self_check" --prim-cases "${PRIM_PAIRS:-200000}" > "$out/prim_cases.txt"
"$node" "$here/client/expr/proxy/prim_diff.js" "$out/prim_cases.txt"
"$node" "$here/client/runtime/test/prim.js" "$rt" "${PRIM_CASES:-1000000}"
"$node" "$here/client/js/proxy/escape_check.js" "$out"
for f in "$out"/traces/*.js "$rt"; do "$node" --check "$f"; done
echo "-- differential: server evaluator traces vs compiled islands under runtime.js"
for trace in "$out"/traces/*.trace.json; do
    island=$(basename "$trace" .trace.json); island=${island%%-*}
    "$node" "$here/client/runtime/test/diff.js" "$rt" "$out/traces/$island.js" "$trace"
done
echo "-- runtime fixtures (hand-written traces)"
for trace in "$here"/client/runtime/test/fixtures/*.trace.json; do
    island=$(basename "$trace" .trace.json); island=${island%%-*}
    "$node" "$here/client/runtime/test/diff.js" "$rt" "$here/client/runtime/test/fixtures/$island.js" "$trace"
done
echo "-- hand-written fixture traces against the COMPILED islands"
for trace in "$here"/client/runtime/test/fixtures/{counter,counter-saturate,counter-saturate-low,stopwatch}.trace.json; do
    island=$(basename "$trace" .trace.json); island=${island%%-*}
    "$node" "$here/client/runtime/test/diff.js" "$rt" "$out/traces/$island.js" "$trace"
done
echo "-- decoders: every compiled dec against the server's wire::Record::new verdicts"
for island in stopwatch_laps echo_form feed; do
    "$node" "$here/client/js/proxy/dec_check.js" "$rt" "$out/traces/$island.js" "$out/traces/$island.dec.json"
done
echo "-- the island the Rattle-built stopwatch serves, against the hand-written stopwatch_laps trace"
"$out/stopwatch" --island stopwatch > "$out/served-stopwatch.js"
"$node" "$here/client/runtime/test/diff.js" "$rt" "$out/served-stopwatch.js" "$here/client/runtime/test/fixtures/stopwatch_laps.trace.json"
echo "-- forms: compiled form islands under runtime.js vs the reference client check"
for f in "$out"/island/*.js; do "$node" --check "$f"; done
"$node" "$here/forms/tests/island_diff.js" "$rt" "$out/island"
echo "== WebAssembly client (client/WASM-DESIGN.md)"
"$node" "$here/client/wasm_spec/test/modules.js" "$out/wasm-corpus" > /dev/null
"$node" "$here/client/wasm_spec/test/node_diff.js" "$out/wasm_run" "$out/wasm_check" "$out/wasm-corpus"
"$node" "$here/client/shim/test/budget.js" "$here/client/shim/src/shim.js"
# evaluator vs wasm_spec's reference interpreter vs V8, fixed + old JS-backend + random traces
"$here/client/wasm/test/three_way.sh" "$out" "$out/three-way" ${WASM_SEEDS:-1 2 3}
echo "-- the real shim.js on every compiled module and fixed trace (fake DOM)"
tw=$out/three-way/seed-default
for t in "$tw"/*.wtrace.json; do
    b=$(basename "$t" .wtrace.json)
    w=$("$node" -e 'console.log(JSON.parse(require("fs").readFileSync(process.argv[1])).wasm)' "$t")
    for v in "${w%.wasm}" "${w%.wasm}.rebuild"; do
        [ -f "$tw/$v.wasm" ] || continue
        "$node" "$here/client/shim/test/wdiff.js" "$here/client/shim/src/shim.js" "$tw/$v.wasm" "$t" "$tw/$b.$v.interp.json" > /dev/null
    done
done
echo "shim wdiff: every module x trace of the default set passed"
echo "rattle check: all passed"
