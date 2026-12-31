#!/usr/bin/env bash
# Tests the last part of ../check-with-rattle.sh, the proof step and the verdict, with a stand-in
# for Bazel: the check must not pass when the proof was asked for and did not succeed.
# Takes a second; needs no compiler. TMPDIR says where the scratch copy goes.
set -uo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
work=$(mktemp -d); trap 'rm -rf "$work"' EXIT
bad=0
# The stand-ins succeed or fail, and record the folder and arguments they were given.
for s in "proves 0" "refuses 1"; do
    set -- $s; printf '#!/bin/sh\necho "$PWD: $*" > "$ASKED"\n[ %s = 1 ] || echo "Target //jobs:cascabel_jobs up-to-date:"\nexit %s\n' "$2" "$2" > "$work/$1"; chmod +x "$work/$1"
done
# Exits 0 without building the target, as Bazel does with --nobuild or a tag filter in a bazelrc.
printf '#!/bin/sh\necho "INFO: Build completed successfully"\n' > "$work/bz_nothing"
# Checks the proof, which fails, only when asked for all outputs; a bazelrc made that not the default.
printf '#!/bin/sh\ncase " $* " in *" --output_groups=default "*) exit 1;; esac\necho "Target //jobs:cascabel_jobs up-to-date:"\n' > "$work/bz_code"
# Proves it, and somebody edits a source in the meantime.
printf '#!/bin/sh\necho >> src/lib.rt || echo >> jobs/src/lib.rt\n[ -z "${REFUSE:-}" ] || exit 1\necho "Target //jobs:cascabel_jobs up-to-date:"\n' > "$work/bz_edit"
chmod +x "$work/bz_nothing" "$work/bz_code" "$work/bz_edit"
# This one proves another checkout ("module", which holds the jobs crate too) but not this one ("root").
printf '#!/bin/sh\ncase $PWD in */module) echo "Target //jobs:cascabel_jobs up-to-date:"; exit 0;; esac\nexit 1\n' > "$work/one"; chmod +x "$work/one"
mkdir -p "$work/checkout/build" "$work/nobazel"; cp "$work/proves" "$work/checkout/build/rattle"
for t in python3 bash env grep sed cat; do ln -s "$(command -v $t)" "$work/nobazel/$t"; done

run() {   # NAME WANT(pass|fail) VERIFIED_BUILD(empty: no status.json is written) ENV...
    local name=$1 want=$2 verified=$3 t=$work/$1 got; shift 3
    mkdir -p "$t/root/jobs/src" "$t/res" "$t/module"; touch "$t/module/MODULE.bazel"
    [ -n "${NO_MODULE:-}" ] || touch "$t/root/MODULE.bazel"
    cp -r "$here" "$t/module/jobs"
    mkdir -p "$t/root/tools/evidence"; cp "$here/../tools/evidence/sources.py" "$t/root/tools/evidence/"
    cp -r "$here/scripts" "$here/BUILD.bazel" "$t/root/jobs/"; cp "$here/src/lib.rt" "$t/root/jobs/src/"
    # Paths go in as settings: as text of the script, one with $(...) in it would run.
    { echo 'set -euo pipefail; root=$T/root jobs=$T/root/jobs res=$T/res out=$T checkout=$CHECKOUT'
      awk '/^proof=/ || /^if \[ "\$\{PROVE:-1\}"/ { on = 1 } on' "$here/check-with-rattle.sh"; } > "$t/step.sh"
    grep -q 'jobs check:' "$t/step.sh" || { echo "FAIL: the proof step was not found in check-with-rattle.sh"; exit 1; }
    env -u PROOF_MODULE -u BAZEL -u MUTATE -u PROVE T="$t" CHECKOUT="${CHECKOUT:-$t/none}" CASCABEL_SCRATCH="$t/none" ASKED="$t/asked" PATH="$work/nobazel" "$@" bash "$t/step.sh" > "$t/log" 2>&1 && got=pass || got=fail
    if [ $got = "$want" ] && { { [ -z "$verified" ] && [ ! -e "$t/root/jobs/status.json" ]; } || { [ -n "$verified" ] && grep -qF "\"verified_build\": \"$verified\"" "$t/root/jobs/status.json" 2>/dev/null; }; } &&
        { [ "$want" = pass ] || ! grep -q 'all passed' "$t/log"; } &&
        { [ "$verified" = "exit 0" ] || [ -z "$verified" ] || ! grep -q '(proved)\|proof included' "$t/log"; }; then
        echo "ok   $name: $got, verified_build \"$verified\""
    else
        echo "FAIL $name: $got, wanted $want with verified_build \"$verified\""; sed 's/^/     /' "$t/log"; bad=1
    fi
}
asked() {   # NAME WANT: what the stand-in was asked to build, and where
    if [ "$(cat "$work/$1/asked" 2>/dev/null)" = "$2" ]; then echo "ok   $1: asked Bazel for ${2:-nothing}"
    else echo "FAIL $1: asked for \"$(cat "$work/$1/asked" 2>/dev/null)\", wanted \"$2\""; bad=1; fi
}
flags="--build --build_tag_filters= --nobuild_tests_only --run_validations --output_groups=default --show_result=1"
run proved pass "exit 0" BAZEL="$work/proves"
asked proved "$work/proved/root: build $flags //jobs:cascabel_jobs"
CHECKOUT=$work/checkout run proved_with_checkout pass "exit 0" BAZEL="$work/proves"
asked proved_with_checkout "$work/proved_with_checkout/root: build --override_module=rattle=$work/checkout $flags //jobs:cascabel_jobs"
# Another checkout whose own proof succeeds is no proof of this one, and is not even asked.
run other_checkout fail "not run" BAZEL="$work/proves" PROOF_MODULE="$work/other_checkout/module"
asked other_checkout ""
run other_checkout_while_this_fails fail "not run" BAZEL="$work/one" PROOF_MODULE="$work/other_checkout_while_this_fails/module"
run this_fails fail "exit 1" BAZEL="$work/one"
run prove_is_not_a_number fail "exit 1" PROVE=yes BAZEL="$work/refuses"
run refused fail "exit 1" BAZEL="$work/refuses"
NO_MODULE=1 run folder_without_module fail "not run" BAZEL="$work/proves"
run missing_bazel fail "not run" BAZEL="$work/no-such-bazel"
run no_bazel_on_path fail "not run"
run builds_nothing fail "not run" BAZEL="$work/bz_nothing"
run edited_meanwhile fail "" BAZEL="$work/bz_edit"
run edited_and_refused fail "" BAZEL="$work/bz_edit" REFUSE=1
run only_compiles fail "exit 1" BAZEL="$work/bz_code"
run mutate_without_proof fail "not run" PROVE=0 MUTATE=1 BAZEL="$work/proves"
run not_asked_for pass "not run" PROVE=0 BAZEL="$work/refuses"

# scripts/mutate.py: never replaces a jobs/ folder that it did not make, and counts nothing if Bazel built nothing.
mutate() {   # NAME WANT_STATUS WANT_TEXT BAZEL
    local status=0 left
    MOD="$work/$1" BAZEL="$4" ASKED="$work/asked" python3 "$here/scripts/mutate.py" > "$work/log" 2>&1 || status=$?
    left=$(cd "$work/$1" && find . -mindepth 1 | LC_ALL=C sort | paste -sd' ')
    if [ $status = "$2" ] && grep -q "$3" "$work/log" && [ "$left" = "$before" ]; then echo "ok   mutate, $1: exit $status, other files unchanged"
    else echo "FAIL mutate, $1: exit $status, wanted $2 and \"$3\"; files \"$left\", before \"$before\""; sed 's/^/     /' "$work/log"; bad=1; fi
}
module() { mkdir -p "$work/$1"; touch "$work/$1/MODULE.bazel" "$work/$1/.bazelrc" "$work/$1/.bazelversion"; }
listed() { before=$(cd "$work/$1" && find . -mindepth 1 | LC_ALL=C sort | paste -sd' '); }
module another_checkout; mkdir -p "$work/another_checkout/jobs/src"; echo "not yours" > "$work/another_checkout/jobs/src/lib.rt"; listed another_checkout
mutate another_checkout 2 "does not replace it" "$work/proves"
[ "$(cat "$work/another_checkout/jobs/src/lib.rt")" = "not yours" ] || { echo "FAIL: its source changed"; bad=1; }
module linked_jobs; ln -s "$work/another_checkout/jobs" "$work/linked_jobs/jobs"; listed linked_jobs
mutate linked_jobs 2 "does not replace it" "$work/proves"
module nothing_built; listed nothing_built
mutate nothing_built 2 "Bazel exits 0 without building //jobs:cascabel_jobs" "$work/bz_nothing"
module accepts_every_bug; listed accepts_every_bug
mutate accepts_every_bug 1 "^planted bugs: 0 of [1-9]" "$work/proves"
[ $bad = 0 ] && echo "proof step: all passed"
exit $bad
