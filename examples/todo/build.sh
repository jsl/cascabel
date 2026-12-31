#!/usr/bin/env bash
# Builds examples/todo with real Rattle (`rattle build --unproved`, in-memory store).
#
#   OUT=${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/todo-example/out ./examples/todo/build.sh
#
# RATTLE, RATTLE_CHECKOUT, RATTLE_LIBRARY, CASCABEL_DB, RATTLE_FLAGS, REUSE as for ../../build.sh.
# Writes only under $OUT (default ./build); never /tmp or the Rattle checkout.
set -euo pipefail
here=$(cd "$(dirname "$0")/../.." && pwd)
checkout=${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}
if [ -z "${RATTLE:-}" ]; then
    if [ -x "$checkout/build/rattle" ]; then RATTLE=$checkout/build/rattle; else RATTLE=$checkout/build/stage2/rattle; fi
fi
[ -x "$RATTLE" ] || { echo "no Rattle compiler at $RATTLE (set RATTLE)" >&2; exit 2; }
lib=${RATTLE_LIBRARY:-$checkout/library}
db=${CASCABEL_DB:-$here/db}
out=${OUT:-$here/build}
reuse=${REUSE:-1}
case "$out" in /tmp/*|$checkout/*) echo "OUT must not be under /tmp or the Rattle checkout" >&2; exit 2;; esac
mkdir -p "$out"
LIBRARY_CRATES=core,os,access,heap,global,alloc,std

CRATES=(
    "core $lib/core/src/lib.rt"
    "os $lib/os/src/lib.rt core"
    "access $lib/access/src/lib.rt core os"
    "heap $lib/heap/src/lib.rt core access os"
    "global $lib/global/src/lib.rt core"
    "alloc $lib/alloc/src/lib.rt core global"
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
    "db_schema $db/schema/src/lib.rt core std"
    "db_query $db/query/src/lib.rt core std db_schema"
    "db_sqlite $db/sqlite/src/lib.rs core std db_schema db_query"
    "db_runtime $db/runtime/src/lib.rs core std db_schema db_query"
    "cascabel_forms $here/forms/src/lib.rt core std cascabel_core client_expr cascabel db_schema"
    "client_wasm $here/client/wasm/src/lib.rt core std cascabel_core client_expr"
    "client_shim $here/client/shim/src/lib.rs core std cascabel_core cascabel_json cascabel client_expr client_wasm"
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

crates=$out/crates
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

echo "== compiler: $RATTLE"
if [ "$reuse" = 1 ]; then
    mkdir -p "$crates"
    stamp="$(stat -L -c '%s %Y' "$RATTLE") $RATTLE --lossy-casts $(find "$lib" -name '*.rt' -o -name '*.rs' | sort | xargs cat | cksum)"
    if [ "$(cat "$crates/std.stamp" 2>/dev/null)" != "$stamp" ]; then
        echo "== standard library crates: $STD_NAMES"
        rm -f "$crates/std.stamp"
        for name in $STD_NAMES; do step_crate "$name"; done
        echo "$stamp" > "$crates/std.stamp"
    fi
    for line in "${CRATES[@]}"; do
        name=${line%% *}
        [[ " $STD_NAMES " == *" $name "* ]] && continue
        echo "== crate $name"
        step_crate "$name"
    done
fi

args=()
for line in "${CRATES[@]}"; do
    name=${line%% *}
    if [ "$reuse" = 1 ]; then
        args+=("$name=$crates/$name.rti")
    else
        spec="$name=${ROOT[$name]}"
        for d in ${DEPS[$name]}; do spec+=",$d"; done
        args+=("$spec")
    fi
done
todo_deps="core std cascabel_core client_expr cascabel client_wasm client_shim db_schema db_query db_sqlite db_runtime cascabel_forms"
spec="todo=$here/examples/todo/src/main.rs"
for d in $todo_deps; do spec+=",$d"; done

echo "== rattle build --unproved todo"
"$RATTLE" build --unproved ${RATTLE_FLAGS:-} \
    --crate-name todo --output "$out/todo" \
    --library-crates "$LIBRARY_CRATES" "${args[@]}" "$spec"
echo "built $out/todo"
