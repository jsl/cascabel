#!/usr/bin/env bash
# Build fde_d: Rattle crates fcos_native + bench -> imports.o -> C image (engine + shim + ORT) -> rattle link.
# Usage: scripts/build-ffi.sh RATTLE LIBRARY OUT ORT_HEADERS ORT_LIBDIR   (OUT absolute)
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd); c=$here/c
rattle=$1; lib=$2; out=$3; ortinc=$4; ortlib=$5
mkdir -p "$out"; cd "$out"
crates=(
    "core $lib/core/src/lib.rt"
    "os $lib/os/src/lib.rt core"
    "access $lib/access/src/lib.rt core os"
    "global $lib/global/src/lib.rt core"
    "alloc $lib/alloc/src/lib.rt core global"
    "heap $lib/heap/src/lib.rt core access os"
    "std $lib/std/src/lib.rt core access alloc global heap os"
    "fcos_native $here/src/lib.rs core std"
    "fde_d $here/bench/main.rs core std fcos_native"
)
common=(--library-crates core,os,access,global,alloc,heap,std)
declare -A below=(); objects=()
for line in "${crates[@]}"; do
    read -r name root deps <<<"$line"
    ifaces=(); closure=""
    for d in $deps; do ifaces+=(--interface "$out/$d.rti" --codegen-interface "$out/$d.rtc"); closure+=" $d ${below[$d]}"; done
    closure=$(tr ' ' '\n' <<<"$closure" | grep . | sort -u | tr '\n' ' ' || true); below[$name]=$closure
    if [ -f "$out/$name.rto" ] && [[ " core os access global alloc heap std " == *" $name "* ]]; then objects+=("$out/$name.rto"); continue; fi
    "$rattle" interface "${common[@]}" --crate-name "$name" --output "$out/$name.rti" "${ifaces[@]}" "$root"
    "$rattle" codegen-interface "${common[@]}" --crate-name "$name" --output "$out/$name.rtc" "${ifaces[@]}" "$root"
    "$rattle" bodies "${common[@]}" --crate-name "$name" --output "$out/$name.rtb" --export-output "$out/$name.rtg" "${ifaces[@]}" "$root"
    inputs=(); for d in $closure; do inputs+=("$out/$d.rtg"); done
    "$rattle" object "${common[@]}" --crate-name "$name" --output "$out/$name.rto" "$out/$name.rtb" "${inputs[@]}"
    objects+=("$out/$name.rto")
done
"$rattle" imports "${common[@]}" --crate-name fde_d --output "$out/imports.o" "${objects[@]}"
cc -O2 -std=gnu11 -Wall -Wno-unused-result -I "$ortinc" -c "$c/fcos_post.c" -o fcos_post.o
cc -O2 -std=gnu11 -Wall -Wno-unused-result -I "$ortinc" -c "$c/fcos_engine.c" -o fcos_engine.o
cc -O2 -std=gnu11 -Wall -Werror -c "$c/fdr_shim.c" -o fdr_shim.o
cc imports.o fcos_post.o fcos_engine.o fdr_shim.o -L "$ortlib" -l:libonnxruntime.so.1 -lcuda -lm -lpthread -lrt -ldl \
   -Wl,-rpath,"$ortlib" -o image
"$rattle" link --unproved "${common[@]}" --foreign-stack 1048576 --crate-name fde_d --output "$out/fde_d" --image "$out/image" "${objects[@]}"
echo "built $out/fde_d"
