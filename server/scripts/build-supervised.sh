#!/usr/bin/env bash
# Builds `server_boom` (`server/check/main.rs` with `--feature cascabel/supervise`) via
# the per-crate route (`imports`, `cc`, `link --unproved --image`) so `serve_supervised`
# can call libc's `fork` and `waitpid`.
#
#   OUT=${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/server-reactor/out ./server/scripts/build-supervised.sh
#
# Writes only under $OUT; never /tmp or the Rattle checkout.
set -euo pipefail
here=$(cd "$(dirname "$0")/../.." && pwd)
checkout=${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}
if [ -z "${RATTLE:-}" ]; then
    if [ -x "$checkout/build/rattle" ]; then RATTLE=$checkout/build/rattle; else RATTLE=$checkout/build/stage2/rattle; fi
fi
[ -x "$RATTLE" ] || { echo "no Rattle compiler at $RATTLE (set RATTLE)" >&2; exit 2; }
lib=${RATTLE_LIBRARY:-$checkout/library}
out=${OUT:-$here/build}
case "$out" in /tmp/*|$checkout/*) echo "OUT must not be under /tmp or the Rattle checkout" >&2; exit 2;; esac
ffi=$out/server-supervised-ffi
mkdir -p "$ffi"
lib_crates=core,os,access,global,alloc,heap,std
common=(--library-crates "$lib_crates" --feature cascabel/supervise --feature server_boom/supervise)

crates=(
    "core $lib/core/src/lib.rt"
    "os $lib/os/src/lib.rt core"
    "access $lib/access/src/lib.rt core os"
    "global $lib/global/src/lib.rt core"
    "alloc $lib/alloc/src/lib.rt core global"
    "heap $lib/heap/src/lib.rt core access os"
    "std $lib/std/src/lib.rt core access alloc global heap os"
    "cascabel_core $here/core/src/lib.rt core std"
    "cascabel_json $here/json/src/lib.rt core std"
    "cascabel_ws $here/ws/src/lib.rt core std"
    "cascabel_authz $here/authz/src/lib.rt core std"
    "cascabel_concurrency $here/concurrency/src/lib.rt core std"
    "client_expr $here/client/expr/src/lib.rt core std cascabel_core"
    "cascabel_crypto $here/crypto/src/lib.rt core std"
    "cascabel_flash $here/flash/src/lib.rt core std cascabel_core cascabel_crypto"
    "cascabel_accounts $here/accounts/src/lib.rt core std cascabel_crypto"
    "cascabel_csrf $here/server/csrf/src/lib.rt core std cascabel_core cascabel_crypto"
    "shed_media_type $here/media_type/src/lib.rt core std"
    "cascabel $here/server/src/lib.rs core std cascabel_core cascabel_json cascabel_ws cascabel_authz cascabel_concurrency client_expr cascabel_crypto cascabel_flash cascabel_accounts cascabel_csrf shed_media_type"
    "server_boom $here/server/check/main.rs core std cascabel_core cascabel_json client_expr cascabel"
)
declare -A below=()
step() {   # name root deps...
    local name=$1 root=$2; shift 2
    # The separate codegen-interface step reads source too.
    local front=(--lossy-casts "$name") closure="" d exports=()
    [[ ",$lib_crates," == *",$name,"* ]] || front+=(--checks "$name")
    for d in "$@"; do
        front+=(--interface "$ffi/$d.rti" --codegen-interface "$ffi/$d.rtc")
        closure+=" $d ${below[$d]}"
    done
    closure=$(tr ' ' '\n' <<< "$closure" | grep . | sort -u | tr '\n' ' ' || true)
    below[$name]=$closure
    "$RATTLE" interface "${common[@]}" --crate-name "$name" --output "$ffi/$name.rti" "${front[@]}" "$root"
    "$RATTLE" codegen-interface "${common[@]}" --crate-name "$name" --output "$ffi/$name.rtc" "${front[@]}" "$root"
    "$RATTLE" bodies "${common[@]}" --crate-name "$name" --output "$ffi/$name.rtb" --export-output "$ffi/$name.rtg" "${front[@]}" "$root"
    for d in $closure; do exports+=("$ffi/$d.rtg"); done
    "$RATTLE" object "${common[@]}" --crate-name "$name" --output "$ffi/$name.rto" "$ffi/$name.rtb" "${exports[@]}"
}
echo "== per-crate steps (--feature cascabel/supervise), compiler $RATTLE"
objects=()
for line in "${crates[@]}"; do
    read -r name root deps <<< "$line"
    # shellcheck disable=SC2086
    step "$name" "$root" $deps
    objects+=("$ffi/$name.rto")
done
echo "== imports, cc, link --unproved --image"
"$RATTLE" imports "${common[@]}" --crate-name server_boom --output "$ffi/server_boom.imports.o" "${objects[@]}"
cc "$ffi/server_boom.imports.o" -o "$ffi/server_boom.image"
"$RATTLE" link --unproved "${common[@]}" --crate-name server_boom \
    --output "$out/server_boom" --image "$ffi/server_boom.image" "${objects[@]}"
chmod +x "$out/server_boom"
echo "built $out/server_boom ($(stat -c %s "$out/server_boom") bytes)"
