#!/usr/bin/env bash
# A PROXY check, not a Rattle build. Strips contracts and ghost fields from
# cascabel_core and client_js (../../proxy_strip.py), compiles them with rustc
# together with the real client_expr (client/expr), or with CLIENT_EXPR=stub
# with proxy/client_expr_stub.rs, an independent second evaluator written by
# this lane (its traces were byte-identical to the real crate's; stopwatch.js has since drifted in
# node numbering only, see ../RATTLE-COMPILE.md), then:
#   1. runs proxy/self_check (push_js_string cases + the Safety statement, tested);
#   2. runs tests/gen_traces.rs, writing NAME.js and *.trace.json into $OUT/traces;
#   3. if Node is present: loads the escape literal, prints the counter's HTML
#      through proxy/stub_runtime.js, and replays every trace against both the
#      stub runtime and (if present) client/runtime/runtime.js.
# It says nothing about Rattle's own rules or the proofs.
#
#   OUT=${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/client-js ./check-with-rustc.sh
#   CLIENT_EXPR=stub OUT=${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/client-js-stub ./check-with-rustc.sh   # against the stub
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
out=${OUT:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/client-js}
node=${NODE:-$(command -v node || true)}
mkdir -p "$out" "$out/traces"

python3 "$root/proxy_strip.py" "$root/core/src/lib.rt" "$out/core.rs"
rustc --edition 2024 --crate-type lib --crate-name cascabel_core -o "$out/libcascabel_core.rlib" "$out/core.rs" 2>"$out/core.warnings" \
    || { cat "$out/core.warnings"; exit 1; }

if [ "${CLIENT_EXPR:-real}" = real ]; then
    # Read-only use of the sibling crate: stripped copy plus its examples module, in $OUT.
    mkdir -p "$out/expr-src"
    python3 "$root/proxy_strip.py" "$root/client/expr/src/lib.rt" "$out/expr-src/lib.rs"
    cp "$root/client/expr/src/examples.rs" "$out/expr-src/examples.rs"
    expr_src="$out/expr-src/lib.rs"
    echo "client_expr: REAL crate (stripped) from client/expr/src/lib.rt"
else
    expr_src="$here/proxy/client_expr_stub.rs"
    echo "client_expr: STUB proxy/client_expr_stub.rs"
fi
rustc --edition 2024 --crate-type lib --crate-name client_expr -L "$out" \
    --extern cascabel_core="$out/libcascabel_core.rlib" -o "$out/libclient_expr.rlib" "$expr_src"

python3 "$root/proxy_strip.py" "$here/src/lib.rt" "$out/client_js.rs"
rustc --edition 2024 --crate-type lib --crate-name client_js -L "$out" \
    --extern cascabel_core="$out/libcascabel_core.rlib" --extern client_expr="$out/libclient_expr.rlib" \
    -o "$out/libclient_js.rlib" "$out/client_js.rs"

externs=(-L "$out" --extern cascabel_core="$out/libcascabel_core.rlib"
         --extern client_expr="$out/libclient_expr.rlib" --extern client_js="$out/libclient_js.rlib")
rustc --edition 2024 "${externs[@]}" -o "$out/self_check" "$here/proxy/self_check.rs"
# The Rust-dialect attribute is Rattle's; rustc does not know it. (gen_traces.rs no longer
# carries it, since real Rattle refuses it in a .rs file; the sed is kept as a guard.)
sed 's/^#!\[dialect(Rust)\]//' "$here/tests/gen_traces.rs" > "$out/gen_traces.rs"
rustc --edition 2024 "${externs[@]}" -o "$out/gen_traces" "$out/gen_traces.rs"

"$out/self_check" "$out"
"$out/gen_traces" "$out/traces"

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
done
