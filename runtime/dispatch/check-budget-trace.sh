#!/usr/bin/env bash
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
cd "$root"
export OUT=${OUT:-$root/build}/budget-trace
REUSE=1 ./build.sh server_check
compiler=$(cat "$OUT/rattle.path")
args=()
for crate in core os access heap global alloc std cascabel_core cascabel_json cascabel_ws cascabel_authz cascabel_concurrency client_expr cascabel_crypto cascabel_flash cascabel_accounts cascabel_csrf shed_media_type cascabel; do
    args+=("$crate=$OUT/crates/$crate.rti")
done
"$compiler" build --unproved --crate-name budget_trace --library-crates core,os,access,global,alloc,heap,std \
    --output "$OUT/budget_trace" "${args[@]}" \
    cascabel_http_body=http/body/src/lib.rt,core,std \
    cascabel_dispatch=runtime/dispatch/src/lib.rs,core,std,cascabel,cascabel_concurrency \
    budget_trace=runtime/dispatch/tests/budget_trace.rs,core,std,cascabel_http_body,cascabel,cascabel_dispatch
has_port=0
for arg in "$@"; do
    case "$arg" in
        --port|--port=*) has_port=1 ;;
    esac
done
run_args=()
if [ "$has_port" -eq 0 ]; then
    run_args+=(--port "${BUDGET_TRACE_PORT:-0}")
fi
run_args+=("$@")
"$OUT/budget_trace" "${run_args[@]}"
