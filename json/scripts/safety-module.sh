#!/bin/bash
# The SAFETY-ONLY variant (not the crate): a copy of src/, specs/, proofs/ with the open
# functional clauses deleted by scripts/safety/strip.py, plus a proved demo program. Its full
# build checks totality, bounds, overflow, linearity-related requires (Stack::finish) and every
# other contract, and gives a verdict for demo.
#   scripts/safety-module.sh ${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/proofs/json/safety
#   cd ${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/proofs/json/safety && bazel build //:cascabel_json //demo
set -eu
here=$(cd "$(dirname "$0")/.." && pwd)
out=${1:?usage: safety-module.sh OUT}
"$here/scripts/proof-module.sh" "$out"
for d in src specs proofs; do rm "$out/$d"; cp -r "$here/$d" "$out/$d"; done
python3 "$here/scripts/safety/strip.py" "$out"
mkdir -p "$out/demo/src" "$out/demo/proofs"
cp "$here/scripts/safety/main.rt" "$out/demo/src/main.rt"
cp "$here/scripts/safety/demo-Lib.antt" "$out/demo/proofs/Lib.antt"
cp "$here/scripts/safety/demo-BUILD.bazel" "$out/demo/BUILD.bazel"
echo "laid out the safety-only variant at $out"
