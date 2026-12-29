#!/usr/bin/env bash
# Exact decimal numbers in the response JSON builder (GAP-5), with the real Rattle
# compiler, unproved (`rattle build --unproved`: types and linearity only):
#   1. build and run check/json_number.rs (json_number_check: counted checks);
#   2. build and run examples/json_number.rs; its output must equal
#      examples/json_number.out, and the first ```rust block after the "## Example" heading of
#      USAGE.md must be that file, exactly (later blocks of USAGE.md are about other features);
#   3. broken/: each file must be refused with exactly one error, the expected one;
#   4. planted bugs (planted.json): each is applied to a copy of src/ and the self-check
#      must fail on it.
# The verified build of //server:cascabel is separate (./verify.sh; see PROOF-STATUS.md).
#
#   OUT=/some/scratch/dir server/check-json-number.sh
#
# RATTLE, RATTLE_LIBRARY, RATTLE_FLAGS, PYTHON (default python3, run with -I). PLANTED=0
# skips 4. The last line is `json number check: all passed`.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/.." && pwd)
checkout=${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}
: "${RATTLE:=$checkout/build/rattle}"
: "${RATTLE_LIBRARY:=$checkout/library}"
: "${OUT:?set OUT to a scratch directory (never under /tmp or the Rattle checkout)}"
: "${PYTHON:=python3}"
case "$OUT" in /tmp/*|$checkout/*) echo "OUT must not be under /tmp or the Rattle checkout" >&2; exit 2;; esac
lib=$RATTLE_LIBRARY
mkdir -p "$OUT"

crates_for() {   # SERVER_SRC: the crate list, with cascabel built from SERVER_SRC/lib.rs
    printf '%s\n' \
        "core=$lib/core/src/lib.rt" \
        "os=$lib/os/src/lib.rt,core" \
        "access=$lib/access/src/lib.rt,core,os" \
        "global=$lib/global/src/lib.rt,core" \
        "alloc=$lib/alloc/src/lib.rt,core,global" \
        "heap=$lib/heap/src/lib.rt,core,access,os" \
        "std=$lib/std/src/lib.rt,core,access,alloc,global,heap,os" \
        "cascabel_core=$root/core/src/lib.rt,core,std" \
        "cascabel_json=$root/json/src/lib.rt,core,std" \
        "cascabel_ws=$root/ws/src/lib.rt,core,std" \
        "cascabel_authz=$root/authz/src/lib.rt,core,std" \
        "cascabel_concurrency=$root/concurrency/src/lib.rt,core,std" \
        "client_expr=$root/client/expr/src/lib.rt,core,std,cascabel_core" \
        "cascabel_crypto=$root/crypto/src/lib.rt,core,std" \
        "cascabel_flash=$root/flash/src/lib.rt,core,std,cascabel_core,cascabel_crypto" \
        "cascabel_accounts=$root/accounts/src/lib.rt,core,std,cascabel_crypto" \
        "cascabel_csrf=$root/server/csrf/src/lib.rt,core,std,cascabel_core,cascabel_crypto" \
        "shed_media_type=$root/media_type/src/lib.rt,core,std" \
        "cascabel=$1/lib.rs,core,std,cascabel_core,cascabel_json,cascabel_ws,cascabel_authz,cascabel_concurrency,client_expr,cascabel_crypto,cascabel_flash,cascabel_accounts,cascabel_csrf,shed_media_type" \
        "cascabel_money=$root/money/src/lib.rt,core,std" \
        "db_schema=$root/db/schema/src/lib.rt,core,std" \
        "cascabel_money_decl=$root/money/decl/src/lib.rs,core,std,cascabel_money,cascabel_json,db_schema"
}
server_deps=core,std,cascabel_core,cascabel_json,cascabel_ws,cascabel_authz,cascabel_concurrency,client_expr,cascabel_crypto,cascabel_flash,cascabel_accounts,cascabel_csrf,shed_media_type,cascabel
build() {   # NAME ROOT,DEPS [SERVER_SRC]
    local -a crates
    mapfile -t crates < <(crates_for "${3:-$here/src}")
    "$RATTLE" build --unproved ${RATTLE_FLAGS:-} --crate-name "$1" --output "$OUT/$1" \
        --library-crates core,os,access,heap,global,alloc,std "${crates[@]}" "$1=$2"
}

echo "== unproved builds"
build json_number_check "$here/check/json_number.rs,$server_deps"
build json_number_example "$here/examples/json_number.rs,$server_deps,cascabel_money,cascabel_money_decl"

echo "== self-check"
"$OUT/json_number_check" | tee "$OUT/json_number_check.out" | tail -1
grep -q '^json_number_check: [0-9]* checks, 0 failed$' "$OUT/json_number_check.out" || { echo "FAIL: self-check" >&2; exit 1; }

echo "== the USAGE example"
"$OUT/json_number_example" > "$OUT/json_number.out"
diff -u "$here/examples/json_number.out" "$OUT/json_number.out" || { echo "FAIL: example output changed" >&2; exit 1; }
awk '/^## Example/{f=1} f&&/^```rust$/{p=1; next} p&&/^```$/{exit} p' "$here/USAGE.md" > "$OUT/usage-example.rs"
diff -u "$here/examples/json_number.rs" "$OUT/usage-example.rs" || { echo "FAIL: USAGE.md does not quote examples/json_number.rs" >&2; exit 1; }
echo "examples/json_number.rs: built, ran, output and USAGE.md match"

echo "== must not compile (broken/)"
refused=0
for f in "$here"/broken/*.rs; do
    name=$(basename "$f")
    want=$(sed -n 's|^// expect: ||p' "$f")
    if build demo "$f,$server_deps" > "$OUT/demo.log" 2>&1; then
        echo "FAIL: Rattle accepted broken/$name" >&2; exit 1
    fi
    errors=$(grep -c '^error' "$OUT/demo.log" || true)
    if [ "$errors" != 1 ] || ! grep -qF -- "$want" "$OUT/demo.log"; then
        echo "FAIL: broken/$name: expected one error with: $want" >&2; cat "$OUT/demo.log" >&2; exit 1
    fi
    echo "broken/$name: refused ($(grep -m1 '^error' "$OUT/demo.log"))"
    refused=$((refused + 1))
done

if [ "${PLANTED:-1}" = 1 ]; then
    echo "== planted bugs (the self-check must fail on each)"
    count=$("$PYTHON" -I -c 'import json,sys; print(len(json.load(open(sys.argv[1]))))' "$here/planted.json")
    for i in $(seq 0 $((count - 1))); do
        rm -rf "$OUT/mutant" && cp -r "$here/src" "$OUT/mutant"
        name=$("$PYTHON" -I - "$here/planted.json" "$i" "$OUT/mutant" <<'PY'
import json, sys
bugs = json.load(open(sys.argv[1]))
bug = bugs[int(sys.argv[2])]
path = sys.argv[3] + "/" + bug["file"]
text = open(path).read()
if text.count(bug["old"]) != 1:
    sys.exit("planted bug %r: `old` must occur exactly once in %s" % (bug["name"], bug["file"]))
open(path, "w").write(text.replace(bug["old"], bug["new"]))
print(bug["name"])
PY
)
        if ! build json_number_mutant "$here/check/json_number.rs,$server_deps" "$OUT/mutant" > "$OUT/mutant.log" 2>&1; then
            echo "planted: $name: refused by the compiler"
            continue
        fi
        if "$OUT/json_number_mutant" > "$OUT/mutant.out" 2>&1; then
            echo "FAIL: planted bug survived: $name" >&2; exit 1
        fi
        echo "planted: $name: caught ($(grep -m1 '^FAIL' "$OUT/mutant.out" || echo 'non-zero exit'))"
    done
    rm -rf "$OUT/mutant"
fi
echo "json number check: all passed"
