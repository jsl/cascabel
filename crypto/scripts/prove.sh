#!/usr/bin/env bash
# The verified build of cascabel_crypto, and the planted bugs, run from a lane module (Bazel),
# following ${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/proofs/PROVING.md. Shuts its Bazel servers down at the end.
#
#   crypto/scripts/prove.sh                 # trial, build, axioms, planted bugs; writes crypto/proof-results.json
#   SKIP_MUTANTS=1 crypto/scripts/prove.sh  # without the planted bugs; leaves crypto/proof-results.json as it is and
#                                           # writes MOD/proof-only-results.json, with "mutants": "none run"
# MOD    the lane module: MODULE.bazel, .bazelrc, .bazelversion and a symlink crypto -> this crate
#        (default ${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/lanes/lib-crypto/proof/module). Mutants use MOD_BROKEN.
#
# If the build fails, or the proof has an axiom or an unproved module, either run writes crypto/proof-failed.json and tries
# no planted bugs. While it is there, scripts/status.py lists nothing as proved; the next run that proves the crate without
# them removes it. Git does not ignore it, so that it is seen.
#
#   exit 0  proved, without axioms or unproved modules, and every planted bug refused if they ran
#   exit 1  not proved (crypto/proof-failed.json), or a planted bug was accepted (it is in crypto/proof-results.json)
#   exit 2  no result: no proof ran (see tools/evidence/proved-build.sh), the axioms are not known, the planted bugs could
#           not be tried, or a source changed meanwhile. crypto/proof-results.json is left as it was
set -uo pipefail
unset CDPATH   # it could lead the next line into another checkout
here=$(cd "$(dirname "$0")/.." && pwd -P)   # -P: also when it is started through the link in the module
evidence=$(dirname "$here")/tools/evidence
MOD=${MOD:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/lanes/lib-crypto/proof/module}
MOD_BROKEN=${MOD_BROKEN:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/lanes/lib-crypto/proof/broken}
BAZEL=${BAZEL:-$(command -v bazel || true)}
stop() { echo "prove.sh: $1; crypto/proof-results.json is left as it was" >&2; exit 2; }
[ -f "$MOD/MODULE.bazel" ] && [ -e "$MOD/crypto" ] || { echo "no lane module at $MOD (see PROOF-STATUS.md, Reproduce)" >&2; exit 2; }
cd "$MOD" || exit 2
only=$MOD/proof-only-results.json failed=$here/proof-failed.json
rm -f -- "$only" || stop "cannot remove $only of an earlier run"
command -v -- "$BAZEL" > /dev/null || stop "no proof ran: no Bazel at ${BAZEL:-bazel}"
sources=$(python3 "$here/scripts/proof_sources.py") || stop "the sources cannot be listed"
same_sources() { [ "$(python3 "$here/scripts/proof_sources.py")" = "$sources" ] || stop "a source changed during this run"; }
# not_proved EXIT [AXIOMS UNPROVED]: marks the crate, and ends the run
not_proved() {
    python3 - "$sources" "$@" > "$failed" <<'PY' &&
import json, sys
sources, status, *rests_on = sys.argv[1:]
mark = {"sources": sources, "build": {"command": "bazel build //crypto:cascabel_crypto", "exit": int(status)}}
mark.update(zip(("axioms", "unproved_modules"), (names.split() for names in rests_on)))
print(json.dumps(mark))
PY
        echo "FAIL: not proved, planted bugs: none run; crypto/proof-failed.json says so until a run proves the crate" >&2 ||
        echo "FAIL: not proved, planted bugs: none run; crypto/proof-failed.json is not written, so scripts/status.py may not know of it" >&2
    exit 1
}
trap '"$BAZEL" shutdown' EXIT

"$BAZEL" run //crypto:cascabel_crypto.dev -- --threads 6 > "$MOD/dev.log" 2>&1; dev=$?
start=$(date +%s)
BAZEL="$BAZEL" "$evidence/proved-build.sh" "$MOD" "$MOD/build.log" //crypto:cascabel_crypto; build=$?
seconds=$(( $(date +%s) - start ))
[ $build -le 1 ] || stop "no proof ran"
same_sources
# At once, before anything else can stop this run: an older result says nothing about a build that has failed since.
if [ $build = 1 ]; then
    echo "trial exit $dev, build exit 1 (${seconds}s), see $MOD/build.log" >&2
    not_proved 1
fi

theorem=$("$BAZEL" aquery 'mnemonic("RattleTheorem", //crypto:cascabel_crypto)' 2>/dev/null) && grep -q 'Mnemonic: RattleTheorem' <<< "$theorem" ||
    stop "bazel aquery does not show the theorem, so its axioms are not known"
values() { awk -v flag="$1" '$1 == flag { getline; gsub(/[ \\\047]/, ""); print }' <<< "$theorem" | sort -u | tr '\n' ' '; }   # aquery writes a value on the line below its flag
axioms=$(values --axiom) && unproved=$(values --unproved-module) || stop "cannot read what bazel aquery shows"
echo "trial exit $dev, build exit 0 (${seconds}s), axioms: ${axioms:-none}, unproved modules: ${unproved:-none}"
[ -z "$axioms$unproved" ] || not_proved 0 "$axioms" "$unproved"   # in a full run too: the planted bugs might stop it before it has a result
rm -f -- "$failed" || stop "cannot remove $failed"

planted=0 mutants= result=$only
if [ "${SKIP_MUTANTS:-0}" != 1 ]; then
    mutants=$MOD_BROKEN/mutants.json result=$here/proof-results.json
    rm -f -- "$mutants" || stop "cannot remove $mutants of an earlier run"
    BAZEL="$BAZEL" MOD="$MOD_BROKEN" OUT="$mutants" python3 "$here/scripts/mutate.py"; planted=$?
    [ ! -d "$MOD_BROKEN" ] || (cd "$MOD_BROKEN" && "$BAZEL" shutdown)
    [ $planted -le 1 ] && [ -s "$mutants" ] || stop "the planted bugs could not be tried"
fi
same_sources
python3 "$evidence/sources.py" check "$MOD/build.log.sources" || stop "the proof is not of these sources"
python3 - "$result" "$sources" "$dev" "$seconds" "$axioms" "$unproved" "$mutants" <<'PY' || stop "cannot write $result"
import datetime, json, os, sys
result, sources, dev, seconds, axioms, unproved, mutants = sys.argv[1:]
text = json.dumps({
    "sources": sources,
    "trial": {"command": "bazel run //crypto:cascabel_crypto.dev -- --threads 6", "exit": int(dev)},
    "build": {"command": "bazel build //crypto:cascabel_crypto", "exit": 0, "seconds": int(seconds)},
    "axioms": axioms.split(), "unproved_modules": unproved.split(),
    "mutants": json.load(open(mutants, encoding="utf-8")) if mutants else "none run",
    "date": datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%MZ"),
}, indent=1)
with open(result + ".new", "w", encoding="utf-8") as f:
    f.write(text + "\n")
os.replace(result + ".new", result)   # never half a file
PY
[ -n "$mutants" ] || echo "planted bugs: none run; crypto/proof-results.json is left as it was, and this run's result is $only"
[ $planted = 0 ] || { echo "FAIL: a planted bug was accepted (see crypto/proof-results.json)" >&2; exit 1; }
