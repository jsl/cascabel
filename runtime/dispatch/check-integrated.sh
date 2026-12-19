#!/usr/bin/env bash
# Run on a checkout containing the route linker and command delivery packages.
set -euo pipefail
cd "$(dirname "$0")/../.."
export OUT=${OUT:-$PWD/build}/dispatch-integrated
REUSE=1 ./build.sh board
compiler=$(cat "$OUT/rattle.path")
args=()
for crate in core os access heap global alloc std cascabel_core cascabel_json cascabel_ws cascabel_authz cascabel_concurrency client_expr cascabel_crypto cascabel_flash cascabel_accounts cascabel_csrf shed_media_type cascabel db_schema db_query db_runtime db_sqlite cascabel_scope_rule; do
    args+=("$crate=$OUT/crates/$crate.rti")
done
"$compiler" build --unproved --crate-name combined --library-crates core,os,access,global,alloc,heap,std \
    --output "$OUT/combined" "${args[@]}" \
    cascabel_routes=link/routes/src/lib.rt,core,std \
    cascabel_link=link/routes/web/src/lib.rs,core,std,cascabel,cascabel_routes \
    cascabel_command=scope/command/src/lib.rs,core,std,cascabel_authz,db_schema,db_query,db_runtime,cascabel_scope_rule \
    cascabel_delivery=link/commands/src/lib.rs,core,std,cascabel_authz,db_schema,db_query,db_runtime,cascabel_command \
    cascabel_dispatch=runtime/dispatch/src/lib.rs,core,std,cascabel,cascabel_concurrency \
    combined=runtime/dispatch/tests/combined.rs,core,std,cascabel,cascabel_command,cascabel_link,cascabel_delivery,cascabel_dispatch,cascabel_authz,db_schema,db_query,db_runtime,db_sqlite
"$OUT/combined"
