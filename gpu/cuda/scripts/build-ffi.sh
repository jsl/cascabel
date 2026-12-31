#!/usr/bin/env bash
# Build gpu_cuda_check (unproved): Rattle crates -> imports.o -> dynamic C image (dlopens libcuda.so.1)
# -> rattle link --unproved. Same steps as Cascabel db/sqlite/scripts/build-ffi.sh.
# Usage: scripts/build-ffi.sh RATTLE_BINARY RATTLE_LIBRARY OUT_DIR   (MODE=dev|o3)
# REUSE_STD trusts existing objects. Use a fresh OUT_DIR if the compiler or flags change.
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
rattle=${1:?rattle binary}; lib=${2:?rattle library dir}; out=${3:?output dir}
mode=${MODE:-dev}
mkdir -p "$out"; cd "$out"
crates=(
    "core $lib/core/src/lib.rt"
    "os $lib/os/src/lib.rt core"
    "access $lib/access/src/lib.rt core os"
    "global $lib/global/src/lib.rt core"
    "alloc $lib/alloc/src/lib.rt core global"
    "heap $lib/heap/src/lib.rt core access os"
    "std $lib/std/src/lib.rt core access alloc global heap os"
    "gpu_cuda $here/src/lib.rs core std"
    "gpu_cuda_check $here/check/src/main.rs core std gpu_cuda"
)
library_crates=core,os,access,global,alloc,heap,std
common=(--library-crates "$library_crates")
declare -A below=(); objects=()
for line in "${crates[@]}"; do
    read -r name root deps <<<"$line"
    # Match build --unproved on every step that reads source.
    front=(--lossy-casts "$name")
    [[ ",$library_crates," == *",$name,"* ]] || front+=(--checks "$name")
    closure=""
    for d in $deps; do front+=(--interface "$out/$d.rti" --codegen-interface "$out/$d.rtc"); closure+=" $d ${below[$d]}"; done
    closure=$(tr ' ' '\n' <<<"$closure" | grep . | sort -u | tr '\n' ' ' || true); below[$name]=$closure
    if [ -n "${REUSE_STD:-}" ] && [ -f "$out/$name.rto" ] && [[ ",$library_crates," == *",$name,"* ]]; then objects+=("$out/$name.rto"); continue; fi
    "$rattle" interface "${common[@]}" --crate-name "$name" --output "$out/$name.rti" "${front[@]}" "$root"
    "$rattle" codegen-interface "${common[@]}" --crate-name "$name" --output "$out/$name.rtc" "${front[@]}" "$root"
    "$rattle" bodies "${common[@]}" --crate-name "$name" --output "$out/$name.rtb" --export-output "$out/$name.rtg" "${front[@]}" "$root"
    inputs=()
    if [ "$mode" = dev ]; then
        for d in $closure; do inputs+=("$out/$d.rtg"); done
        "$rattle" object "${common[@]}" --crate-name "$name" --output "$out/$name.rto" "$out/$name.rtb" "${inputs[@]}"
    else
        for d in $closure; do inputs+=("$out/$d.rtb"); done
        "$rattle" object "${common[@]}" -O3 --crate-name "$name" --output "$out/$name.rto" "$out/$name.rtb" "${inputs[@]}"
    fi
    objects+=("$out/$name.rto")
done
"$rattle" imports "${common[@]}" --crate-name gpu_cuda_check --output "$out/imports.o" "${objects[@]}"
cc -O2 -Wall -Werror -c "$here/c/rattle_cuda.c" -o "$out/rattle_cuda.o"
cc "$out/imports.o" "$out/rattle_cuda.o" -ldl -lpthread -o "$out/image"
"$rattle" link --unproved "${common[@]}" --foreign-stack 1048576 --crate-name gpu_cuda_check \
    --output "$out/gpu_cuda_check" --image "$out/image" "${objects[@]}"
chmod +x "$out/gpu_cuda_check"
echo "built $out/gpu_cuda_check"
