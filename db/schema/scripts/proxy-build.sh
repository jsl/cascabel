#!/usr/bin/env bash
# rustc PROXY build of db_schema (DESIGN.md section 8). NOT a Rattle build: it strips contracts,
# ghost fields and Rattle-only attributes, then compiles the result with rustc. It catches type
# and logic errors only; it says nothing about Rattle's rules or proofs.
#
# Usage: scripts/proxy-build.sh OUT
#   writes OUT/db_schema-src/ (stripped source) and OUT/libdb_schema.rlib
# db_schema has no upstream crate, so there is nothing to build first.
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
out=${1:?usage: proxy-build.sh OUT}
mkdir -p "$out"
rm -rf "$out/db_schema-src"
python3 "$here/scripts/proxy_strip.py" "$here/src" "$out/db_schema-src"
rustc --edition 2024 -O --crate-type lib --crate-name db_schema \
    -o "$out/libdb_schema.rlib" "$out/db_schema-src/lib.rs"
