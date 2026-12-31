#!/usr/bin/env bash
# Test adapter only. Uses the existing foreign image path from link/commands.
# No Rattle verdict for this executable. The web executable has a separate strict verdict.
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
here=$root/link/commands
checkout=${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}
compiler=$checkout/build/rattle
lib=$checkout/library
app=$root/examples/production_evidence
cd "${1:?private build directory}"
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
    # Match build --unproved when reading source. Only library crates omit checks.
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
compile cascabel_scope_rule "$root/scope/rule/src/lib.rt" core std db_schema db_query
compile cascabel_command "$root/scope/command/src/lib.rs" core std cascabel_authz db_schema db_query db_runtime cascabel_scope_rule
compile cascabel_json "$root/json/src/lib.rt" core std
compile cascabel_observe "$root/observe/src/lib.rt" core std cascabel_json cascabel_authz
compile cascabel_jobs "$root/jobs/src/lib.rt" core std
compile cascabel_jobs_worker "$root/jobs/worker/src/lib.rs" core std cascabel_jobs cascabel_json cascabel_observe db_schema db_query db_runtime
compile cascabel_scoped_jobs "$root/link/scoped_jobs/src/lib.rs" core std cascabel_authz db_query db_runtime cascabel_jobs_worker
compile cascabel_delivery "$here/src/lib.rs" core std cascabel_authz db_schema db_query db_runtime cascabel_command
compile cascabel_delivery_jobs "$here/jobs/src/lib.rs" core std cascabel_delivery cascabel_jobs_worker db_query db_runtime
compile production_store "$app/store/src/lib.rs" core std cascabel_authz cascabel_command cascabel_delivery cascabel_delivery_jobs cascabel_jobs_worker cascabel_scoped_jobs db_schema db_query db_runtime
compile sqlite_fixture "$app/sqlite.rs" core std production_store db_query db_sqlite
"$compiler" imports "${common[@]}" --crate-name sqlite_fixture --output imports.o "${objects[@]}"
cc imports.o "$root/db/sqlite/c/cascabel_sqlite.c" "${LIBSQLITE3:-/usr/lib/x86_64-linux-gnu/libsqlite3.so.0}" -o delivery.image
"$compiler" link --unproved "${common[@]}" --foreign-stack 1048576 --crate-name sqlite_fixture \
    --output sqlite_fixture --image delivery.image "${objects[@]}"
chmod +x sqlite_fixture
