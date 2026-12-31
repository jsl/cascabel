#!/usr/bin/env bash
# The cascabel_forms lane's check with REAL Rattle, unproved (`rattle build --unproved`: no
# Bazel, no proofs; the type checker, and so linearity and the dialect rules, still runs).
# Every crate is built from source in each `rattle build`, in the order of
# DESIGN-SERVER-CALLS.md §0, plus the external, read-only db_schema.
#
#   OUT=${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/features/cascabel_forms/check ./forms/check-with-rattle.sh
#
# Binaries, each then run:
#   forms_check   (forms/tests/forms_check.rs)   plan/shape/hash checks, the differential test
#                 (reference client check vs Changeset::cast_form + validate, and the island
#                 under client_expr::step), the glue; writes OUT/island/*.js + cases for Node
#   board         (examples/board/src/main.rs)   --self-check (router.handle, no socket)
# then, with Node: forms/tests/island_diff.js runs every compiled island under
# client/runtime/src/runtime.js's primitives and compares with the reference.
#
# CASCABEL_DB   the cascabel-db checkout (default: db/ in this repository)
# BOARD         1 (default) also builds and runs the board example.
# The last line is `forms check: all passed`, or the script exits non-zero.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/.." && pwd)
checkout=${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}
if [ -z "${RATTLE:-}" ]; then
    RATTLE=$checkout/build/rattle
    [ -x "$RATTLE" ] || RATTLE=$checkout/build/stage2/rattle
fi
: "${RATTLE_LIBRARY:=$checkout/library}"
db=${CASCABEL_DB:-$root/db}
out=${OUT:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/features/cascabel_forms/check}
node=${NODE:-$(command -v node || true)}
lib=$RATTLE_LIBRARY
case "$out" in /tmp/*|$checkout/*) echo "OUT must not be under /tmp or the Rattle checkout" >&2; exit 2;; esac
mkdir -p "$out"
echo "rattle: $RATTLE"
echo "db_schema: $db/schema/src/lib.rt (external, read only)"

expr_root=$root/client/expr/src/lib.rt; js_root=$root/client/js/src/lib.rt
echo "client_expr: $expr_root"
echo "client_js: $js_root"

crates=(
    "core=$lib/core/src/lib.rt"
    "os=$lib/os/src/lib.rt,core"
    "access=$lib/access/src/lib.rt,core,os"
    "global=$lib/global/src/lib.rt,core"
    "alloc=$lib/alloc/src/lib.rt,core,global"
    "heap=$lib/heap/src/lib.rt,core,access,os"
    "std=$lib/std/src/lib.rt,core,access,alloc,global,heap,os"
    "cascabel_core=$root/core/src/lib.rt,core,std"
    "cascabel_json=$root/json/src/lib.rt,core,std"
    "cascabel_ws=$root/ws/src/lib.rt,core,std"
    "cascabel_authz=$root/authz/src/lib.rt,core,std"
    "cascabel_concurrency=$root/concurrency/src/lib.rt,core,std"
    "client_expr=$expr_root,core,std,cascabel_core"
    "cascabel_crypto=$root/crypto/src/lib.rt,core,std"
    "cascabel_flash=$root/flash/src/lib.rt,core,std,cascabel_core,cascabel_crypto"
    "cascabel_accounts=$root/accounts/src/lib.rt,core,std,cascabel_crypto"
    "cascabel_csrf=$root/server/csrf/src/lib.rt,core,std,cascabel_core,cascabel_crypto"
    "shed_media_type=$root/media_type/src/lib.rt,core,std"
    "cascabel=$root/server/src/lib.rs,core,std,cascabel_core,cascabel_json,cascabel_ws,cascabel_authz,cascabel_concurrency,client_expr,cascabel_crypto,cascabel_flash,cascabel_accounts,cascabel_csrf,shed_media_type"
    "client_js=$js_root,core,std,cascabel_core,client_expr"
    "db_schema=$db/schema/src/lib.rt,core,std"
    "cascabel_forms=$here/src/lib.rt,core,std,cascabel_core,client_expr,cascabel,db_schema"
)
# build NAME ROOT DEPS: a binary crate over the crates above.
build() {
    echo "== rattle build --unproved $1"
    "$RATTLE" build --unproved ${RATTLE_FLAGS:-} --crate-name "$1" --output "$out/$1" \
        --library-crates core,os,access,global,alloc,heap,std \
        "${crates[@]}" "$1=$2,$3"
}

build forms_check "$here/tests/forms_check.rs" core,std,cascabel_core,client_expr,cascabel,client_js,db_schema,cascabel_forms
rm -rf "$out/island"; mkdir -p "$out/island"
"$out/forms_check" "$out/island"

if [ -x "$node" ]; then
    echo "== node $("$node" --version): compiled islands vs the reference"
    for f in "$out"/island/*.js; do "$node" --check "$f"; done
    "$node" "$here/tests/island_diff.js" "$root/client/runtime/src/runtime.js" "$out/island"
else
    echo "Node not found at $node: SKIPPED the compiled-island differential" >&2
    exit 1
fi

if [ "${BOARD:-1}" = 1 ]; then
    crates+=(
        "cascabel_config=$root/config/src/lib.rs,core,std,cascabel_authz"
        "client_runtime=$root/client/runtime/src/lib.rs,core,std,cascabel_core,cascabel_json,cascabel,client_expr,client_js"
        "client_wasm=$root/client/wasm/src/lib.rt,core,std,cascabel_core,client_expr"
        "client_shim=$root/client/shim/src/lib.rs,core,std,cascabel_core,cascabel_json,cascabel,client_expr,client_wasm"
        "db_query=$db/query/src/lib.rt,core,std,db_schema"
        "db_sqlite=$db/sqlite/src/lib.rs,core,std,db_schema,db_query"
        "db_runtime=$db/runtime/src/lib.rs,core,std,db_schema,db_query"
        "cascabel_scope_rule=$root/scope/rule/src/lib.rt,core,std,db_schema,db_query"
        "cascabel_scope=$root/scope/src/lib.rs,core,std,cascabel_authz,cascabel,db_schema,db_query,db_runtime,cascabel_scope_rule"
    )
    build board "$root/examples/board/src/main.rs" \
        core,std,cascabel_core,cascabel,client_expr,client_runtime,client_shim,db_schema,db_query,db_sqlite,db_runtime,cascabel_forms,cascabel_authz,cascabel_config,cascabel_scope
    "$out/board" --self-check
    "$out/board" --wasm --self-check
fi
echo "forms check: all passed"
