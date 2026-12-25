#!/usr/bin/env bash
# Fetches the public-domain SQLite amalgamation for scripts/build-ffi.sh and BUILD.bazel, and
# checks it against the size and SHA3-256 that https://www.sqlite.org/download.html publishes
# (its machine-readable "PRODUCT,VERSION,RELATIVE-URL,SIZE-IN-BYTES,SHA3-HASH" lines).
# RUN 2026-12-18 with the defaults below (3.55.0, the current release then; download.html lists
# a hash only for the current release, so the 3.45.1 that the proxy links could not be checked).
# Usage: scripts/fetch-sqlite.sh [DEST] [ZIP_URL SIZE SHA3_256]
#   DEST defaults to sqlite/vendor/ (not committed); pass a scratch folder to keep the tree clean,
#   then point build-ffi.sh at it with SQLITE_AMALGAMATION=DEST/sqlite3.c.
#   Refuses if DEST has another sqlite3.c or sqlite3.h; remove those first to change the version.
#   Downloads into a new folder in FETCH_WORK (default: in the scratch folder), removed at the end.
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
dest=${1:-$here/vendor}
url=${2:-https://www.sqlite.org/2026/sqlite-amalgamation-3550000.zip}
size=${3:-3076745}
want=${4:-d1ae05ff834bde94ce8d795034d3727ea12fae09711b96703539ba580b824214}
work=${FETCH_WORK:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/db/db_sqlite/fetch}
mkdir -p "$work"; work=$(mktemp -d "$(cd "$work" && pwd)/fetch.XXXXXX"); trap 'rm -rf "$work"' EXIT
curl -fsSL -o "$work/sqlite.zip" "$url"
got_size=$(stat -c %s "$work/sqlite.zip")
[ "$got_size" = "$size" ] || { echo "fetch-sqlite: size mismatch: $got_size, expected $size" >&2; exit 1; }
got=$(python3 -I -c 'import hashlib,sys; print(hashlib.sha3_256(open(sys.argv[1],"rb").read()).hexdigest())' "$work/sqlite.zip")
[ "$got" = "$want" ] || { echo "fetch-sqlite: checksum mismatch: $got" >&2; exit 1; }
(cd "$work" && unzip -q sqlite.zip)
mkdir -p "$dest"
for f in sqlite3.c sqlite3.h; do
    if [ -e "$dest/$f" ] || [ -L "$dest/$f" ]; then
        cmp -s "$work"/sqlite-amalgamation-*/"$f" "$dest/$f" || { echo "fetch-sqlite: $dest/$f is another file; remove it to replace it" >&2; exit 1; }
    fi
done
for f in sqlite3.c sqlite3.h; do [ -e "$dest/$f" ] || cp "$work"/sqlite-amalgamation-*/"$f" "$dest/$f"; done
echo "vendored $(grep -m1 '#define SQLITE_VERSION ' "$dest/sqlite3.h") into $dest (size $got_size, sha3-256 $got)"
