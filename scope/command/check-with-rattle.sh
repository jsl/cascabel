#!/usr/bin/env bash
# Compile both backends into one self-check. Foreign linking follows examples/board.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
checkout=${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}
compiler=${RATTLE:-$checkout/build/rattle}
lib=${RATTLE_LIBRARY:-$checkout/library}
out=${OUT:-$root/build}/scoped-command
case "$out" in /tmp/*|"$checkout"/*) exit 2;; esac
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
compile cascabel_scope_rule "$root/scope/rule/src/lib.rt" core std db_schema db_query
compile cascabel_command "$here/src/lib.rs" core std cascabel_authz db_schema db_query db_runtime cascabel_scope_rule
deps=(core std cascabel_command cascabel_authz cascabel_scope_rule db_schema db_query db_runtime db_sqlite)
compile command_check "$here/tests/main.rs" "${deps[@]}"
"$compiler" imports "${common[@]}" --crate-name command_check --output imports.o "${objects[@]}"
cc imports.o "$root/db/sqlite/c/cascabel_sqlite.c" "${LIBSQLITE3:-/usr/lib/x86_64-linux-gnu/libsqlite3.so.0}" -o command.image
"$compiler" link --unproved "${common[@]}" --foreign-stack 1048576 --crate-name command_check \
    --output command_check --image command.image "${objects[@]}"
chmod +x command_check
./command_check

# As in tools/agent/check: one error, whose text has every `// expect:` line of the demo.
refuse() {
    local file=$1 want text dep
    want=$(sed -n 's|^// expect: *||p' "$here/broken/$file")
    [ -n "$want" ] || { echo "$file has no // expect: line" >&2; exit 1; }
    local args=(--lossy-casts wrong --checks wrong)
    for dep in "${deps[@]}"; do
        args+=(--interface "$dep.rti" --codegen-interface "$dep.rtc")
    done
    if "$compiler" bodies "${common[@]}" --crate-name wrong --output wrong.rtb \
        --export-output wrong.rtg "${args[@]}" "$here/broken/$file" >"$file.log" 2>&1; then
        echo "Rattle accepted $file" >&2
        exit 1
    fi
    while IFS= read -r text; do
        if ! grep -Fq -- "$text" "$file.log" || ! grep -Fxq 'found 1 error' "$file.log"; then
            echo "$file: expected one error with: $text" >&2
            cat "$file.log" >&2
            exit 1
        fi
    done <<< "$want"
    echo "$file refused as expected"
}
refuse read_insert.rs
refuse shared_command.rs
cd "$root"
# Only this invocation's generated artifacts, after every check passed.
rm -rf -- "$work"
