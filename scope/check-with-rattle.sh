#!/usr/bin/env bash
# scope/: the scoped-transaction self-check (scope/tests/scoped.rs) on the in-memory backend AND
# real SQLite, compiled per crate with --feature db_sqlite/sqlite (as scope/command/ and
# examples/board do). The proved rule has its own check: tools/agent/check scope/rule --planted.
# PLANTED=1 also plants each bug of scope/planted-selfcheck.json in a copy of scope/src (the tested shell),
# rebuilds the self-check against it, and requires the self-check to FAIL for every one.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/.." && pwd)
checkout=${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}
compiler=${RATTLE:-$checkout/build/rattle}
lib=${RATTLE_LIBRARY:-$checkout/library}
out=${OUT:-$root/build}/scoped
case "$out" in /tmp/*|"$checkout"/*) exit 2;; esac
mkdir -p "$out"
out=$(cd "$out" && pwd)
work=$(mktemp -d "$out/run.XXXXXXXX")
cd "$work"
common=(--library-crates core,os,access,global,alloc,heap,std --feature db_sqlite/sqlite)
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
    local args=("${common[@]}" --crate-name "$name" "${interfaces[@]}")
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
compile cascabel_core "$root/core/src/lib.rt" core std
compile cascabel_json "$root/json/src/lib.rt" core std
compile cascabel_ws "$root/ws/src/lib.rt" core std
compile cascabel_authz "$root/authz/src/lib.rt" core std
compile cascabel_concurrency "$root/concurrency/src/lib.rt" core std
compile client_expr "$root/client/expr/src/lib.rt" core std cascabel_core
compile cascabel_crypto "$root/crypto/src/lib.rt" core std
compile cascabel_flash "$root/flash/src/lib.rt" core std cascabel_core cascabel_crypto
compile cascabel_accounts "$root/accounts/src/lib.rt" core std cascabel_crypto
compile cascabel_csrf "$root/server/csrf/src/lib.rt" core std cascabel_core cascabel_crypto
compile shed_media_type "$root/media_type/src/lib.rt" core std
compile cascabel "$root/server/src/lib.rs" core std cascabel_core cascabel_json cascabel_ws cascabel_authz cascabel_concurrency client_expr cascabel_crypto cascabel_flash cascabel_accounts cascabel_csrf shed_media_type
compile cascabel_scope_rule "$here/rule/src/lib.rt" core std db_schema db_query
compile cascabel_scope "$here/src/lib.rs" core std cascabel_authz cascabel db_schema db_query db_runtime cascabel_scope_rule
deps=(core std cascabel_core cascabel_authz cascabel db_schema db_query db_sqlite db_runtime cascabel_scope_rule cascabel_scope)
base_objects=("${objects[@]}")
compile scoped_check "$here/tests/scoped.rs" "${deps[@]}"
"$compiler" imports "${common[@]}" --crate-name scoped_check --output imports.o "${objects[@]}"
cc imports.o "$root/db/sqlite/c/cascabel_sqlite.c" "${LIBSQLITE3:-/usr/lib/x86_64-linux-gnu/libsqlite3.so.0}" -o scoped.image
"$compiler" link --unproved "${common[@]}" --foreign-stack 1048576 --crate-name scoped_check \
    --output scoped_check --image scoped.image "${objects[@]}"
chmod +x scoped_check
./scoped_check "$work"

objects=("${base_objects[@]}")
compile cascabel_command "$here/command/src/lib.rs" core std cascabel_authz db_schema db_query db_runtime cascabel_scope_rule
conf_deps=("${deps[@]}" cascabel_command)
compile conformance_check "$here/tests/conformance.rs" "${conf_deps[@]}"
"$compiler" imports "${common[@]}" --crate-name conformance_check --output conf_imports.o "${objects[@]}"
cc conf_imports.o "$root/db/sqlite/c/cascabel_sqlite.c" "${LIBSQLITE3:-/usr/lib/x86_64-linux-gnu/libsqlite3.so.0}" -o conformance.image
"$compiler" link --unproved "${common[@]}" --foreign-stack 1048576 --crate-name conformance_check \
    --output conformance_check --image conformance.image "${objects[@]}"
chmod +x conformance_check
./conformance_check "$work"

# The three paths in one program (scope/usage/tenant_jobs.rs): a direct write, a Ref, and a
# writing job (cascabel_jobs_worker's WriteRegistry) using ScopedTx::within.
objects=("${base_objects[@]}")
compile cascabel_observe "$root/observe/src/lib.rt" core std cascabel_json cascabel_authz
compile cascabel_jobs "$root/jobs/src/lib.rt" core std
compile cascabel_jobs_worker "$root/jobs/worker/src/lib.rs" core std cascabel_jobs cascabel_json cascabel_observe db_schema db_query db_runtime
compile tenant_jobs "$here/usage/tenant_jobs.rs" "${deps[@]}" cascabel_jobs cascabel_jobs_worker
"$compiler" imports "${common[@]}" --crate-name tenant_jobs --output tj_imports.o "${objects[@]}"
cc tj_imports.o "$root/db/sqlite/c/cascabel_sqlite.c" "${LIBSQLITE3:-/usr/lib/x86_64-linux-gnu/libsqlite3.so.0}" -o tenant_jobs.image
"$compiler" link --unproved "${common[@]}" --foreign-stack 1048576 --crate-name tenant_jobs \
    --output tenant_jobs --image tenant_jobs.image "${objects[@]}"
chmod +x tenant_jobs
./tenant_jobs > tenant_jobs.out
cat tenant_jobs.out
diff -u "$here/usage/tenant_jobs.expected" tenant_jobs.out || { echo "FAIL: tenant_jobs output differs from usage/tenant_jobs.expected" >&2; exit 1; }
echo "tenant_jobs: output as expected"

for demo in "$here"/broken/*.rs; do
    expect=$(sed -n 's|^// expect: *||p' "$demo" | head -1)
    errors=$(sed -n 's|^// errors: *||p' "$demo" | head -1)
    args=()
    direct=""
    for c in core os access heap global alloc std; do args+=(--interface "$c.rti" --codegen-interface "$c.rtc"); done
    for c in $(sed -n 's|^// deps: *||p' "$demo"); do
        case $c in core|std) continue ;; esac
        args+=(--interface "$c.rti" --codegen-interface "$c.rtc")
    done
    if "$compiler" bodies "${common[@]}" --crate-name demo --output demo.rtb --export-output demo.rtg "${args[@]}" "$demo" > demo.log 2>&1; then
        echo "FAIL: Rattle accepted $demo" >&2
        exit 1
    fi
    if [ "$(grep -c '^error' demo.log)" != "${errors:-1}" ] || ! grep -qF "$expect" demo.log; then
        echo "FAIL: $demo: expected ${errors:-1} error(s) with: $expect" >&2
        cat demo.log >&2
        exit 1
    fi
    echo "$(basename "$demo") refused as expected"
done

if [ "${PLANTED:-0}" = 1 ]; then
    unset 'base_objects[${#base_objects[@]}-1]'   # the real cascabel_scope.rto (compiled last)
    n=$(python3 -c 'import json,sys; print(len(json.load(open(sys.argv[1]))))' "$here/planted-selfcheck.json")
    for ((i = 0; i < n; i++)); do
        m="$work/planted$i"
        mkdir -p "$m"
        cp -r "$here/src" "$m/src"
        name=$(python3 - "$here/planted-selfcheck.json" "$i" "$m" <<'PY'
import json, sys
bug = json.load(open(sys.argv[1]))[int(sys.argv[2])]
path = sys.argv[3] + "/" + bug["file"]
text = open(path).read()
if text.count(bug["old"]) != 1:
    sys.exit("planted bug does not apply exactly once: " + bug["name"])
open(path, "w").write(text.replace(bug["old"], bug["new"]))
print(bug["name"])
PY
)
        objects=("${base_objects[@]}")
        compile cascabel_scope "$m/src/lib.rs" core std cascabel_authz cascabel db_schema db_query db_runtime cascabel_scope_rule
        compile scoped_check "$here/tests/scoped.rs" "${deps[@]}"
        "$compiler" imports "${common[@]}" --crate-name scoped_check --output imports.o "${objects[@]}"
        cc imports.o "$root/db/sqlite/c/cascabel_sqlite.c" "${LIBSQLITE3:-/usr/lib/x86_64-linux-gnu/libsqlite3.so.0}" -o scoped.image
        "$compiler" link --unproved "${common[@]}" --foreign-stack 1048576 --crate-name scoped_check \
            --output "$m/scoped_check" --image scoped.image "${objects[@]}"
        if "$m/scoped_check" "$m" > "$m/run.log" 2>&1; then
            echo "FAIL: planted bug survived the self-check: $name" >&2
            exit 1
        fi
        echo "planted bug refused ($(grep -c '^FAIL' "$m/run.log") failing checks): $name"
    done
fi

cd "$root"
# Only this invocation's generated artifacts, after every check passed.
rm -rf -- "$work"
