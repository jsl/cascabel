#!/usr/bin/env bash
# PROXY build, not a Rattle build: compiles db_runtime with rustc into OUT/libdb_runtime.rlib.
# It first runs the upstream crate's proxy-build (../query, which builds ../schema), unless
# CASCABEL_DB_PREBUILT_UPSTREAM=1 says OUT already holds libdb_schema.rlib and libdb_query.rlib
# (set by the root check-with-rustc.sh, which builds each crate once, in dependency order).
# Usage: scripts/proxy-build.sh OUT
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
out=${1:?usage: proxy-build.sh OUT}
mkdir -p "$out"
out=$(cd "$out" && pwd)
if [ "${CASCABEL_DB_PREBUILT_UPSTREAM:-0}" != "1" ]; then
    bash "$here/../query/scripts/proxy-build.sh" "$out"
fi
for lib in db_schema db_query; do
    [ -f "$out/lib$lib.rlib" ] || { echo "proxy-build: missing $out/lib$lib.rlib" >&2; exit 1; }
done
rm -rf "$out/db_runtime-src"
python3 "$here/scripts/proxy_strip.py" "$here/src" "$out/db_runtime-src"
rustc --edition 2024 --crate-type lib --crate-name db_runtime -L "$out" \
    --extern db_schema="$out/libdb_schema.rlib" --extern db_query="$out/libdb_query.rlib" \
    -o "$out/libdb_runtime.rlib" "$out/db_runtime-src/lib.rs"
