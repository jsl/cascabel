#!/usr/bin/env bash
# CPU-only lifecycle conformance for fcos_native's retained engine state. No GPU, driver, NVML or ONNX Runtime is
# touched: the unmodified engine sources (c/) are linked against the test double tests/fake/fake_gpu.c.
#   1. tests/lifecycle_test.c (C): plain, ASan+UBSan and TSan builds, each run with --threads.
#   2. With a Rattle checkout: tests/lifecycle/main.rs (fde_life) through the fcos_native crate, byte-compared with
#      the C test's retained output, plus fault-injection runs (FK_FAIL) for typed errors and recovery.
# scripts/test-cpu-lifecycle.sh tests this script: a build step that fails must fail the run.
# Usage: scripts/cpu-lifecycle.sh OUT [RATTLE_CHECKOUT]   (OUT absolute; RATTLE_CHECKOUT holds build/rattle, library/)
#   RATTLE_CHECKOUT may also come from the environment. Prints PASS/FAIL/SKIP lines; exit 0 = no FAIL.
#   Works in a new folder OUT/lifecycle.XXXXXX: removed after a good run, kept after another. Touches nothing else in OUT.
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
out=${1:?usage: cpu-lifecycle.sh OUT [RATTLE_CHECKOUT]}
case $out in /*) ;; *) echo "OUT must be absolute" >&2; exit 2;; esac
rattle_checkout=${2:-${RATTLE_CHECKOUT:-}}
if [ -n "$rattle_checkout" ]; then rattle_checkout=$(cd "$rattle_checkout" && pwd); fi
mkdir -p "$out"; out=$(mktemp -d "$out/lifecycle.XXXXXX")
trap 'status=$?; if [ $status = 0 ]; then rm -rf "$out"; else echo "kept $out"; fi' EXIT
export TMPDIR=$out  # compilers and sanitizers write temporaries here, not /tmp
ptx=$here/kernels/preprocess.ptx
cflags=(-std=gnu11 -Wall -Werror -ffp-contract=off -DFCOS_CPU_TEST_BUILD -I "$here/tests/fake" -I "$here/c")
src=("$here/tests/lifecycle_test.c" "$here/tests/fake/fake_gpu.c" "$here/c/fcos_engine.c" "$here/c/fcos_post.c" "$here/c/fdr_shim.c")
fail=0
(cd "$here/kernels" && sha256sum -c --quiet SHA256SUMS) && echo "PASS kernel digests" || { echo "FAIL kernel digests"; fail=1; }

supports() { cc "$@" -x c -o /dev/null - <<<'int main(void){return 0;}' 2>/dev/null; }
run_c() {  # name, flags...
  local name=$1; shift
  mkdir "$out/c-$name"
  cc "$@" "${cflags[@]}" "${src[@]}" -lm -lpthread -o "$out/c-$name/lifecycle_test"
  if "$out/c-$name/lifecycle_test" "$out/c-$name" "$ptx" --threads > "$out/c-$name/log" 2>&1; then
    echo "PASS C lifecycle ($name): $(tail -1 "$out/c-$name/log" | cut -c1-120)..."
  else
    echo "FAIL C lifecycle ($name), see $out/c-$name/log:"; grep -m5 '^FAIL\|ERROR\|WARNING' "$out/c-$name/log" || true; fail=1
  fi
}
run_c plain -O2 -Wextra
if supports -fsanitize=address,undefined; then run_c asan-ubsan -O1 -g -fsanitize=address,undefined -fno-sanitize-recover=all
else echo "SKIP C lifecycle (asan-ubsan): not supported by cc"; fi
if supports -fsanitize=thread; then run_c tsan -O1 -g -fsanitize=thread
else echo "SKIP C lifecycle (tsan): not supported by cc"; fi
if [ -f "$out/c-plain/c_retained.bin" ] && cmp -s "$out/c-plain/c_retained.bin" "$out/c-plain/c_fresh.bin"; then
  echo "PASS C retained == C fresh ($(wc -c < "$out/c-plain/c_retained.bin") bytes)"
else echo "FAIL C retained != C fresh"; fail=1; fi

if [ -z "$rattle_checkout" ]; then
  echo "SKIP Rattle lifecycle (fde_life): pass RATTLE_CHECKOUT (directory with build/rattle and library/)"
  exit $fail
fi
rattle=$rattle_checkout/build/rattle; lib=$rattle_checkout/library; rb=$out/rattle
mkdir "$rb"  # new: no object of an earlier run can stand in for one that no longer builds
crates=(
  "core $lib/core/src/lib.rt"
  "os $lib/os/src/lib.rt core"
  "access $lib/access/src/lib.rt core os"
  "global $lib/global/src/lib.rt core"
  "alloc $lib/alloc/src/lib.rt core global"
  "heap $lib/heap/src/lib.rt core access os"
  "std $lib/std/src/lib.rt core access alloc global heap os"
  "fcos_native $here/src/lib.rs core std"
  "fde_life $here/tests/lifecycle/main.rs core std fcos_native"
)
library_crates=core,os,access,global,alloc,heap,std
common=(--library-crates "$library_crates")
declare -A below=(); objects=()
# Not as `( ... ) || ...` or in an `if`: bash ignores `set -e` in there, and a failed step would go unnoticed.
set +e
(
  set -e
  cd "$rb"
  for line in "${crates[@]}"; do
    read -r name root deps <<<"$line"
    # Match build --unproved on every step that reads source.
    front=(--lossy-casts "$name")
    [[ ",$library_crates," == *",$name,"* ]] || front+=(--checks "$name")
    closure=""
    for d in $deps; do front+=(--interface "$rb/$d.rti" --codegen-interface "$rb/$d.rtc"); closure+=" $d ${below[$d]}"; done
    closure=$(tr ' ' '\n' <<<"$closure" | grep . | sort -u | tr '\n' ' ' || true); below[$name]=$closure
    "$rattle" interface "${common[@]}" --crate-name "$name" --output "$rb/$name.rti" "${front[@]}" "$root"
    "$rattle" codegen-interface "${common[@]}" --crate-name "$name" --output "$rb/$name.rtc" "${front[@]}" "$root"
    "$rattle" bodies "${common[@]}" --crate-name "$name" --output "$rb/$name.rtb" --export-output "$rb/$name.rtg" "${front[@]}" "$root"
    inputs=(); for d in $closure; do inputs+=("$rb/$d.rtg"); done
    "$rattle" object "${common[@]}" --crate-name "$name" --output "$rb/$name.rto" "$rb/$name.rtb" "${inputs[@]}"
    objects+=("$rb/$name.rto")
  done
  "$rattle" imports "${common[@]}" --crate-name fde_life --output "$rb/imports.o" "${objects[@]}"
  for f in fcos_post fcos_engine fdr_shim; do cc -O2 "${cflags[@]}" -c "$here/c/$f.c" -o "$rb/$f.o"; done
  cc -O2 "${cflags[@]}" -c "$here/tests/fake/fake_gpu.c" -o "$rb/fake_gpu.o"
  cc "$rb/imports.o" "$rb/fcos_post.o" "$rb/fcos_engine.o" "$rb/fdr_shim.o" "$rb/fake_gpu.o" -lm -lpthread -o "$rb/image"
  "$rattle" link --unproved "${common[@]}" --foreign-stack 1048576 --crate-name fde_life --output "$rb/fde_life" --image "$rb/image" "${objects[@]}"
) > "$out/rattle-build.log" 2>&1
built=$?
set -e
if [ $built != 0 ]; then echo "FAIL Rattle build (fde_life), see $out/rattle-build.log"; tail -20 "$out/rattle-build.log"; exit 1; fi
echo "PASS Rattle build (fde_life, unproved)"
d=$out/c-plain
if "$rb/fde_life" "$d/model.fake" "$ptx" "$d/frames-200x120-n6.u8" 200 120 "$rb/rattle_retained.bin" "$rb/rattle_fresh.bin" > "$rb/lifecycle.log" 2>&1; then
  echo "PASS Rattle lifecycle: $(tail -1 "$rb/lifecycle.log")"
else echo "FAIL Rattle lifecycle:"; grep '^FAIL' "$rb/lifecycle.log" || tail -5 "$rb/lifecycle.log"; fail=1; fi
if cmp -s "$rb/rattle_retained.bin" "$d/c_retained.bin" && cmp -s "$rb/rattle_fresh.bin" "$d/c_retained.bin"; then
  echo "PASS Rattle retained == Rattle fresh == C retained ($(wc -c < "$d/c_retained.bin") bytes)"
else echo "FAIL Rattle output differs from the C lifecycle output"; fail=1; fi
# From SetIntraOpNumThreads on: calls about session options and output tensors, whose status is easy to ignore.
for spec in open:CreateSession:1 runtime:Run:1 cuda:cuLaunchKernel:1 open:SetIntraOpNumThreads:1 \
            runtime:GetTensorMutableData:2 runtime:GetTensorElementType:2 runtime:GetDimensionsCount:1 runtime:GetDimensions:3; do
  mode=${spec%%:*}; arm=${spec#*:}; call=${arm%%:*}
  if FK_FAIL=$arm "$rb/fde_life" "$d/model.fake" "$ptx" "$d/frames-200x120-n6.u8" 200 120 --fault "$mode" "$call" > "$rb/fault-$mode-$call.log" 2>&1; then
    echo "PASS Rattle fault $mode (FK_FAIL=$arm): typed error, then recovery"
  else echo "FAIL Rattle fault $mode (FK_FAIL=$arm):"; cat "$rb/fault-$mode-$call.log"; fail=1; fi
done
# Negative control: with nothing armed, a fault run must fail (the checks above are not vacuous).
# It must fail with exit 1 on the check of the error, not in some other way.
control=0; "$rb/fde_life" "$d/model.fake" "$ptx" "$d/frames-200x120-n6.u8" 200 120 --fault runtime GetDimensions > "$rb/fault-control.log" 2>&1 || control=$?
if [ $control = 1 ] && grep -qx 'FAIL GetDimensions failure maps to Runtime(message)' "$rb/fault-control.log"; then
  echo "PASS Rattle fault control: an unarmed fault run fails"
else echo "FAIL Rattle fault control: exit $control with no fault armed:"; cat "$rb/fault-control.log"; fail=1; fi
exit $fail
