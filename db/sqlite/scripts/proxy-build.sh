#!/usr/bin/env bash
# A rustc PROXY build, NOT a Rattle build (DESIGN.md section 8). Builds db_query (which builds
# db_schema) with its own script, copies this crate's sources through proxy_strip.py into
# OUT/db_sqlite-src/ (the .rs files unchanged; src/ffi.rt with its clauses stripped), and
# compiles OUT/libdb_sqlite.rlib with rustc. It checks types and logic only; it says nothing
# about Rattle's rules. Linking against SQLite happens later, in whatever binary uses the rlib.
#
# c/cascabel_sqlite.c (the C side of src/ffi.rt) is compiled into OUT/libcascabel_sqlite.a and
# BUNDLED into libdb_sqlite.rlib (`-l static=...`), so any rustc link of the rlib gets it with no
# extra argument; such a link still names SQLite itself (the system libsqlite3.so.0, or an
# amalgamation object). Built without sqlite3.h: the C file declares the prototypes it uses.
#
#   scripts/proxy-build.sh OUT
#
# The proxy always turns on `feature = "sqlite"` (the SQLite backend), as build-ffi.sh does.
#
# CASCABEL_DB_PREBUILT_UPSTREAM=1 says OUT already holds libdb_schema.rlib and libdb_query.rlib
# (set by the root check-with-rustc.sh, which builds each crate once, in dependency order).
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
rm -rf "$out/db_sqlite-src"
python3 "$here/scripts/proxy_strip.py" "$here/src" "$out/db_sqlite-src"
cc -O2 -Wall -Werror -c "$here/c/cascabel_sqlite.c" -o "$out/cascabel_sqlite.o"
rm -f "$out/libcascabel_sqlite.a"
ar rcs "$out/libcascabel_sqlite.a" "$out/cascabel_sqlite.o"
rustc --edition 2024 -O --crate-type lib --crate-name db_sqlite -L "$out" --cfg 'feature="sqlite"' \
    -L "native=$out" -l static=cascabel_sqlite \
    --extern db_schema="$out/libdb_schema.rlib" --extern db_query="$out/libdb_query.rlib" \
    -o "$out/libdb_sqlite.rlib" "$out/db_sqlite-src/lib.rs"
