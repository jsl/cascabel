#!/usr/bin/env bash
# cascabel_observe's check: unproved builds with the real Rattle compiler (types and
# linearity are checked; contracts are not), then
#   1. tests/self_check.rs, run: the counted checks;
#   2. examples/minimal.rs, run: the example USAGE.md quotes, compared with its expected output;
#   3. broken/*.rs, each of which MUST be refused with the error named in its first line;
#   4. with PROVE=1 (the default when Bazel is at $BAZEL): the verified build of the pure
#      crate in a scratch module, and with MUTATE=1 the planted bugs (scripts/mutate.py);
#   5. status.json, written from the results of 1 to 4.
#
#   OUT=/some/scratch/dir ./check-with-rattle.sh
#
# RATTLE (default ${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/build/rattle), RATTLE_LIBRARY, RATTLE_FLAGS,
# BAZEL (default bazel), PROVE (1/0), MUTATE (0/1).
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/.." && pwd)
: "${RATTLE:=${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/build/rattle}"
: "${RATTLE_LIBRARY:=${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/library}"
: "${OUT:?set OUT to a scratch directory (never inside the Rattle checkout)}"
: "${BAZEL:=$(command -v bazel || true)}"
if [ -z "${PROVE:-}" ]; then if [ -x "$BAZEL" ]; then PROVE=1; else PROVE=0; fi; fi
: "${MUTATE:=0}"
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
ours=(
    cascabel_json="$root/json/src/lib.rt,core,std"
    cascabel_authz="$root/authz/src/lib.rt,core,std"
    cascabel_observe="$here/src/lib.rt,core,std,cascabel_json,cascabel_authz"
    cascabel_observe_shell="$here/shell/src/lib.rs,core,std,cascabel_json,cascabel_authz,cascabel_observe"
)
deps="core,std,cascabel_json,cascabel_authz,cascabel_observe,cascabel_observe_shell"

# build NAME ROOT: links ROOT as binary NAME over std and the four crates.
build() {
    "$RATTLE" build --unproved ${RATTLE_FLAGS:-} \
        --crate-name "$1" --output "$OUT/$1" \
        --library-crates core,os,access,heap,global,alloc,std \
        "${std_crates[@]}" "${ours[@]}" "$1=$2,$deps"
}

echo "== build (unproved): cascabel_observe, cascabel_observe_shell, observe_check, observe_example"
build observe_check "$here/tests/self_check.rs"
build observe_example "$here/examples/minimal.rs"

echo "== self-check"
"$OUT/observe_check" | tee "$OUT/self_check.log"
summary=$(grep -E '^observe self-check: [1-9][0-9]* checks, 0 failed' "$OUT/self_check.log") || { echo "FAIL: self-check"; exit 1; }
checks=$(sed -E 's/^observe self-check: ([0-9]+) checks.*/\1/' <<< "$summary")

echo "== example (USAGE.md)"
"$OUT/observe_example" > "$OUT/example.out"
diff -u "$here/examples/minimal.expected" "$OUT/example.out" || { echo "FAIL: example output differs from examples/minimal.expected"; exit 1; }
echo "example output matches examples/minimal.expected"
awk '/^```rust$/{f=1; next} /^```$/{if (f) exit} f' "$here/USAGE.md" > "$OUT/usage_example.rs"
cmp -s "$OUT/usage_example.rs" "$here/examples/minimal.rs" || { echo "FAIL: the example in USAGE.md differs from examples/minimal.rs"; exit 1; }
echo "USAGE.md quotes examples/minimal.rs exactly"

echo "== must-not-compile demos"
refused=0
for f in "$here"/broken/*.rs; do
    name=$(basename "$f" .rs)
    want=$(sed -n 's/^\/\/[ \t]*expect:[ \t]*//p' "$f")
    [ -n "$want" ] || { echo "FAIL: broken/$name.rs has no // expect: header"; exit 1; }
    if build "broken_$name" "$f" > "$OUT/broken_$name.log" 2>&1; then
        echo "FAIL: broken/$name.rs compiled"; exit 1
    fi
    while IFS= read -r line; do
        if ! grep -qF -- "$line" "$OUT/broken_$name.log"; then
            echo "FAIL: broken/$name.rs refused, but without \"$line\":"; cat "$OUT/broken_$name.log"; exit 1
        fi
    done <<< "$want"
    echo "refused as expected: broken/$name.rs  ($want)"
    refused=$((refused + 1))
done

proved_json="[]"; open_json="[]"; axioms_json="[]"; unproved_json="[]"; verdict="not run"
[ "$MUTATE" != 1 ] || [ "$PROVE" = 1 ] || { echo "FAIL: MUTATE=1 needs PROVE=1 and a Bazel that can run" >&2; exit 1; }
if [ "$PROVE" = 1 ]; then
    echo "== verified build of cascabel_observe (Bazel)"
    "$here/scripts/prove.sh" "$OUT/proof" | tee "$OUT/prove.log"
    verdict=$(sed -n 's/^VERDICT: //p' "$OUT/prove.log")
    case "$verdict" in proved*) ;; *) echo "FAIL: the verified build refused cascabel_observe"; exit 1 ;; esac
    proved_json=$(cat "$OUT/proof/proved.json")
    open_json=$(cat "$OUT/proof/open.json")
    axioms_json=$(cat "$OUT/proof/axioms.json")
    unproved_json=$(cat "$OUT/proof/unproved.json")
    if [ "$MUTATE" = 1 ]; then
        python3 "$here/scripts/mutate.py" | tee "$OUT/mutate.log"
        grep -q 'planted bugs refused' "$OUT/mutate.log" && ! grep -q '^ACCEPTED' "$OUT/mutate.log" || { echo "FAIL: a planted bug was accepted"; exit 1; }
    fi
fi
mutants='"none run"'
if [ "$PROVE" = 1 ] && [ "$MUTATE" = 1 ]; then
    mutants="{\"refused\":$(grep -c '^REFUSED' "$OUT/mutate.log" || true),\"planted\":$(grep -cE '^(REFUSED|ACCEPTED)' "$OUT/mutate.log" || true)}"
fi

[ "$PROVE" != 1 ] || "${PYTHON:-python3}" "$here/../tools/evidence/sources.py" check "$OUT/proof/build.log.sources" || { echo "FAIL: a source changed since the proof, so status.json is not written" >&2; exit 1; }
cat > "$here/status.json" <<JSON
{"crate":"cascabel_observe","verdict":"$verdict","proved":$proved_json,"open":$open_json,
 "tested":{"self_checks":$checks,"must_not_compile_refused":$refused,"planted_bugs":$mutants},
 "axioms":$axioms_json,"unproved_modules":$unproved_json,
 "no_contract_proved_safe_only":$(python3 "$here/scripts/contracts.py" --uncovered),
 "open_tested_only":["a whole line is in cascabel_json's grammar","push_u64/push_i64 write the decimal of their number"],
 "trusted":["cascabel_observe_shell (Rust dialect: sinks, clock, getrandom, registry, describe)","SHA-256/HMAC compute those functions (tested in authz)"]}
JSON
echo "wrote $here/status.json"
echo "observe check: all passed (verified build: $verdict)"
