#!/usr/bin/env bash
# Builds the board with its SQLite store (`--feature board/sqlite`, `--feature
# db_sqlite/sqlite`), unproved. `rattle build` cannot join foreign code (cascabel-db
# RATTLE-FINDINGS.md, finding 10), so this takes the per-crate route that cascabel-db's
# build.sh takes: per crate `interface`, `codegen-interface`, `bodies`, `object`; then
# `imports`, `cc` for the image (with the system libsqlite3) and `link --unproved --image`.
#
#   OUT=/some/scratch/dir examples/board/build-sqlite.sh      -> $OUT/board_sqlite
#
# RATTLE, RATTLE_LIBRARY, CASCABEL_DB as for ../../build.sh; LIBSQLITE3 (default
# /usr/lib/x86_64-linux-gnu/libsqlite3.so.0). Runs `board_sqlite --self-check` on a fresh
# database file in $OUT. Writes only under $OUT.
set -euo pipefail
here=$(cd "$(dirname "$0")/../.." && pwd)
checkout=${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}
if [ -z "${RATTLE:-}" ]; then
    if [ -x "$checkout/build/rattle" ]; then RATTLE=$checkout/build/rattle; else RATTLE=$checkout/build/stage2/rattle; fi
fi
lib=${RATTLE_LIBRARY:-$checkout/library}
db=${CASCABEL_DB:-$here/db}
out=${OUT:-$here/build}
case "$out" in /tmp/*|$checkout/*) echo "OUT must not be under /tmp or the Rattle checkout" >&2; exit 2;; esac
so=${LIBSQLITE3:-/usr/lib/x86_64-linux-gnu/libsqlite3.so.0}
[ -f "$so" ] || { echo "missing $so (set LIBSQLITE3)" >&2; exit 2; }
ffi=$out/board-ffi
mkdir -p "$ffi"
LIBRARY_CRATES=core,os,access,global,alloc,heap,std
common=(--library-crates "$LIBRARY_CRATES" --feature db_sqlite/sqlite --feature board/sqlite)

crates=(
    "core $lib/core/src/lib.rt"
    "os $lib/os/src/lib.rt core"
    "access $lib/access/src/lib.rt core os"
    "global $lib/global/src/lib.rt core"
    "alloc $lib/alloc/src/lib.rt core global"
    "heap $lib/heap/src/lib.rt core access os"
    "std $lib/std/src/lib.rt core access alloc global heap os"
    "cascabel_core $here/core/src/lib.rt core std"
    "cascabel_json $here/json/src/lib.rt core std"
    "cascabel_ws $here/ws/src/lib.rt core std"
    "cascabel_authz $here/authz/src/lib.rt core std"
    "cascabel_concurrency $here/concurrency/src/lib.rt core std"
    "cascabel_config $here/config/src/lib.rs core std cascabel_authz"
    "client_expr $here/client/expr/src/lib.rt core std cascabel_core"
    "cascabel_crypto $here/crypto/src/lib.rt core std"
    "cascabel_flash $here/flash/src/lib.rt core std cascabel_core cascabel_crypto"
    "cascabel_accounts $here/accounts/src/lib.rt core std cascabel_crypto"
    "cascabel_csrf $here/server/csrf/src/lib.rt core std cascabel_core cascabel_crypto"
    "shed_media_type $here/media_type/src/lib.rt core std"
    "cascabel $here/server/src/lib.rs core std cascabel_core cascabel_json cascabel_ws cascabel_authz cascabel_concurrency client_expr cascabel_crypto cascabel_flash cascabel_accounts cascabel_csrf shed_media_type"
    "client_js $here/client/js/src/lib.rt core std cascabel_core client_expr"
    "client_runtime $here/client/runtime/src/lib.rs core std cascabel_core cascabel_json cascabel client_expr client_js"
    "client_wasm $here/client/wasm/src/lib.rt core std cascabel_core client_expr"
    "client_shim $here/client/shim/src/lib.rs core std cascabel_core cascabel_json cascabel client_expr client_wasm"
    "db_schema $db/schema/src/lib.rt core std"
    "db_query $db/query/src/lib.rt core std db_schema"
    "db_sqlite $db/sqlite/src/lib.rs core std db_schema db_query"
    "db_runtime $db/runtime/src/lib.rs core std db_schema db_query"
    "cascabel_forms $here/forms/src/lib.rt core std cascabel_core client_expr cascabel db_schema"
    "cascabel_scope_rule $here/scope/rule/src/lib.rt core std db_schema db_query"
    "cascabel_scope $here/scope/src/lib.rs core std cascabel_authz cascabel db_schema db_query db_runtime cascabel_scope_rule"
    "board $here/examples/board/src/main.rs core std cascabel_core cascabel client_expr client_runtime client_shim db_schema db_query db_sqlite db_runtime cascabel_forms cascabel_authz cascabel_config cascabel_scope"
)
declare -A below=()
step() {   # name root deps...
    local name=$1 root=$2; shift 2
    local closure="" d exports=()
    # Match build --unproved while reading source.
    local front=(--lossy-casts "$name")
    [[ ",$LIBRARY_CRATES," == *",$name,"* ]] || front+=(--checks "$name")
    for d in "$@"; do
        front+=(--interface "$ffi/$d.rti" --codegen-interface "$ffi/$d.rtc")
        closure+=" $d ${below[$d]}"
    done
    closure=$(tr ' ' '\n' <<< "$closure" | grep . | sort -u | tr '\n' ' ' || true)
    below[$name]=$closure
    "$RATTLE" interface "${common[@]}" --crate-name "$name" --output "$ffi/$name.rti" "${front[@]}" "$root"
    "$RATTLE" codegen-interface "${common[@]}" --crate-name "$name" --output "$ffi/$name.rtc" "${front[@]}" "$root"
    "$RATTLE" bodies "${common[@]}" --crate-name "$name" --output "$ffi/$name.rtb" --export-output "$ffi/$name.rtg" "${front[@]}" "$root"
    for d in $closure; do exports+=("$ffi/$d.rtg"); done
    "$RATTLE" object "${common[@]}" --crate-name "$name" --output "$ffi/$name.rto" "$ffi/$name.rtb" "${exports[@]}"
}
echo "== per-crate steps (--feature db_sqlite/sqlite --feature board/sqlite), compiler $RATTLE"
objects=()
for line in "${crates[@]}"; do
    read -r name root deps <<< "$line"
    # shellcheck disable=SC2086
    step "$name" "$root" $deps
    objects+=("$ffi/$name.rto")
done
echo "== imports, cc (system $so), link --unproved --image"
"$RATTLE" imports "${common[@]}" --crate-name board --output "$ffi/board.imports.o" "${objects[@]}"
cc "$ffi/board.imports.o" "$here/db/sqlite/c/cascabel_sqlite.c" "$so" -o "$ffi/board.image"
"$RATTLE" link --unproved "${common[@]}" --foreign-stack 1048576 --crate-name board \
    --output "$out/board_sqlite" --image "$ffi/board.image" "${objects[@]}"
chmod +x "$out/board_sqlite"
echo "built $out/board_sqlite ($(stat -c %s "$out/board_sqlite") bytes)"
rm -f "$out/board-selfcheck.sqlite3"*
BOARD_DB=$out/board-selfcheck.sqlite3 "$out/board_sqlite" --self-check
