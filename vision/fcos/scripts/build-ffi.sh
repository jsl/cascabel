#!/usr/bin/env bash
# Build fde_d: Rattle crates fcos_native + bench -> imports.o -> C image (engine + shim + ORT) -> rattle link.
# Usage: scripts/build-ffi.sh RATTLE LIBRARY OUT ORT_INCLUDE ORT_LIBDIR   (OUT absolute)
# Builds everything from nothing in a new folder OUT/build.XXXXXX, which it removes at the end. In OUT it writes only
# fde_d and fde_d.inputs, together and only after a good build; a refused or failed build leaves an earlier pair as it
# was. It touches nothing else in OUT, and does not replace an fde_d that has no fde_d.inputs beside it.
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd); c=$here/c
rattle=$(realpath "$1"); lib=$(realpath "$2"); out=$3
case $out in /*) ;; *) echo "OUT must be absolute" >&2; exit 2;; esac
ortinc=$(cd "$4" && pwd); ortlib=$(cd "$5" && pwd)  # absolute: this script changes folder before it compiles
"$here/scripts/check-ort-headers.sh" "$ortinc"  # never the tests/fake test double
mkdir -p "$out"; dest=$(cd "$out" && pwd)
if [ -e "$dest/fde_d" ] || [ -L "$dest/fde_d" ]; then
    [ -f "$dest/fde_d" ] && [ ! -L "$dest/fde_d" ] && [ -f "$dest/fde_d.inputs" ] ||
        { echo "REFUSED: $dest/fde_d exists and is not from this script (a link, or no fde_d.inputs beside it)" >&2; exit 2; }
elif [ -e "$dest/fde_d.inputs" ] || [ -L "$dest/fde_d.inputs" ]; then
    echo "REFUSED: $dest/fde_d.inputs exists without the fde_d that it belongs to" >&2; exit 2
fi
[ ! -L "$dest/fde_d.inputs" ] || { echo "REFUSED: $dest/fde_d.inputs is a link" >&2; exit 2; }
out=$(mktemp -d "$dest/build.XXXXXX"); trap 'rm -rf "$out"' EXIT
cd "$out"
sources=$("$here/scripts/inputs.sh" "$ortinc")  # before anything reads them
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
    "$rattle" interface "${common[@]}" --crate-name "$name" --output "$out/$name.rti" "${front[@]}" "$root"
    "$rattle" codegen-interface "${common[@]}" --crate-name "$name" --output "$out/$name.rtc" "${front[@]}" "$root"
    "$rattle" bodies "${common[@]}" --crate-name "$name" --output "$out/$name.rtb" --export-output "$out/$name.rtg" "${front[@]}" "$root"
    inputs=(); for d in $closure; do inputs+=("$out/$d.rtg"); done
    "$rattle" object "${common[@]}" --crate-name "$name" --output "$out/$name.rto" "$out/$name.rtb" "${inputs[@]}"
    objects+=("$out/$name.rto")
done
"$rattle" imports "${common[@]}" --crate-name fde_d --output "$out/imports.o" "${objects[@]}"
cc -O2 -std=gnu11 -Wall -Wno-unused-result -ffp-contract=off -I "$ortinc" -c "$c/fcos_post.c" -o fcos_post.o
cc -O2 -std=gnu11 -Wall -Wno-unused-result -I "$ortinc" -c "$c/fcos_engine.c" -o fcos_engine.o
cc -O2 -std=gnu11 -Wall -Werror -c "$c/fdr_shim.c" -o fdr_shim.o
cc imports.o fcos_post.o fcos_engine.o fdr_shim.o -L "$ortlib" -l:libonnxruntime.so.1 -lcuda -lm -lpthread -lrt -ldl \
   -Wl,-rpath,"$ortlib" -o image
"$rattle" link --unproved "${common[@]}" --foreign-stack 1048576 --crate-name fde_d --output "$out/fde_d" --image "$out/image" "${objects[@]}"
if [ "$("$here/scripts/inputs.sh" "$ortinc")" != "$sources" ]; then
    echo "REFUSED: a source changed during the build" >&2; exit 1
fi
{ printf '%s\n' "$sources"; sha256sum fde_d; } > fde_d.inputs
mv -f fde_d "$dest/fde_d"; mv -f fde_d.inputs "$dest/fde_d.inputs"  # gpu-check.sh refuses a pair that does not match
echo "built $dest/fde_d"
