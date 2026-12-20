#!/usr/bin/env bash
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
cd "$root"
export OUT=${OUT:-$root/build}/dispatch-check
REUSE=1 ./build.sh server_check
compiler=$(cat "$OUT/rattle.path")
args=()
for crate in core os access heap global alloc std cascabel_core cascabel_json cascabel_ws cascabel_authz cascabel_concurrency client_expr cascabel_crypto cascabel_flash cascabel_accounts cascabel_csrf shed_media_type cascabel; do
    args+=("$crate=$OUT/crates/$crate.rti")
done
"$compiler" build --unproved --crate-name http_conformance --library-crates core,os,access,global,alloc,heap,std \
    --output "$OUT/http_conformance" "${args[@]}" \
    cascabel_dispatch=runtime/dispatch/src/lib.rs,core,std,cascabel,cascabel_concurrency \
    http_conformance=runtime/dispatch/tests/http_conformance.rs,core,std,cascabel_core,cascabel_json,cascabel,cascabel_dispatch
has_port_base=0
for arg in "$@"; do
    case "$arg" in
        --port-base|--port-base=*) has_port_base=1 ;;
    esac
done
run_args=()
if [ "$has_port_base" -eq 0 ]; then
    run_args+=(--port-base "${CONFORMANCE_PORT_BASE:-0}")
fi
run_args+=("$@")
"$OUT/http_conformance" "${run_args[@]}"
