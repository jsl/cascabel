#!/usr/bin/env bash
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
cd "$root"
export OUT=${OUT:-$root/build}/endpoints
REUSE=1 ./build.sh server_check
compiler=$(cat "$OUT/rattle.path")
args=()
for crate in core os access heap global alloc std cascabel_core cascabel_json cascabel_ws cascabel_authz cascabel_concurrency client_expr cascabel_crypto cascabel_flash cascabel_accounts cascabel_csrf shed_media_type cascabel; do
    args+=("$crate=$OUT/crates/$crate.rti")
done
build() {
    "$compiler" build --unproved --crate-name route_check --library-crates core,os,access,global,alloc,heap,std \
        --output "$OUT/route_check" "${args[@]}" \
        cascabel_routes=link/routes/src/lib.rt,core,std \
        cascabel_link=link/routes/web/src/lib.rs,core,std,cascabel,cascabel_routes \
        cascabel_endpoints=link/endpoints/src/lib.rs,core,std,cascabel,cascabel_link \
        "route_check=$1,core,std,cascabel,cascabel_routes,cascabel_link,cascabel_endpoints"
}
build link/endpoints/tests/main.rs
"$OUT/route_check"
if build link/endpoints/tests/wrong.rs >"$OUT/refusal" 2>&1; then exit 1; fi
grep -F 'has no method `form`' "$OUT/refusal"
