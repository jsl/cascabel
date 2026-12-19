#!/usr/bin/env bash
# A PROXY check, not a Rattle build: strips contracts and ghost items from src/lib.rt,
# compiles it with rustc (overflow checks and debug assertions ON, so an overflow or an
# out-of-bounds index that a proof would have to rule out panics instead), and runs the
# self-check corpus in tests/selfcheck.rs. It says nothing about linearity, totality or
# proofs, which only the Rattle compiler checks.
#
#   OUT=/some/scratch/dir ./check-with-rustc.sh
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
out=${OUT:-$here/build/rustc-proxy}
mkdir -p "$out"
python3 "$here/proxy_strip.py" "$here/src/lib.rt" "$out/cascabel_json.rs"
flags=(--edition 2024 -C debug-assertions=on -C overflow-checks=on -C opt-level=1)
rustc "${flags[@]}" --crate-type lib --crate-name cascabel_json \
    -o "$out/libcascabel_json.rlib" "$out/cascabel_json.rs"
rustc "${flags[@]}" --crate-name selfcheck -L "$out" \
    --extern cascabel_json="$out/libcascabel_json.rlib" -o "$out/selfcheck" "$here/tests/selfcheck.rs"
"$out/selfcheck"
rustc "${flags[@]}" --crate-name json_demo -L "$out" \
    --extern cascabel_json="$out/libcascabel_json.rlib" -o "$out/json_demo" "$here/demo/main.rs"
"$out/json_demo"
