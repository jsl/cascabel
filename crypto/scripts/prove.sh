#!/usr/bin/env bash
# The verified build of cascabel_crypto, and the planted bugs, run from a lane module (Bazel),
# following ${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/proofs/PROVING.md. Writes crypto/proof-results.json, which
# scripts/status.py reads. Shuts its Bazel servers down at the end.
#
#   crypto/scripts/prove.sh                 # trial, build, axioms, 14 mutants (about 2 min warm)
#   SKIP_MUTANTS=1 crypto/scripts/prove.sh  # without the mutants
# MOD    the lane module: MODULE.bazel, .bazelrc, .bazelversion and a symlink crypto -> this crate
#        (default ${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/lanes/lib-crypto/proof/module). Mutants use MOD_BROKEN.
set -uo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
MOD=${MOD:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/lanes/lib-crypto/proof/module}
MOD_BROKEN=${MOD_BROKEN:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/lanes/lib-crypto/proof/broken}
BAZEL=${BAZEL:-$(command -v bazel || true)}
[ -f "$MOD/MODULE.bazel" ] && [ -e "$MOD/crypto" ] || { echo "no lane module at $MOD (see PROOF-STATUS.md, Reproduce)" >&2; exit 2; }
cd "$MOD"
"$BAZEL" run //crypto:cascabel_crypto.dev -- --threads 6 > "$MOD/dev.log" 2>&1; dev=$?
start=$(date +%s)
"$BAZEL" build //crypto:cascabel_crypto > "$MOD/build.log" 2>&1; build=$?
seconds=$(( $(date +%s) - start ))
theorem=$("$BAZEL" aquery 'mnemonic("RattleTheorem", //crypto:cascabel_crypto)' 2>/dev/null)
axioms=$(grep -o -- '--axiom [^ ]*' <<< "$theorem" | awk '{print $2}' | sort -u | tr '\n' ' ')
unproved=$(grep -o -- '--unproved-module [^ ]*' <<< "$theorem" | awk '{print $2}' | sort -u | tr '\n' ' ')
echo "trial exit $dev, build exit $build (${seconds}s), axioms: ${axioms:-none}, unproved modules: ${unproved:-none}"
mutants=null
if [ "${SKIP_MUTANTS:-0}" != 1 ]; then
    MOD="$MOD_BROKEN" OUT="$MOD_BROKEN/mutants.json" python3 "$here/scripts/mutate.py"
    mutants=$(cat "$MOD_BROKEN/mutants.json")
    (cd "$MOD_BROKEN" && "$BAZEL" shutdown)
fi
python3 - "$dev" "$build" "$seconds" "$axioms" "$unproved" > "$here/proof-results.json" <<PY
import json, sys, datetime
dev, build, seconds, axioms, unproved = sys.argv[1:6]
print(json.dumps({
    "trial": {"command": "bazel run //crypto:cascabel_crypto.dev -- --threads 6", "exit": int(dev)},
    "build": {"command": "bazel build //crypto:cascabel_crypto", "exit": int(build), "seconds": int(seconds)},
    "axioms": axioms.split(), "unproved_modules": unproved.split(),
    "mutants": json.loads('''$mutants'''),
    "date": datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%MZ"),
}, indent=1))
PY
"$BAZEL" shutdown
[ "$build" = 0 ]
