#!/usr/bin/env bash
# The cascabel_lists check with REAL Rattle. Everything here is an unproved build
# (`rattle build --unproved`: types, linearity and the dialect rules, no contracts); the
# verified build is step 6, run when VERIFY=1.
#
#   OUT=${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/lanes/lib-lists/check ./lists/check-with-rattle.sh
#
# 1. lists_check (tests/self_check.rs) on the in-memory backend, N generated rows (default 3000);
#    lists_columns_check (tests/columns_check.rs: formats, joined columns, aggregates), E entries
# 2. lists_example (examples/notes.rs) and lists_report (examples/report.rs: joined, formatted
#    and aggregate lists) --self-check, through the router; --describe
# 3. lists_check and lists_columns_check joined to SQLite (per-crate route, `--feature lists_check/sqlite`), unless SQLITE=0
# 4. broken/*.rs: each must be refused with its expected error
# 5. USAGE.md's example blocks must equal examples/notes.rs (usage:begin..usage:end) and
#    examples/report.rs (usage-columns:begin..usage-columns:end)
# 6. VERIFY=1: `bazel build //lists:cascabel_lists` in the lane module MOD
#
# status.json is written by `tools/agent/check lists --planted --write-status` (which also runs
# the verified build and the planted bugs of planted.json), not by this script.
#
# RATTLE, RATTLE_LIBRARY as for ../build.sh; LIBSQLITE3 (default the system library);
# MOD (default ${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/lanes/lib-lists/mod). The last line is
# `lists check: all passed`, or the script exits non-zero.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd -P)   # -P: also when it is started through the link in the module
root=$(cd "$here/.." && pwd)
checkout=${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}
if [ -z "${RATTLE:-}" ]; then
    RATTLE=$checkout/build/rattle
    [ -x "$RATTLE" ] || RATTLE=$checkout/build/stage2/rattle
fi
lib=${RATTLE_LIBRARY:-$checkout/library}
out=${OUT:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/lanes/lib-lists/check}
mod=${MOD:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/lanes/lib-lists/mod}
rows=${N:-3000}
entries=${E:-1500}
case "$out" in /tmp/*|$checkout/*) echo "OUT must not be under /tmp or the Rattle checkout" >&2; exit 2;; esac
mkdir -p "$out"
echo "rattle: $RATTLE"

crates=(
    "core=$lib/core/src/lib.rt"
    "os=$lib/os/src/lib.rt,core"
    "access=$lib/access/src/lib.rt,core,os"
    "global=$lib/global/src/lib.rt,core"
    "alloc=$lib/alloc/src/lib.rt,core,global"
    "heap=$lib/heap/src/lib.rt,core,access,os"
    "std=$lib/std/src/lib.rt,core,access,alloc,global,heap,os"
    "cascabel_core=$root/core/src/lib.rt,core,std"
    "cascabel_json=$root/json/src/lib.rt,core,std"
    "cascabel_ws=$root/ws/src/lib.rt,core,std"
    "cascabel_authz=$root/authz/src/lib.rt,core,std"
    "cascabel_concurrency=$root/concurrency/src/lib.rt,core,std"
    "client_expr=$root/client/expr/src/lib.rt,core,std,cascabel_core"
    "cascabel_crypto=$root/crypto/src/lib.rt,core,std"
    "cascabel_flash=$root/flash/src/lib.rt,core,std,cascabel_core,cascabel_crypto"
    "cascabel_accounts=$root/accounts/src/lib.rt,core,std,cascabel_crypto"
    "cascabel_csrf=$root/server/csrf/src/lib.rt,core,std,cascabel_core,cascabel_crypto"
    "shed_media_type=$root/media_type/src/lib.rt,core,std"
    "cascabel=$root/server/src/lib.rs,core,std,cascabel_core,cascabel_json,cascabel_ws,cascabel_authz,cascabel_concurrency,client_expr,cascabel_crypto,cascabel_flash,cascabel_accounts,cascabel_csrf,shed_media_type"
    "db_schema=$root/db/schema/src/lib.rt,core,std"
    "db_query=$root/db/query/src/lib.rt,core,std,db_schema"
    "db_sqlite=$root/db/sqlite/src/lib.rs,core,std,db_schema,db_query"
    "cascabel_money=$root/money/src/lib.rt,core,std"
    "cascabel_civil=$root/civil/src/lib.rt,core,std"
    "cascabel_lists=$here/src/lib.rt,core,std,cascabel_authz,db_schema,db_query,cascabel_money,cascabel_civil"
    "cascabel_lists_web=$here/web/src/lib.rs,core,std,cascabel_core,cascabel_json,cascabel,cascabel_authz,db_schema,db_query,cascabel_lists"
)
build() {   # NAME ROOT DEPS
    echo "== rattle build --unproved $1"
    "$RATTLE" build --unproved ${RATTLE_FLAGS:-} --crate-name "$1" --output "$out/$1" \
        --library-crates core,os,access,global,alloc,heap,std "${crates[@]}" "$1=$2,$3"
}
check_deps=core,std,cascabel_core,cascabel_json,cascabel_authz,db_schema,db_query,db_sqlite,cascabel_lists,cascabel_lists_web
columns_deps=$check_deps,cascabel_money,cascabel_civil

# 1
build lists_check "$here/tests/self_check.rs" "$check_deps"
"$out/lists_check" "$rows" | tee "$out/lists_check.log"
grep -q "^lists check: [1-9][0-9]* checks, 0 failed$" "$out/lists_check.log"
build lists_columns_check "$here/tests/columns_check.rs" "$columns_deps"
"$out/lists_columns_check" "$entries" | tee "$out/lists_columns_check.log"
grep -q "^lists columns check: [1-9][0-9]* checks, 0 failed$" "$out/lists_columns_check.log"

# 2
build lists_example "$here/examples/notes.rs" core,std,cascabel_core,cascabel,cascabel_authz,db_schema,db_query,db_sqlite,cascabel_lists,cascabel_lists_web
"$out/lists_example" --self-check | tee "$out/lists_example.log"
"$out/lists_example" --describe > "$out/describe.txt"
grep -q "^| status | enum draft / published / archived | yes | yes |" "$out/describe.txt"
build lists_report "$here/examples/report.rs" core,std,cascabel_core,cascabel,cascabel_authz,db_schema,db_query,db_sqlite,cascabel_lists,cascabel_lists_web
"$out/lists_report" --self-check | tee "$out/lists_report.log"
grep -q "^lists report example: [1-9][0-9]* checks, 0 failed$" "$out/lists_report.log"
"$out/lists_report" --describe > "$out/describe-report.txt"
grep -q "^| client_name | client | clients | client | name |" "$out/describe-report.txt"

# 3
sqlite_status="not run"
if [ "${SQLITE:-1}" = 1 ]; then
    so=${LIBSQLITE3:-/usr/lib/x86_64-linux-gnu/libsqlite3.so.0}
    [ -f "$so" ] || { echo "missing $so (set LIBSQLITE3, or SQLITE=0)" >&2; exit 2; }
    ffi=$out/ffi
    mkdir -p "$ffi"
    sqlite_library_crates=core,os,access,global,alloc,heap,std
    common=(--library-crates "$sqlite_library_crates" --feature db_sqlite/sqlite --feature lists_check/sqlite
            --feature lists_columns_check/sqlite)
    declare -A below=()
    objects=()
    step() {   # name root deps...
        local name=$1 root=$2; shift 2
        local front=(--lossy-casts "$name") closure="" d exports=()
        [[ ",$sqlite_library_crates," == *",$name,"* ]] || front+=(--checks "$name")
        for d in "$@"; do
            front+=(--interface "$ffi/$d.rti" --codegen-interface "$ffi/$d.rtc")
            closure+=" $d ${below[$d]:-}"
        done
        closure=$(tr ' ' '\n' <<< "$closure" | grep . | sort -u | tr '\n' ' ' || true)
        below[$name]=$closure
        "$RATTLE" interface "${common[@]}" --crate-name "$name" --output "$ffi/$name.rti" "${front[@]}" "$root"
        "$RATTLE" codegen-interface "${common[@]}" --crate-name "$name" --output "$ffi/$name.rtc" "${front[@]}" "$root"
        "$RATTLE" bodies "${common[@]}" --crate-name "$name" --output "$ffi/$name.rtb" --export-output "$ffi/$name.rtg" "${front[@]}" "$root"
        for d in $closure; do exports+=("$ffi/$d.rtg"); done
        "$RATTLE" object "${common[@]}" --crate-name "$name" --output "$ffi/$name.rto" "$ffi/$name.rtb" "${exports[@]}"
        objects+=("$ffi/$name.rto")
    }
    echo "== per-crate steps joined to SQLite ($so)"
    for entry in "${crates[@]}"; do
        name=${entry%%=*}; rest=${entry#*=}
        IFS=, read -r -a parts <<< "$rest"
        step "$name" "${parts[0]}" "${parts[@]:1}"
    done
    lib_objects=("${objects[@]}")
    link_sqlite() {   # binary root deps
        local bin=$1
        objects=("${lib_objects[@]}")
        step "$bin" "$2" ${3//,/ }
        "$RATTLE" imports "${common[@]}" --crate-name "$bin" --output "$ffi/$bin.imports.o" "${objects[@]}"
        cc "$ffi/$bin.imports.o" "$root/db/sqlite/c/cascabel_sqlite.c" "$so" -o "$ffi/$bin.image"
        "$RATTLE" link --unproved "${common[@]}" --foreign-stack 1048576 --crate-name "$bin" \
            --output "$out/${bin}_sqlite" --image "$ffi/$bin.image" "${objects[@]}"
    }
    link_sqlite lists_check "$here/tests/self_check.rs" "$check_deps"
    LISTS_SCRATCH=$out "$out/lists_check_sqlite" "$rows" | tee "$out/lists_check_sqlite.log"
    grep -q "^lists check: [1-9][0-9]* checks, 0 failed$" "$out/lists_check_sqlite.log"
    link_sqlite lists_columns_check "$here/tests/columns_check.rs" "$columns_deps"
    LISTS_SCRATCH=$out "$out/lists_columns_check_sqlite" "$entries" | tee "$out/lists_columns_check_sqlite.log"
    grep -q "^lists columns check: [1-9][0-9]* checks, 0 failed$" "$out/lists_columns_check_sqlite.log"
    sqlite_status=passed
fi

# 4
echo "== what must not compile (lists/broken)"
broken_refused=0
for spec in "forge_decl.rs:\`ListDecl\` has no visible field" "forge_query.rs:\`ListQuery\` has no visible field" \
            "forge_tenant.rs:\`Tenant\` has no visible field" "raw_sql.rs:expected \`&ListQuery\`, found \`&str\`" \
            "formula_cell.rs:\`Cell\` has no visible field" "forge_join.rs:\`Join\` has no visible field" \
            "forge_totals.rs:\`GroupRow\` has no visible field" "forge_agg_query.rs:\`AggQuery\` has no visible field" \
            "raw_format.rs:expected \`Html\`, found \`String\`"; do
    file=${spec%%:*}; pattern=${spec#*:}
    if "$RATTLE" build --unproved --crate-name demo --output "$out/demo" --library-crates core,os,access,global,alloc,heap,std \
        "${crates[@]}" "demo=$here/broken/$file,core,std,cascabel_core,cascabel_authz,db_schema,db_query,cascabel_lists" > "$out/demo.log" 2>&1; then
        echo "FAIL: Rattle accepted lists/broken/$file" >&2; exit 1
    fi
    grep -qF "$pattern" "$out/demo.log" || { echo "FAIL: lists/broken/$file: expected: $pattern" >&2; cat "$out/demo.log" >&2; exit 1; }
    echo "lists/broken/$file: refused ($(grep -m1 '^error' "$out/demo.log"))"
    broken_refused=$((broken_refused + 1))
done

# 5
sed -n '/^\/\/ usage:begin$/,/^\/\/ usage:end$/p' "$here/examples/notes.rs" | sed '1d;$d' > "$out/usage.from-example"
sed -n '/^```rust usage$/,/^```$/p' "$here/USAGE.md" | sed '1d;$d' > "$out/usage.from-doc"
if [ ! -s "$out/usage.from-example" ] || ! cmp -s "$out/usage.from-example" "$out/usage.from-doc"; then
    diff "$out/usage.from-example" "$out/usage.from-doc" | head -20 >&2
    echo "FAIL: USAGE.md's example differs from examples/notes.rs" >&2; exit 1
fi
echo "USAGE.md example = examples/notes.rs (usage:begin..usage:end)"
sed -n '/^\/\/ usage-columns:begin$/,/^\/\/ usage-columns:end$/p' "$here/examples/report.rs" | sed '1d;$d' > "$out/usage-columns.from-example"
sed -n '/^```rust usage-columns$/,/^```$/p' "$here/USAGE.md" | sed '1d;$d' > "$out/usage-columns.from-doc"
if [ ! -s "$out/usage-columns.from-example" ] || ! cmp -s "$out/usage-columns.from-example" "$out/usage-columns.from-doc"; then
    diff "$out/usage-columns.from-example" "$out/usage-columns.from-doc" | head -20 >&2
    echo "FAIL: USAGE.md's columns example differs from examples/report.rs" >&2; exit 1
fi
echo "USAGE.md columns example = examples/report.rs (usage-columns:begin..usage-columns:end)"

# 6
if [ "${VERIFY:-0}" = 1 ]; then
    echo "== bazel build //lists:cascabel_lists (in $mod)"
    if "$root/tools/evidence/proved-build.sh" "$mod" "$out/verify.log" //lists:cascabel_lists; then echo "verified build: exit 0"; else
        [ ! -f "$out/verify.log" ] || grep -E '^error|goal ' "$out/verify.log" | head -20 >&2 || true
        echo "FAIL: the verified build" >&2; exit 1; fi
fi
echo "lists check: all passed"
