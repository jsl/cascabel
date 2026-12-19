#!/usr/bin/env bash
# Builds crate `client_wasm` and its test binaries with real Rattle, `rattle build --unproved`
# (no Bazel, no proofs: types and linearity are checked, contracts only layout-checked; plain
# Rattle code has NO run-time bounds or overflow checks in such a build, see
# ../../RATTLE-FINDINGS.md). Every binary is one `rattle build` with every crate from source,
# the shape the per-crate scripts of client/js use. The root build.sh is NOT edited by this
# lane; the CRATES lines to add at merge are in README.md ("Merging").
#
#   ./build.sh [BINARY...]            default: wasm_self_check gen_wtraces (+ interp_diff if
#                                     ../wasm_spec exists)
#   OUT=/some/scratch/dir ./build.sh  default ${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/wasm/wasm/build
#
# RATTLE (default build/rattle of the checkout, else build/stage2/rattle), RATTLE_LIBRARY,
# RATTLE_FLAGS (e.g. -O3, used for interp_diff by check-with-rattle.sh).
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
checkout=${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}
if [ -z "${RATTLE:-}" ]; then
    RATTLE=$checkout/build/rattle
    [ -x "$RATTLE" ] || RATTLE=$checkout/build/stage2/rattle
fi
lib=${RATTLE_LIBRARY:-$checkout/library}
out=${OUT:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/wasm/wasm/build}
mkdir -p "$out"
crates=(
    "core=$lib/core/src/lib.rt"
    "os=$lib/os/src/lib.rt,core"
    "access=$lib/access/src/lib.rt,core,os"
    "global=$lib/global/src/lib.rt,core"
    "alloc=$lib/alloc/src/lib.rt,core,global"
    "heap=$lib/heap/src/lib.rt,core,access,os"
    "std=$lib/std/src/lib.rt,core,access,alloc,global,heap,os"
    "cascabel_core=$root/core/src/lib.rt,core,std"
    "client_expr=$root/client/expr/src/lib.rt,core,std,cascabel_core"
    "client_wasm=$here/src/lib.rt,core,std,cascabel_core,client_expr"
)
spec=$root/client/wasm_spec/src/lib.rs
targets=("$@")
if [ ${#targets[@]} -eq 0 ]; then
    targets=(wasm_self_check gen_wtraces)
    [ -f "$spec" ] && targets+=(interp_diff)
fi
echo "== compiler: $RATTLE"
for t in "${targets[@]}"; do
    extra=()
    deps=core,std,cascabel_core,client_expr,client_wasm
    case $t in
    wasm_self_check) src=$here/tests/self_check.rs ;;
    gen_wtraces)     src=$here/tests/gen_wtraces.rs ;;
    interp_diff)     src=$here/tests/interp_diff.rs; extra=("wasm_spec=$spec,core,std"); deps=$deps,wasm_spec ;;
    *) echo "unknown binary $t" >&2; exit 2 ;;
    esac
    echo "== rattle build --unproved $t"
    "$RATTLE" build --unproved ${RATTLE_FLAGS:-} --crate-name "$t" --output "$out/$t" \
        --library-crates core,os,access,global,alloc,heap,std "${crates[@]}" "${extra[@]}" "$t=$src,$deps"
    echo "built $out/$t"
done
