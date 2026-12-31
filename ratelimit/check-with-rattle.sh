#!/usr/bin/env bash
# Checks crate cascabel_ratelimit and its shell with real Rattle, then writes status.json from
# the results:
#   1. unproved builds (`rattle build --unproved`) of the self-check and the USAGE example,
#      both run; USAGE.md must show examples/usage.rs exactly;
#   2. every file in broken/ must be refused, each with its expected error;
#   3. unless VERIFY=0 (or, if VERIFY is not set, there is no Bazel or no module): the verified build (Bazel) of the pure crate, in a lane module
#      (MODULE_DIR, which holds MODULE.bazel, .bazelrc, .bazelversion and a symlink
#      `ratelimit` -> this folder; see PROOF-STATUS.md);
#   4. with MUTATE=1: the planted bugs of scripts/mutate.py (each must be refused).
#
#   OUT=/some/scratch/dir ./check-with-rattle.sh
#
# RATTLE (default ${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/build/rattle), RATTLE_LIBRARY, RATTLE_FLAGS as in
# ../build.sh. In an unproved build contracts are not read and plain Rattle has no run-time
# bounds checks: only step 3 is evidence for the contracts.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd -P)   # -P: also when it is started through the link in the module
root=$(cd "$here/.." && pwd)
checkout=${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}
: "${RATTLE:=$checkout/build/rattle}"
: "${RATTLE_LIBRARY:=$checkout/library}"
: "${OUT:?set OUT to a scratch directory (never inside the Rattle checkout)}"
: "${MODULE_DIR:=${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/lanes/lib-ratelimit/module}"
: "${BAZEL:=$(command -v bazel || true)}"
lib=$RATTLE_LIBRARY
mkdir -p "$OUT"

std=(
    core="$lib/core/src/lib.rt"
    os="$lib/os/src/lib.rt,core"
    access="$lib/access/src/lib.rt,core,os"
    heap="$lib/heap/src/lib.rt,core,access,os"
    global="$lib/global/src/lib.rt,core"
    alloc="$lib/alloc/src/lib.rt,core,global"
    std="$lib/std/src/lib.rt,core,access,alloc,global,heap,os"
)
crates=(
    cascabel_json="$root/json/src/lib.rt,core,std"
    cascabel_authz="$root/authz/src/lib.rt,core,std"
    cascabel_ratelimit="$here/src/lib.rt,core,std"
    cascabel_ratelimit_shell="$here/shell/src/lib.rs,core,std,cascabel_json,cascabel_authz,cascabel_ratelimit"
)
build() {   # NAME ROOT
    "$RATTLE" build --unproved ${RATTLE_FLAGS:-} --crate-name "$1" --output "$OUT/$1" \
        --library-crates core,os,access,heap,global,alloc,std "${std[@]}" "${crates[@]}" \
        "$1=$2,core,std,cascabel_ratelimit,cascabel_ratelimit_shell"
}

echo "== ratelimit: self-check and USAGE example (unproved builds)"
build ratelimit_check "$here/tests/self_check.rs"
"$OUT/ratelimit_check" | tee "$OUT/ratelimit_check.out"
passed=$(sed -n 's/^ratelimit_check: \([0-9]*\) passed, \([0-9]*\) failed$/\1/p' "$OUT/ratelimit_check.out")
failed=$(sed -n 's/^ratelimit_check: \([0-9]*\) passed, \([0-9]*\) failed$/\2/p' "$OUT/ratelimit_check.out")
build ratelimit_usage "$here/examples/usage.rs"
"$OUT/ratelimit_usage" > "$OUT/ratelimit_usage.out"
grep -q '^| `sign_in_ip` | sliding window | IP address and route | 10 per 1 min |' "$OUT/ratelimit_usage.out" &&
    [ "$(grep -c '^401 wrong name or password$' "$OUT/ratelimit_usage.out")" = 5 ] &&
    [ "$(grep -c '^429 Retry-After: 1$' "$OUT/ratelimit_usage.out")" = 2 ] &&
    grep -q '^api: 20 of 25 served$' "$OUT/ratelimit_usage.out" ||
    { echo "FAIL: examples/usage.rs output" >&2; cat "$OUT/ratelimit_usage.out" >&2; exit 1; }
echo "usage example: 5 failed sign-ins, then 429 twice; api 20 of 25"
# USAGE.md shows the example verbatim (between the ```rust fence after "## A complete example").
awk '/^## A complete example/{f=1} f&&/^```rust$/{p=1; next} p&&/^```$/{exit} p' "$here/USAGE.md" > "$OUT/usage-from-md.rs"
cmp -s "$OUT/usage-from-md.rs" "$here/examples/usage.rs" ||
    { echo "FAIL: USAGE.md and examples/usage.rs differ" >&2; diff "$OUT/usage-from-md.rs" "$here/examples/usage.rs" >&2; exit 1; }
echo "USAGE.md shows examples/usage.rs exactly"

echo "== ratelimit: what must not compile (broken/)"
refused=0
refuse() {   # FILE PATTERN
    if build demo "$here/broken/$1" > "$OUT/demo.log" 2>&1; then
        echo "FAIL: Rattle accepted broken/$1" >&2; exit 1
    fi
    [ "$(grep -c '^error' "$OUT/demo.log")" = 1 ] && grep -qF "$2" "$OUT/demo.log" ||
        { echo "FAIL: broken/$1: expected one error with: $2" >&2; cat "$OUT/demo.log" >&2; exit 1; }
    echo "broken/$1: refused ($(grep -m1 '^error' "$OUT/demo.log"))"
    refused=$((refused + 1))
}
refuse forget_attempt.rs "a value that can't be dropped is lost here"
refuse forge_retry.rs '`RetryAfter` has no visible field `seconds`'
refuse forge_decision.rs '`Decision` has no visible field `allowed`'
refuse raw_params.rs '`Params` has no visible field `kind`'
refuse stringly_limit.rs 'expected `LimitRef`, found `&str`'
refuse sign_in_without_gate.rs 'expected `SignInGate`, found `LimitRef`'
refuse session_without_gate.rs '`SignedIn` has no visible field `_gate`'

verified="not run"
if [ "${VERIFY:-1}" != 0 ] && { [ -n "${VERIFY:-}" ] || { [ -x "$BAZEL" ] && [ -f "$MODULE_DIR/MODULE.bazel" ]; }; }; then
    echo "== ratelimit: verified build (bazel build //ratelimit:cascabel_ratelimit in $MODULE_DIR)"
    code=0; BAZEL="$BAZEL" "$root/tools/evidence/proved-build.sh" "$MODULE_DIR" "$OUT/verified.log" //ratelimit:cascabel_ratelimit || code=$?
    [ $code != 2 ] || { echo "FAIL: no proof ran, so status.json is not written" >&2; exit 1; }
    if [ $code = 0 ]; then
        verified="proved"
        echo "verified build: exit 0"
    else
        verified="FAILS"
        [ ! -f "$OUT/verified.log" ] || grep -E '^error|^    goal' "$OUT/verified.log" | head -20 >&2 || true
        echo "FAIL: the verified build did not pass (log: $OUT/verified.log)" >&2
    fi
fi
mutants="not run"
[ "${MUTATE:-0}" != 1 ] || [ "$verified" != "not run" ] || { echo "FAIL: MUTATE=1 needs the verified build" >&2; exit 1; }
if [ "${MUTATE:-0}" = 1 ] && [ "$verified" = proved ]; then
    code=0; python3 "$here/scripts/mutate.py" | tee "$OUT/mutate.log" || code=$?
    case $code in 0) mutants="all refused" ;; 1) mutants="SOME ACCEPTED" ;; *) echo "FAIL: the planted bugs could not be tried, so status.json is not written" >&2; exit 1 ;; esac
fi

[ "$verified" != proved ] || "${PYTHON:-python3}" "$root/tools/evidence/sources.py" check "$OUT/verified.log.sources" || { echo "FAIL: a source changed since the proof, so status.json is not written" >&2; exit 1; }
python3 "$here/scripts/status.py" "$here" "$verified" "$passed" "$failed" "$refused" "$mutants" "$OUT/mutate.log" > "$here/status.json"
echo "wrote status.json (verified build: $verified; self-check $passed passed, $failed failed; broken refused $refused; mutants: $mutants)"
# One test for each: in an && list, set -e does not stop at the first that is false.
[ "${passed:-0}" -gt 0 ] && [ "$failed" = 0 ] || { echo "FAIL: ratelimit_check" >&2; exit 1; }
[ "$verified" != FAILS ] || { echo "FAIL: the verified build" >&2; exit 1; }
[ "$mutants" != "SOME ACCEPTED" ] || { echo "FAIL: the planted bugs" >&2; exit 1; }
echo "ratelimit check: all passed (verified build: $verified)"
