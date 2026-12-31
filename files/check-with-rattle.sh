#!/usr/bin/env bash
# files/: everything that can be checked, with real Rattle, and status.json from the results.
#
#   OUT=/some/scratch/dir ./check-with-rattle.sh            # unproved builds, runs, refusals
#   OUT=... PROVE=1 BAZEL_MODULE=/lane/module ./check-with-rattle.sh   # + the verified build
#   OUT=... PROVE=1 MUTATE=1 BAZEL_MODULE=... ./check-with-rattle.sh   # + planted bugs
#
# 1. unproved builds (type checker and linearity still run) of tests/self_check.rs, the
#    store crate's tests/store_check.rs and examples/receipts, each run;
# 2. every broken/*.rs must be refused with exactly one error, the one named below;
# 3. PROVE=1: `bazel build //files:cascabel_files` in BAZEL_MODULE (a lane module with
#    files/, authz/ and ws/ beside its MODULE.bazel), which proves src/;
# 4. MUTATE=1: scripts/mutate.py, every planted bug must be refused by the verified build;
# 5. writes status.json (next to this script) from what actually ran.
#
# RATTLE, RATTLE_LIBRARY and BAZEL default to the shared checkout's; RATTLE_FLAGS is
# passed to every build. In an unproved build, plain-Rattle code has NO run-time bounds or
# overflow checks: the verified build (3) is what rules those out.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd -P)   # -P: also when it is started through the link in the module
top=$(cd "$here/.." && pwd)
: "${RATTLE:=${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/build/rattle}"
: "${RATTLE_LIBRARY:=${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/library}"
: "${BAZEL:=$(command -v bazel || true)}"
: "${OUT:?set OUT to a scratch directory (never inside the Rattle checkout)}"
lib=$RATTLE_LIBRARY
mkdir -p "$OUT"

std_crates=(
    core="$lib/core/src/lib.rt"
    os="$lib/os/src/lib.rt,core"
    access="$lib/access/src/lib.rt,core,os"
    heap="$lib/heap/src/lib.rt,core,access,os"
    global="$lib/global/src/lib.rt,core"
    alloc="$lib/alloc/src/lib.rt,core,global"
    std="$lib/std/src/lib.rt,core,access,alloc,global,heap,os"
)
pure=(
    cascabel_authz="$top/authz/src/lib.rt,core,std"
    cascabel_ws="$top/ws/src/lib.rt,core,std"
    cascabel_files="$here/src/lib.rt,core,std,cascabel_authz,cascabel_ws"
)
shell=(
    "${pure[@]}"
    cascabel_core="$top/core/src/lib.rt,core,std"
    cascabel_json="$top/json/src/lib.rt,core,std"
    cascabel_concurrency="$top/concurrency/src/lib.rt,core,std"
    client_expr="$top/client/expr/src/lib.rt,core,std,cascabel_core"
    cascabel_crypto="$top/crypto/src/lib.rt,core,std"
    cascabel_flash="$top/flash/src/lib.rt,core,std,cascabel_core,cascabel_crypto"
    cascabel_accounts="$top/accounts/src/lib.rt,core,std,cascabel_crypto"
    cascabel_csrf="$top/server/csrf/src/lib.rt,core,std,cascabel_core,cascabel_crypto"
    shed_media_type="$top/media_type/src/lib.rt,core,std"
    cascabel="$top/server/src/lib.rs,core,std,cascabel_core,cascabel_json,cascabel_ws,cascabel_authz,cascabel_concurrency,client_expr,cascabel_crypto,cascabel_flash,cascabel_accounts,cascabel_csrf,shed_media_type"
    db_schema="$top/db/schema/src/lib.rt,core,std"
    db_query="$top/db/query/src/lib.rt,core,std,db_schema"
    db_sqlite="$top/db/sqlite/src/lib.rs,core,std,db_schema,db_query"
    db_runtime="$top/db/runtime/src/lib.rs,core,std,db_schema,db_query"
    cascabel_scope_rule="$top/scope/rule/src/lib.rt,core,std,db_schema,db_query"
    cascabel_scope="$top/scope/src/lib.rs,core,std,cascabel_authz,cascabel,db_schema,db_query,db_runtime,cascabel_scope_rule"
    cascabel_files_store="$here/store/src/lib.rs,core,std,cascabel_authz,cascabel_files,cascabel_json,cascabel_scope,db_schema,db_query,db_runtime"
)
app_deps=core,std,cascabel_authz,cascabel_files,cascabel_files_store,cascabel_json,db_schema,db_query,db_runtime,db_sqlite

# build NAME ROOT CRATE=SPEC...
build() {
    local name=$1 root=$2
    shift 2
    "$RATTLE" build --unproved ${RATTLE_FLAGS:-} \
        --crate-name "$name" --output "$OUT/$name" \
        --library-crates core,os,access,heap,global,alloc,std \
        "${std_crates[@]}" "$@" "$name=$root"
}

count() { sed -n "s/^$1: \([1-9][0-9]*\) checks, 0 failed$/\1/p" "$2"; }

echo "== files_check (pure crate, unproved build)"
build files_check "$here/tests/self_check.rs,core,std,cascabel_files" "${pure[@]}"
(cd "$OUT" && ./files_check) | tee "$OUT/files_check.log"
pure_checks=$(count files_check "$OUT/files_check.log")

echo "== files_store_check (shell crate)"
build files_store_check "$here/store/tests/store_check.rs,$app_deps" "${shell[@]}"
(cd "$OUT" && ./files_store_check "$OUT/files_store_check.d") | tee "$OUT/files_store_check.log"
store_checks=$(count files_store_check "$OUT/files_store_check.log")
[ -n "$pure_checks" ] && [ -n "$store_checks" ] || { echo "FAIL: a self-check without a line that says how many checks passed" >&2; exit 1; }

echo "== examples/receipts"
build files_example "$here/examples/receipts/main.rs,$app_deps" "${shell[@]}"
(cd "$OUT" && ./files_example) | tee "$OUT/files_example.log"
grep -q '^Content-Disposition: attachment; filename="march.pdf"$' "$OUT/files_example.log" ||
    { echo "FAIL: the example did not serve the PDF as a sanitised attachment" >&2; exit 1; }

echo "== what must not compile (broken/)"
refused=0
refuse() {   # FILE PATTERN DEPS SPECS...
    local file=$1 pattern=$2 deps=$3
    shift 3
    if build demo "$here/broken/$file,$deps" "$@" > "$OUT/demo.log" 2>&1; then
        echo "FAIL: Rattle accepted broken/$file" >&2; exit 1
    fi
    [ "$(grep -c '^error' "$OUT/demo.log")" = 1 ] && grep -qF "$pattern" "$OUT/demo.log" ||
        { echo "FAIL: broken/$file: expected one error with: $pattern" >&2; cat "$OUT/demo.log" >&2; exit 1; }
    echo "broken/$file: refused ($(grep -m1 '^error' "$OUT/demo.log"))"
    refused=$((refused + 1))
}
refuse forge_digest.rs '`Digest` has no visible field `bytes`' core,std,cascabel_files "${pure[@]}"
refuse path_from_text.rs 'expected `&Digest`' core,std,cascabel_files "${pure[@]}"
refuse forge_accepted.rs '`Accepted` has no visible field' core,std,cascabel_files "${pure[@]}"
refuse html_kind.rs 'has no member `Html`' core,std,cascabel_files "${pure[@]}"
refuse read_by_digest.rs 'expected `&Blob`' core,std,cascabel_files,cascabel_files_store "${shell[@]}"
refuse forge_blob.rs '`Blob` has no visible field' core,std,cascabel_files,cascabel_files_store "${shell[@]}"

proved=false
[ "${MUTATE:-0}" != 1 ] || [ "${PROVE:-0}" = 1 ] || { echo "FAIL: MUTATE=1 needs PROVE=1" >&2; exit 1; }
planted_json='"none run"'
if [ "${PROVE:-0}" = 1 ]; then
    : "${BAZEL_MODULE:?set BAZEL_MODULE to a lane module with files/, authz/ and ws/}"
    echo "== verified build: bazel build //files:cascabel_files"
    BAZEL="$BAZEL" "$top/tools/evidence/proved-build.sh" "$BAZEL_MODULE" "$OUT/proof.log" //files:cascabel_files || { echo "FAIL: the verified build" >&2; exit 1; }
    proved=true
    if [ "${MUTATE:-0}" = 1 ]; then
        echo "== planted bugs (scripts/mutate.py)"
        python3 "$here/scripts/mutate.py" | tee "$OUT/mutate.log"
        mutants_refused=$(grep -c '^REFUSED' "$OUT/mutate.log" || true)
        mutants_total=$(grep -c '^REFUSED\|^ACCEPTED' "$OUT/mutate.log" || true)
        planted_json="{\"refused\":$mutants_refused,\"total\":$mutants_total}"
    fi
fi

axioms=$(cat "$here"/specs/*.antt "$here"/proofs/*.antt | grep -cE '^\s*(pub )?(axiom|postulate)\b' || true)
[ $proved = false ] || "${PYTHON:-python3}" "$top/tools/evidence/sources.py" check "$OUT/proof.log.sources" || { echo "FAIL: a source changed since the proof, so status.json is not written" >&2; exit 1; }
cat > "$here/status.json" <<EOF
{"crate":"cascabel_files","proved":$proved,"open":["display_name has no functional spec (only the safe_name property)","parse: the sealed clause is proved per part (next_part), not restated over the whole list","encode is not proved to produce what parse accepts (round trip is tested)","cascabel_files_store (Rust dialect) is tested, not proved"],"tested":{"files_check":${pure_checks:-0},"files_store_check":${store_checks:-0},"broken_refused":$refused,"planted_bugs":$planted_json},"axioms":$axioms,"unproved_modules":["store/src/lib.rs (cascabel_files_store, Rust dialect)"]}
EOF
echo "== status.json"
cat "$here/status.json"
