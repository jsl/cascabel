#!/usr/bin/env bash
# The real-Rattle counterpart of ../check-with-rustc.sh: unproved builds (no Bazel, no
# proofs; the type checker, and so linearity, still runs) of
#   1. tests/selfcheck.rs, run;   2. demo/main.rs, run;   3. bench/main.rs, built only;
#   4. broken/early_return.rt, which MUST be refused with exactly three linearity errors.
#
#   RATTLE=/path/to/rattle RATTLE_LIBRARY=/path/to/checkout/rattle/library \
#   OUT=/some/scratch/dir ./check-with-rattle.sh
#
# RATTLE_FLAGS is passed to every build (e.g. "--threads 8" or "-O3").
# Note: in an unproved build, plain-Rattle code (src/lib.rt) has NO run-time bounds or
# overflow checks (see RATTLE-COMPILE.md); the rustc proxy is still the build that turns an
# out-of-bounds index into a panic.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
: "${RATTLE:=${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/build/stage2/rattle}"
: "${RATTLE_LIBRARY:=${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/library}"
: "${OUT:?set OUT to a scratch directory (never inside the Rattle checkout)}"
lib=$RATTLE_LIBRARY
mkdir -p "$OUT"

std_crates=(
    core="$lib/core/src/lib.rt"
    os="$lib/os/src/lib.rt,core"
    access="$lib/access/src/lib.rt,core,os"
    heap="$lib/heap/src/lib.rt,core,access,os"
    global="$lib/global/src/lib.rt,core"
    alloc="$lib/alloc/src/lib.rt,core,global"
    std="$lib/std/src/lib.rt,core,access,alloc,global,heap,os"
)

# build NAME ROOT [EXTRA_CRATE...]: links crate NAME, whose root is ROOT, over std.
build() {
    local name=$1 root=$2
    shift 2
    "$RATTLE" build --unproved ${RATTLE_FLAGS:-} \
        --crate-name "$name" --output "$OUT/$name" \
        --library-crates core,os,access,heap,global,alloc,std \
        "${std_crates[@]}" "$@" "$name=$root"
}

json=(cascabel_json="$here/src/lib.rt,core,std")
build selfcheck "$here/tests/selfcheck.rs,core,std,cascabel_json" "${json[@]}"
"$OUT/selfcheck"
build json_demo "$here/demo/main.rs,core,std,cascabel_json" "${json[@]}"
"$OUT/json_demo"
build bench "$here/bench/main.rs,core,std,cascabel_json" "${json[@]}"

# The broken variant is a library file; a build needs a `main`, so a copy gets one.
cp "$here/broken/early_return.rt" "$OUT/early_return.rt"
printf '\nfn main() {}\n' >> "$OUT/early_return.rt"
if build early_return "$OUT/early_return.rt,core,std" > "$OUT/early_return.log" 2>&1; then
    echo "FAIL: Rattle accepted broken/early_return.rt" >&2
    exit 1
fi
lost=$(grep -c "a value that can't be dropped is lost here" "$OUT/early_return.log" || true)
total=$(grep -c '^error' "$OUT/early_return.log" || true)
if [ "$lost" != 3 ] || [ "$total" != 3 ]; then
    echo "FAIL: expected exactly 3 linearity errors for broken/early_return.rt, got $lost of $total:" >&2
    cat "$OUT/early_return.log" >&2
    exit 1
fi
echo "broken/early_return.rt: refused with exactly 3 linearity errors, as required"
