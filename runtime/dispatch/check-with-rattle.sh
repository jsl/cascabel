#!/usr/bin/env bash
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
cd "$root"
out_base=${OUT:-$root/build}
export OUT=$out_base/dispatch-check
REUSE=1 ./build.sh server_check
compiler=$(cat "$OUT/rattle.path")
args=()
for crate in core os access heap global alloc std cascabel_core cascabel_json cascabel_ws cascabel_authz cascabel_concurrency client_expr cascabel_crypto cascabel_flash cascabel_accounts cascabel_csrf shed_media_type cascabel; do
    args+=("$crate=$OUT/crates/$crate.rti")
done
build() {
    "$compiler" build --unproved --crate-name dispatch_check --library-crates core,os,access,global,alloc,heap,std \
        --output "$OUT/dispatch_check" "${args[@]}" \
        cascabel_dispatch=runtime/dispatch/src/lib.rs,core,std,cascabel,cascabel_concurrency \
        "dispatch_check=$1,core,std,cascabel,cascabel_dispatch"
}
build runtime/dispatch/tests/main.rs
"$OUT/dispatch_check"
source runtime/dispatch/tests/refusal.sh
check_refusal lost lost-value
check_refusal twice moved-value
OUT="$out_base" "$root/runtime/dispatch/check-http-conformance.sh"
OUT="$out_base" INCR_PORT_BASE="${INCR_PORT_BASE:-${CONFORMANCE_PORT_BASE:-0}}" "$root/runtime/dispatch/check-incremental-scan.sh"
OUT="$out_base" BUDGET_TRACE_PORT="${BUDGET_TRACE_PORT:-0}" "$root/runtime/dispatch/check-budget-trace.sh"
