#!/usr/bin/env bash
# A rustc PROXY build, NOT a Rattle build (DESIGN.md section 8): builds db_schema with its own
# script, strips this crate's Rattle-only syntax into OUT/db_query-src/ and compiles
# OUT/libdb_query.rlib with rustc. It checks types and logic, nothing about Rattle's rules or proofs.
#
#   scripts/proxy-build.sh OUT
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
out=${1:?usage: proxy-build.sh OUT}
mkdir -p "$out"
out=$(cd "$out" && pwd)
if [ "${CASCABEL_DB_PREBUILT_UPSTREAM:-0}" != "1" ]; then
    bash "$here/../schema/scripts/proxy-build.sh" "$out"
fi
[ -f "$out/libdb_schema.rlib" ] || { echo "proxy-build: missing $out/libdb_schema.rlib" >&2; exit 1; }
rm -rf "$out/db_query-src"
python3 "$here/scripts/proxy_strip.py" "$here/src" "$out/db_query-src"
rustc --edition 2024 --crate-type lib --crate-name db_query -L "$out" \
    --extern db_schema="$out/libdb_schema.rlib" \
    -o "$out/libdb_query.rlib" "$out/db_query-src/lib.rs"
