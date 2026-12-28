#!/usr/bin/env bash
# A PROXY check, not a Rattle build. It covers every crate and example:
#
#   cascabel_core   core/src/lib.rt        plain Rattle, contracts stripped
#   cascabel_json   json/src/lib.rt        plain Rattle, stripped by json/proxy_strip.py
#   cascabel        server/src/lib.rs      Rust dialect
#   hello           examples/hello         Rust dialect
#   client_expr     client/expr/src        plain Rattle (+ examples.rs, dialect)
#   client_js       client/js/src          plain Rattle
#   client_runtime  client/runtime/src     Rust dialect, embeds runtime.js
#   stopwatch       examples/stopwatch     Rust dialect
#
# It compiles them with rustc (edition 2024) and runs every self-check. If Node
# is present it then runs the JavaScript side: the integer primitives against
# BigInt, the escape check, `node --check` on every compiled island, and the
# differential test (DESIGN.md §9): the traces the server evaluator
# (client_expr::step/render) produced, replayed against the compiled island
# files under runtime.js, plus the runtime's hand-written fixtures.
#
# It says nothing about Rattle's own rules (linearity, #[total], proofs). The
# AnTT specs are checked by client/expr/check-with-rustc.sh,
# client/js/check-specs.sh and the antt projects described in json/DEVELOPMENT.md.
#
#   OUT=/some/scratch/dir ./check-with-rustc.sh
#   NODE=/path/to/node   (default node; skipped if absent)
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
out=${OUT:-$here/build/rustc-proxy}
node=${NODE:-$(command -v node || true)}
mkdir -p "$out"
rc() { rustc --edition 2024 -L "$out" "$@"; }
strip() { python3 "$here/proxy_strip.py" "$1" "$2"; }
echo "== rustc: $(rustc --version)"

# Plain-Rattle crates (stripped).
strip "$here/core/src/lib.rt" "$out/core.rs"
rc --crate-type lib --crate-name cascabel_core -o "$out/libcascabel_core.rlib" "$out/core.rs"
python3 "$here/json/proxy_strip.py" "$here/json/src/lib.rt" "$out/cascabel_json.rs"
rc -C debug-assertions=on -C overflow-checks=on -C opt-level=1 --crate-type lib --crate-name cascabel_json \
    -o "$out/libcascabel_json.rlib" "$out/cascabel_json.rs"
core=(--extern cascabel_core="$out/libcascabel_core.rlib")
json=(--extern cascabel_json="$out/libcascabel_json.rlib")

echo "== cascabel_json"
rc -C debug-assertions=on -C overflow-checks=on -C opt-level=1 "${json[@]}" -o "$out/json_selfcheck" "$here/json/tests/selfcheck.rs"
"$out/json_selfcheck"
rc "${json[@]}" -o "$out/json_demo" "$here/json/demo/main.rs"
"$out/json_demo" > "$out/json_demo.out"

echo "== cascabel (server) + hello"
rc --crate-type lib --crate-name cascabel "${core[@]}" "${json[@]}" -o "$out/libcascabel.rlib" "$here/server/src/lib.rs"
shell=("${core[@]}" "${json[@]}" --extern cascabel="$out/libcascabel.rlib")
rc --crate-name hello "${shell[@]}" -o "$out/hello" "$here/examples/hello/src/main.rs"
"$out/hello" --self-check

echo "== client_expr"
mkdir -p "$out/client_expr-src"
strip "$here/client/expr/src/lib.rt" "$out/client_expr-src/lib.rs"
cp "$here/client/expr/src/examples.rs" "$out/client_expr-src/examples.rs"
rc --crate-type lib --crate-name client_expr "${core[@]}" -o "$out/libclient_expr.rlib" "$out/client_expr-src/lib.rs"
expr=(--extern client_expr="$out/libclient_expr.rlib")
rc "${core[@]}" "${expr[@]}" -o "$out/expr_self_check" "$here/client/expr/tests/self_check.rs"
"$out/expr_self_check" --self-check

echo "== client_js"
strip "$here/client/js/src/lib.rt" "$out/client_js.rs"
rc --crate-type lib --crate-name client_js "${core[@]}" "${expr[@]}" -o "$out/libclient_js.rlib" "$out/client_js.rs"
js=(--extern client_js="$out/libclient_js.rlib")
rc "${core[@]}" "${expr[@]}" "${js[@]}" -o "$out/js_self_check" "$here/client/js/proxy/self_check.rs"
"$out/js_self_check" "$out"
sed 's/^#!\[dialect(Rust)\]//' "$here/client/js/tests/gen_traces.rs" > "$out/gen_traces.rs"
rc "${core[@]}" "${expr[@]}" "${js[@]}" -o "$out/gen_traces" "$out/gen_traces.rs"
rm -rf "$out/traces"; mkdir -p "$out/traces"
"$out/gen_traces" "$out/traces" > /dev/null
echo "gen_traces: $(ls "$out/traces"/*.js | wc -l) island files, $(ls "$out/traces"/*.trace.json | wc -l) traces from the server evaluator"

echo "== client_runtime + stopwatch"
rc --crate-type lib --crate-name client_runtime "${shell[@]}" "${expr[@]}" "${js[@]}" \
    -o "$out/libclient_runtime.rlib" "$here/client/runtime/src/lib.rs"
rc --crate-name stopwatch "${shell[@]}" "${expr[@]}" "${js[@]}" --extern client_runtime="$out/libclient_runtime.rlib" \
    -o "$out/stopwatch" "$here/examples/stopwatch/src/main.rs"
# (stderr: the self-check provokes one expected panic, a duplicate island name)
"$out/stopwatch" --self-check 2> "$out/stopwatch-self-check.stderr"

if [ ! -x "$node" ]; then
    echo "Node not found at $node: skipped every JavaScript check"
    exit 0
fi
echo "== node $("$node" --version)"
rt="$here/client/runtime/runtime.js"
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
echo "proxy check: all passed"
