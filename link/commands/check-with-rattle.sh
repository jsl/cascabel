#!/usr/bin/env bash
# Compile both backends into one self-check. Foreign linking follows examples/board.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
checkout=${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}
compiler=${RATTLE:-$checkout/build/rattle}
lib=${RATTLE_LIBRARY:-$checkout/library}
out=${OUT:-$root/build}/delivery
case "$out" in /tmp/*|"$checkout"/*) echo "refusing OUT=$out (under /tmp or in the Rattle checkout)" >&2; exit 2;; esac
mkdir -p "$out"
out=$(cd "$out" && pwd)
work=$(mktemp -d "$out/run.XXXXXXXX")
cd "$work"
library_crates=core,os,access,global,alloc,heap,std
common=(--library-crates "$library_crates" --feature db_sqlite/sqlite)
declare -A below=()
objects=()
compile() {
    local name=$1 source=$2 closure="" d
    shift 2
    local interfaces=() exports=()
    for d in "$@"; do
        interfaces+=(--interface "$d.rti" --codegen-interface "$d.rtc")
        closure+=" $d ${below[$d]}"
    done
    closure=$(tr ' ' '\n' <<< "$closure" | sort -u | tr '\n' ' ')
    below[$name]=$closure
    for d in $closure; do exports+=("$d.rtg"); done
    # Match build --unproved when the compiler reads the source.
    local args=("${common[@]}" --crate-name "$name" --lossy-casts "$name" "${interfaces[@]}")
    [[ ",$library_crates," == *",$name,"* ]] || args+=(--checks "$name")
    "$compiler" interface "${args[@]}" --output "$name.rti" --codegen-output "$name.rtc" "$source"
    "$compiler" bodies "${args[@]}" --output "$name.rtb" --export-output "$name.rtg" "$source"
    "$compiler" object "${common[@]}" --crate-name "$name" --output "$name.rto" "$name.rtb" "${exports[@]}"
    objects+=("$name.rto")
}
compile core "$lib/core/src/lib.rt"
compile os "$lib/os/src/lib.rt" core
compile access "$lib/access/src/lib.rt" core os
compile global "$lib/global/src/lib.rt" core
compile alloc "$lib/alloc/src/lib.rt" core global
compile heap "$lib/heap/src/lib.rt" core access os
compile std "$lib/std/src/lib.rt" core access alloc global heap os
compile db_schema "$root/db/schema/src/lib.rt" core std
compile db_query "$root/db/query/src/lib.rt" core std db_schema
compile db_runtime "$root/db/runtime/src/lib.rs" core std db_schema db_query
compile db_sqlite "$root/db/sqlite/src/lib.rs" core std db_schema db_query
compile cascabel_authz "$root/authz/src/lib.rt" core std
if [ "${SCOPED_JOBS:-0}" != 1 ]; then
compile cascabel_scope_rule "$root/scope/rule/src/lib.rt" core std db_schema db_query
compile cascabel_command "$root/scope/command/src/lib.rs" core std cascabel_authz db_schema db_query db_runtime cascabel_scope_rule
fi
compile cascabel_json "$root/json/src/lib.rt" core std
compile cascabel_observe "$root/observe/src/lib.rt" core std cascabel_json cascabel_authz
compile cascabel_jobs "$root/jobs/src/lib.rt" core std
compile cascabel_jobs_worker "$root/jobs/worker/src/lib.rs" core std cascabel_jobs cascabel_json cascabel_observe db_schema db_query db_runtime
if [ "${SCOPED_JOBS:-0}" = 1 ]; then
compile cascabel_scoped_jobs "$root/link/scoped_jobs/src/lib.rs" core std cascabel_authz db_query db_runtime cascabel_jobs_worker
compile delivery_check "$root/link/scoped_jobs/tests/main.rs" core std cascabel_scoped_jobs cascabel_authz db_schema db_query db_runtime db_sqlite cascabel_jobs_worker
else
compile cascabel_delivery "$here/src/lib.rs" core std cascabel_authz db_schema db_query db_runtime cascabel_command
compile cascabel_delivery_jobs "$here/jobs/src/lib.rs" core std cascabel_delivery cascabel_jobs_worker db_query db_runtime
compile delivery_check "$here/tests/main.rs" core std cascabel_command cascabel_authz db_schema db_query db_runtime db_sqlite cascabel_delivery cascabel_delivery_jobs cascabel_jobs_worker
fi
"$compiler" imports "${common[@]}" --crate-name delivery_check --output imports.o "${objects[@]}"
cc imports.o "$root/db/sqlite/c/cascabel_sqlite.c" "${LIBSQLITE3:-/usr/lib/x86_64-linux-gnu/libsqlite3.so.0}" -o delivery.image
"$compiler" link --unproved "${common[@]}" --foreign-stack 1048576 --crate-name delivery_check \
    --output delivery_check --image delivery.image "${objects[@]}"
chmod +x delivery_check
run_until_exit() {
    local status=0
    ./delivery_check "$1" || status=$?
    if [[ "$status" != "$2" ]]; then echo "$1 exited $status, expected $2" >&2; exit 1; fi
}
if [ "${SCOPED_JOBS:-0}" = 1 ]; then
run_until_exit post 41
./delivery_check resume
./delivery_check repeat

demo="$root/jobs/worker/broken/readonly_job_writes.rs"
expect=$(sed -n 's|^// expect: *||p' "$demo" | head -1)
errors=$(sed -n 's|^// errors: *||p' "$demo" | head -1)
dargs=(--lossy-casts broken_ro --checks broken_ro)
for c in core os access heap global alloc std cascabel_jobs cascabel_jobs_worker cascabel_json cascabel_observe db_schema db_query db_sqlite db_runtime; do
    dargs+=(--interface "$c.rti" --codegen-interface "$c.rtc")
done
if "$compiler" bodies "${common[@]}" --crate-name broken_ro --output broken_ro.rtb --export-output broken_ro.rtg "${dargs[@]}" "$demo" > broken_ro.log 2>&1; then
    echo "FAIL: Rattle accepted $demo" >&2
    exit 1
fi
if [ "$(grep -c '^error' broken_ro.log)" != "${errors:-1}" ] || ! grep -qF "$expect" broken_ro.log; then
    echo "FAIL: $demo: expected ${errors:-1} error(s) with: $expect" >&2
    cat broken_ro.log >&2
    exit 1
fi
echo "readonly_job_writes.rs refused as expected"
else
./delivery_check memory
./delivery_check sqlite_keys
./delivery_check sqlite_concurrent
run_until_exit crash_commit 43
./delivery_check crash_replay
run_until_exit committed 41
run_until_exit forwarded 42
./delivery_check resume
fi
cd "$root"
rm -rf -- "$work"
