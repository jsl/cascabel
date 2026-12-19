#!/usr/bin/env bash
# Everything that can be checked for crate `wasm_spec`, with real Rattle (unproved builds):
#   1. ./build.sh: the crate and its three binaries, `rattle build --unproved`;
#   2. wasm_spec_self_check (expected results written out, no Node);
#   3. test/modules.js writes the hand-assembled corpus; test/node_diff.js runs every call
#      under Node's WebAssembly (V8) and under wasm_run and compares results, trap kinds and
#      memory, and checks every refused module against wasm_check and WebAssembly.validate;
#   4. the module bytes pinned in proofs/Examples.antt are the corpus's seed.wasm, ex2.wasm
#      and odd/leb.wasm (so the `refl` examples and the V8 runs are about the same files);
#   5. ./check-specs.sh: the AnTT specs and proofs/Examples.antt with the standalone checker;
#   6. test/antt_diff.js: the AnTT `decode`/`valid`/`instantiate`/`invoke` on the WHOLE corpus,
#      by `refl`, against what wasm_check and wasm_run printed (the twin check of src/lib.rs
#      against specs/*.antt; trap kinds are not compared, the AnTT keeps none).
#
#   OUT=${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/wasm/spec ./check-with-rattle.sh
#
# RATTLE, RATTLE_CHECKOUT, RATTLE_LIBRARY, RATTLE_FLAGS go to build.sh; NODE defaults to
# node; ANTT to the checkout's standalone antt.
# Not covered: proofs (none exist beyond `refl` computations), and the official .wast suite.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
out=${OUT:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/wasm/spec}
node=${NODE:-$(command -v node || true)}
OUT=$out/build "$here/build.sh"
b=$out/build

echo "== self-check (Rattle-built)"
"$b/wasm_spec_self_check"

[ -x "$node" ] || { echo "Node not found at $node: skipped the corpus, the differential and the pinned-bytes check"; exit 1; }
echo "== corpus and differential, node $("$node" --version)"
rm -rf "$out/corpus"
"$node" "$here/test/modules.js" "$out/corpus"
"$node" "$here/test/node_diff.js" "$b/wasm_run" "$b/wasm_check" "$out/corpus"

echo "== the bytes pinned in proofs/Examples.antt"
"$node" -e '
const fs = require("fs");
const text = fs.readFileSync(process.argv[1], "utf8");
const lists = [...text.matchAll(/=\s*((?:\d+ ∷ )+\[\])/g)].map((m) => m[1].split(" ∷ ").slice(0, -1).map(Number));
const want = { seed: "seed.wasm", ex2: "ex2.wasm", leb: "odd/leb.wasm" };
let ok = 0;
for (const [nm, file] of Object.entries(want)) {
  const re = new RegExp("^" + nm + " = ((?:\\d+ ∷ )+\\[\\])", "m");
  const m = text.match(re);
  if (!m) { console.log("FAIL: no `" + nm + " = …` in Examples.antt"); process.exit(1); }
  const pinned = m[1].split(" ∷ ").slice(0, -1).map(Number);
  const actual = [...fs.readFileSync(process.argv[2] + "/" + file)];
  if (pinned.length !== actual.length || pinned.some((x, i) => x !== actual[i])) { console.log("FAIL: " + nm + " differs from " + file); process.exit(1); }
  ok++;
}
console.log("pinned bytes: " + ok + " modules of Examples.antt are byte-identical to the corpus files (" + lists.length + " byte lists in the file)");
' "$here/proofs/Examples.antt" "$out/corpus"

echo "== AnTT"
OUT=$out "$here/check-specs.sh"

echo "== AnTT twin check on the corpus"
antt=${ANTT:-${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/build/cargo/release/antt}
rm -rf "$out/antt-corpus"
"$node" "$here/test/antt_diff.js" "$b/wasm_run" "$b/wasm_check" "$out/corpus" "$out/antt-corpus" "$out/antt-specs" "${ANTT_LIB:-${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/../antt/lib}"
ANTT_CACHE_DIR=${ANTT_CACHE_DIR:-$out/antt-cache} "$antt" check "$out/antt-corpus" > "$out/antt-corpus.log" 2>&1 || true
grep -E "CorpusDiff\.antt: " "$out/antt-corpus.log" | sed -e "s|$out/||" -e 's/ (unchanged since.*/ (cached)/'
grep -qE "CorpusDiff\.antt: [0-9]+ declaration\(s\) admitted(, 0 rejected, 0 with holes| \(unchanged)" "$out/antt-corpus.log" \
    || { echo "FAIL: the AnTT specs disagree with wasm_run/wasm_check (see $out/antt-corpus.log)"; exit 1; }
echo "wasm_spec check: all passed"
