#!/usr/bin/env bash
# Builds tests/admission.rs and runs tests/admission.py against it on one loopback port.
#
#   OUT=/scratch/dir PORT=39255 runtime/dispatch/tests/check-admission.sh
#
# DISPATCH  the dispatch package to build (default: this one). Point it at a patched copy
#           to compare variants with the same driver.
# PORT      fixed loopback port for the fixture (required; no ephemeral listener).
# REPS      number of repetitions to run (default: 1).
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../../.." && pwd)
cd "$root"
: "${PORT:?set PORT to an assigned loopback port}"
export OUT=${OUT:-$root/build}/admission
dispatch=${DISPATCH:-$root/runtime/dispatch}
reps=${REPS:-1}
REUSE=1 ./build.sh server_check
compiler=$(cat "$OUT/rattle.path")
args=()
for crate in core os access heap global alloc std cascabel_core cascabel_json cascabel_ws cascabel_authz cascabel_concurrency client_expr cascabel_crypto cascabel_flash cascabel_accounts cascabel_csrf shed_media_type cascabel; do
    args+=("$crate=$OUT/crates/$crate.rti")
done
"$compiler" build --unproved --crate-name admission_fixture --library-crates core,os,access,global,alloc,heap,std \
    --output "$OUT/admission_fixture" "${args[@]}" \
    "cascabel_dispatch=$dispatch/src/lib.rs,core,std,cascabel,cascabel_concurrency" \
    "admission_fixture=$dispatch/tests/admission.rs,core,std,cascabel,cascabel_dispatch"
python3 -B "$dispatch/tests/admission.py" "$OUT/admission_fixture" "$PORT" "$reps"
