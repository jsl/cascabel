#!/usr/bin/env bash
# Compiles and runs server/examples/http_migration.rs with the real Rattle compiler
# (unproved: types and linearity only). Modeled on server/check-json-number.sh.
#
#   OUT=/some/scratch/dir ./server/check-http-migration.sh
#
# RATTLE_CHECKOUT, RATTLE, RATTLE_LIBRARY, RATTLE_FLAGS may override defaults.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/.." && pwd)
checkout=${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}
: "${RATTLE:=$checkout/build/rattle}"
: "${RATTLE_LIBRARY:=$checkout/library}"
: "${OUT:?set OUT to a scratch directory (never under /tmp or the Rattle checkout)}"
case "$OUT" in /tmp/*|$checkout/*) echo "OUT must not be under /tmp or the Rattle checkout" >&2; exit 2;; esac
lib=$RATTLE_LIBRARY
mkdir -p "$OUT"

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
    "client_expr=$root/client/expr/src/lib.rt,core,std,cascabel_core"
    "cascabel_crypto=$root/crypto/src/lib.rt,core,std"
    "cascabel_flash=$root/flash/src/lib.rt,core,std,cascabel_core,cascabel_crypto"
    "cascabel_accounts=$root/accounts/src/lib.rt,core,std,cascabel_crypto"
    "cascabel_csrf=$root/server/csrf/src/lib.rt,core,std,cascabel_core,cascabel_crypto"
    "shed_media_type=$root/media_type/src/lib.rt,core,std"
    "cascabel=$here/src/lib.rs,core,std,cascabel_core,cascabel_json,cascabel_ws,cascabel_authz,cascabel_concurrency,client_expr,cascabel_crypto,cascabel_flash,cascabel_accounts,cascabel_csrf,shed_media_type"
)
server_deps=core,std,cascabel_core,cascabel_json,cascabel_ws,cascabel_authz,cascabel_concurrency,client_expr,cascabel_crypto,cascabel_flash,cascabel_accounts,cascabel_csrf,shed_media_type,cascabel

echo "== build http_migration example"
"$RATTLE" build --unproved ${RATTLE_FLAGS:-} --crate-name http_migration_example --output "$OUT/http_migration_example" \
    --library-crates core,os,access,heap,global,alloc,std "${crates[@]}" \
    "http_migration_example=$here/examples/http_migration.rs,$server_deps"

echo "== run http_migration example"
"$OUT/http_migration_example"
echo "http migration check: all passed"
