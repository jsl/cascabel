#!/usr/bin/env bash
# Everything for cascabel_money, with the real Rattle compiler:
#   1. unproved builds (every crate from source) of the self-check and the USAGE example;
#   2. the self-check (counted checks), the examples (their output must equal
#      examples/invoice.out and examples/billing.out) and USAGE.md (its two examples must
#      equal examples/invoice.rs and examples/billing.rs);
#   3. the randomized sweep against Python's `decimal` (scripts/sweep.py);
#   4. broken/: each file must be refused with exactly one error, the expected one;
#   5. the verified build (`bazel build //money:cascabel_money`) and its axioms and unproved
#      modules, read from the theorem command (`bazel aquery`);
#   6. the planted bugs (scripts/mutate.py): the verified build must refuse each;
#   7. status.json, written from the results of 1-6 into $OUT (WRITE_STATUS=1: also into money/).
#
#   OUT=/some/scratch/dir money/check-with-rattle.sh
#
# RATTLE (default ${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/build/rattle), RATTLE_LIBRARY, RATTLE_FLAGS.
# PROOF_MODULE: a Bazel module whose `money` is this folder (default
#   ${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/lanes/lib-money/module; see PROOF-STATUS.md). PROVE=0 skips 5 and 6.
# MUTATE=0 skips 6. SWEEP_N (default 50000 per operation), SWEEP_SEED (default 20261218).
# PYTHON (default python3; run with -I).
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd -P)   # -P: also when it is started through the link in the module
root=$(cd "$here/.." && pwd)
: "${RATTLE:=${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/build/rattle}"
: "${RATTLE_LIBRARY:=${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/library}"
: "${OUT:?set OUT to a scratch directory (never inside the Rattle checkout)}"
: "${PROOF_MODULE:=${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/lanes/lib-money/module}"
: "${BAZEL:=$(command -v bazel || true)}"
: "${PYTHON:=python3}"
lib=$RATTLE_LIBRARY
mkdir -p "$OUT"; rm -f "$OUT/mutants.json"   # of an earlier run

crates=(
    core="$lib/core/src/lib.rt"
    os="$lib/os/src/lib.rt,core"
    access="$lib/access/src/lib.rt,core,os"
    heap="$lib/heap/src/lib.rt,core,access,os"
    global="$lib/global/src/lib.rt,core"
    alloc="$lib/alloc/src/lib.rt,core,global"
    std="$lib/std/src/lib.rt,core,access,alloc,global,heap,os"
    cascabel_money="$here/src/lib.rt,core,std"
    cascabel_json="$root/json/src/lib.rt,core,std"
    db_schema="$root/db/schema/src/lib.rt,core,std"
    cascabel_money_decl="$here/decl/src/lib.rs,core,std,cascabel_money,cascabel_json,db_schema"
)
build() {   # NAME ROOT,DEPS
    "$RATTLE" build --unproved ${RATTLE_FLAGS:-} --crate-name "$1" --output "$OUT/$1" \
        --library-crates core,os,access,heap,global,alloc,std "${crates[@]}" "$1=$2"
}

echo "== unproved builds"
build money_check "$here/tests/self_check.rs,core,std,cascabel_money,cascabel_money_decl,cascabel_json,db_schema"
build money_invoice "$here/examples/invoice.rs,core,std,cascabel_money,cascabel_money_decl"
build money_billing "$here/examples/billing.rs,core,std,cascabel_money,cascabel_money_decl,cascabel_json,db_schema"

echo "== self-check"
"$OUT/money_check" | tee "$OUT/money_check.out"
checks=$(sed -n 's/^money_check: \([1-9][0-9]*\) checks, 0 failed$/\1/p' "$OUT/money_check.out")
[ -n "$checks" ] || { echo "FAIL: self-check" >&2; exit 1; }

echo "== the USAGE examples"
"$OUT/money_invoice" > "$OUT/invoice.out"
diff -u "$here/examples/invoice.out" "$OUT/invoice.out" || { echo "FAIL: example output changed" >&2; exit 1; }
"$OUT/money_billing" > "$OUT/billing.out"
diff -u "$here/examples/billing.out" "$OUT/billing.out" || { echo "FAIL: billing example output changed" >&2; exit 1; }
awk '/^```rust$/ {on=1; next} /^```$/ {on=0} on' "$here/USAGE.md" > "$OUT/usage-example.rs"
cat "$here/examples/invoice.rs" "$here/examples/billing.rs" > "$OUT/usage-want.rs"
diff -u "$OUT/usage-want.rs" "$OUT/usage-example.rs" || { echo "FAIL: USAGE.md does not quote examples/invoice.rs and examples/billing.rs" >&2; exit 1; }
echo "examples/invoice.rs, examples/billing.rs: built, ran, output and USAGE.md match"

echo "== sweep against Python's decimal"
"$PYTHON" -I "$here/scripts/sweep.py" "$OUT/money_check" "${SWEEP_N:-50000}" "${SWEEP_SEED:-20261218}" "$OUT/sweep.json"

echo "== must not compile (broken/)"
refused=0
refuse() {   # FILE PATTERN
    if build demo "$here/broken/$1,core,std,cascabel_money" > "$OUT/demo.log" 2>&1; then
        echo "FAIL: Rattle accepted broken/$1" >&2; exit 1
    fi
    [ "$(grep -c '^error' "$OUT/demo.log")" = 1 ] && grep -qF "$2" "$OUT/demo.log" ||
        { echo "FAIL: broken/$1: expected one error with: $2" >&2; cat "$OUT/demo.log" >&2; exit 1; }
    echo "broken/$1: refused ($(grep -m1 '^error' "$OUT/demo.log"))"
    refused=$((refused + 1))
}
refuse add_currencies.rs 'expected `Money<USD>`, found `Money<EUR>`'
refuse wrong_way_rate.rs 'expected `Rate<USD, EUR>`, found `Rate<EUR, USD>`'
refuse forge_decimal.rs '`Decimal` has no visible field `neg`'
refuse unnamed_rounding.rs 'this call takes 2 arguments, but has 1'
refuse store_wrong_currency.rs 'expected `Money<EUR>`, found `Money<USD>`'
refuse own_currency.rs 'needs an impl of `Sealed`'
refuse forge_any_money.rs '`AnyMoney` has no visible field `neg`'
refuse any_as_typed.rs 'expected `Money<USD>`, found `AnyMoney`'
refuse mix_any_and_typed.rs 'expected `AnyMoney`, found `Money<EUR>`'

verdict="not run"; axioms=""; unproved=""
[ "${MUTATE:-}" != 1 ] || [ "${PROVE:-1}" = 1 ] || { echo "FAIL: MUTATE=1 needs PROVE=1" >&2; exit 1; }
if [ "${PROVE:-1}" != 0 ] && { [ -n "${PROVE:-}" ] || { [ -x "$BAZEL" ] && [ -f "$PROOF_MODULE/MODULE.bazel" ]; }; }; then
    echo "== verified build (in $PROOF_MODULE)"
    code=0; BAZEL="$BAZEL" "$root/tools/evidence/proved-build.sh" "$PROOF_MODULE" "$OUT/verified.log" //money:cascabel_money || code=$?
    [ $code != 2 ] || { echo "FAIL: no proof ran, so status.json is not written" >&2; exit 1; }
    if [ $code = 0 ]; then
        verdict="proved"
    else
        verdict="fails"; [ ! -f "$OUT/verified.log" ] || grep -E '^error|goal ' "$OUT/verified.log" | head -20 >&2 || true
    fi
    theorem=$(cd "$PROOF_MODULE" && "$BAZEL" aquery 'mnemonic("RattleTheorem", //money:cascabel_money)' 2>/dev/null) && grep -q 'Mnemonic: RattleTheorem' <<< "$theorem" ||
        { echo "FAIL: bazel aquery does not show the theorem, so its axioms are not known" >&2; exit 1; }
    words() {
        awk -v flag="$1" '$1 == flag { getline; gsub(/[ \\'"'"']/, ""); print }' <<< "$theorem" | sort -u | paste -sd, -
    }
    axioms=$(words --axiom); unproved=$(words --unproved-module)
    echo "bazel build //money:cascabel_money: $verdict; axioms: ${axioms:-none}; unproved modules: ${unproved:-none}"
    if [ "${MUTATE:-1}" = 1 ] && [ "$verdict" = proved ]; then
        echo "== planted bugs"
        "$PYTHON" -I "$here/scripts/mutate.py" "$OUT/mutants.json" || { echo "FAIL: a planted bug was accepted, or could not be tried" >&2; exit 1; }
    fi
fi

echo "== status.json"
# Written to $OUT; WRITE_STATUS=1 also copies it over the committed money/status.json
# (which tools/agent/check --write-status normally owns), so a plain run leaves the
# checkout clean.
[ "$verdict" != proved ] || "${PYTHON:-python3}" "$root/tools/evidence/sources.py" check "$OUT/verified.log.sources" || { echo "FAIL: a source changed since the proof, so status.json is not written" >&2; exit 1; }
"$PYTHON" -I "$here/scripts/status.py" "$here" "$OUT" "$verdict" "$checks" "$refused" "$axioms" "$unproved" > "$OUT/status.json"
cat "$OUT/status.json"
if [ "${WRITE_STATUS:-0}" = 1 ]; then cp "$OUT/status.json" "$here/status.json"; fi
[ "$verdict" = proved ] || [ "${PROVE:-1}" = 0 ] || { echo "FAIL: verified build $verdict" >&2; exit 1; }
echo "money check: all passed"
