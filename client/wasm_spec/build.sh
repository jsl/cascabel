#!/usr/bin/env bash
# Builds crate `wasm_spec` and its binaries with real Rattle, `rattle build --unproved`
# (no Bazel, no proofs; types and linearity are checked, contracts are not: see
# ../../RATTLE-FINDINGS.md). Modelled on the root build.sh, whose CRATES table is NOT edited
# by this lane; at merge add to it (README.md, "Merging"):
#     "wasm_spec $here/client/wasm_spec/src/lib.rs core std"
#
#   ./build.sh [BINARY...]          default: every binary below
#   OUT=/some/scratch/dir ./build.sh
#
# RATTLE, RATTLE_CHECKOUT, RATTLE_LIBRARY, RATTLE_FLAGS as in the root build.sh.
# OUT defaults to ${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/wasm/spec/build (never inside the Rattle checkout).
#
# Binaries: wasm_check, wasm_run, wasm_spec_self_check
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
checkout=${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}
if [ -z "${RATTLE:-}" ]; then
    if [ -x "$checkout/build/rattle" ]; then RATTLE=$checkout/build/rattle; else RATTLE=$checkout/build/stage2/rattle; fi
fi
[ -x "$RATTLE" ] || { echo "no Rattle compiler at $RATTLE (set RATTLE)" >&2; exit 2; }
lib=${RATTLE_LIBRARY:-$checkout/library}
out=${OUT:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/wasm/spec/build}
mkdir -p "$out/crates"
LIBRARY_CRATES=core,os,access,heap,global,alloc,std
echo "== compiler: $RATTLE"

# NAME ROOT DIRECT-DEPENDENCY... (a dependency before its users)
CRATES=(
    "core $lib/core/src/lib.rt"
    "os $lib/os/src/lib.rt core"
    "access $lib/access/src/lib.rt core os"
    "heap $lib/heap/src/lib.rt core access os"
    "global $lib/global/src/lib.rt core"
    "alloc $lib/alloc/src/lib.rt core global"
    "std $lib/std/src/lib.rt core access alloc global heap os"
    "wasm_spec $here/src/lib.rs core std"
)
STD_NAMES="core os access heap global alloc std"
declare -A ROOT DEPS CLOSURE
for line in "${CRATES[@]}"; do
    read -r name root deps <<< "$line"
    ROOT[$name]=$root
    DEPS[$name]=${deps:-}
    closure=""
    for d in ${deps:-}; do closure+=" $d ${CLOSURE[$d]}"; done
    CLOSURE[$name]=$(tr ' ' '\n' <<< "$closure" | awk 'NF && !seen[$0]++' | tr '\n' ' ')
done

binary_root() {
    case $1 in
    wasm_check)           echo "$here/tools/wasm_check.rs" ;;
    wasm_run)             echo "$here/tools/wasm_run.rs" ;;
    wasm_spec_self_check) echo "$here/tests/self_check.rs" ;;
    *) return 1 ;;
    esac
}
ALL_BINARIES="wasm_check wasm_run wasm_spec_self_check"

crates=$out/crates
# The interface, bodies and object steps for one crate (as Rattle's bazel/rules.bzl does).
step_crate() {
    local name=$1 d objects=()
    # Match build --unproved while reading source. The final build cannot add checks to a built crate.
    local front=(--lossy-casts "$name")
    [[ " $STD_NAMES " == *" $name "* ]] || front+=(--checks "$name")
    for d in ${DEPS[$name]}; do front+=(--interface "$crates/$d.rti" --codegen-interface "$crates/$d.rtc"); done
    local common=(--library-crates "$LIBRARY_CRATES" --crate-name "$name")
    "$RATTLE" interface "${common[@]}" --output "$crates/$name.rti" --codegen-output "$crates/$name.rtc" "${front[@]}" "${ROOT[$name]}"
    "$RATTLE" bodies "${common[@]}" --output "$crates/$name.rtb" --export-output "$crates/$name.rtg" "${front[@]}" "${ROOT[$name]}"
    if [[ " $STD_NAMES " == *" $name "* ]]; then
        for d in ${CLOSURE[$name]}; do objects+=("$crates/$d.rtb"); done
        "$RATTLE" object "${common[@]}" -O3 --output "$crates/$name.rts" "$crates/$name.rtb" "${objects[@]}"
    else
        for d in ${CLOSURE[$name]}; do objects+=("$crates/$d.rtg"); done
        "$RATTLE" object "${common[@]}" --output "$crates/$name.rts" "$crates/$name.rtb" "${objects[@]}"
    fi
}

targets=("$@")
[ ${#targets[@]} -gt 0 ] || read -r -a targets <<< "$ALL_BINARIES"
for t in "${targets[@]}"; do binary_root "$t" > /dev/null || { echo "unknown binary $t (known: $ALL_BINARIES)" >&2; exit 2; }; done

stamp="$(stat -L -c '%s %Y' "$RATTLE") $RATTLE --lossy-casts $(find "$lib" -name '*.rt' -o -name '*.rs' | sort | xargs cat | cksum)"
if [ "$(cat "$crates/std.stamp" 2>/dev/null)" != "$stamp" ]; then
    echo "== standard library crates (once per compiler and library): $STD_NAMES"
    rm -f "$crates/std.stamp"
    for name in $STD_NAMES; do step_crate "$name"; done
    echo "$stamp" > "$crates/std.stamp"
fi
echo "== crate wasm_spec"
step_crate wasm_spec

for t in "${targets[@]}"; do
    args=()
    for name in core os access heap global alloc std wasm_spec; do args+=("$name=$crates/$name.rti"); done
    echo "== rattle build --unproved $t"
    "$RATTLE" build --unproved ${RATTLE_FLAGS:-} \
        --crate-name "$t" --output "$out/$t" \
        --library-crates "$LIBRARY_CRATES" "${args[@]}" "$t=$(binary_root "$t"),core,std,wasm_spec"
    echo "built $out/$t"
done
