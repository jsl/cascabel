#!/usr/bin/env bash
# The verified build of cascabel_testkit (${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/proofs/PROVING.md), from a lane
# module that symlinks testkit/ and db/schema/ of this checkout:
#
#   MOD=${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/lanes/lib-testkit/proof/module OUT=... testkit/scripts/prove.sh
#
# MOD must hold MODULE.bazel (Rattle by local_path_override), .bazelrc and .bazelversion as in
# PROVING.md §1. Writes $OUT/testkit/proof.log and proof.log.sources, which check-with-rattle.sh reads (PROOF_LOG).
set -euo pipefail
kit=$(cd "$(dirname "$0")/.." && pwd -P)   # -P: also when it is started through the link in the module
mod=${MOD:?set MOD to a lane module folder}
out=${OUT:-$kit/../build}
bazel=${BAZEL:-$(command -v bazel || true)}
case $PWD/$0/$out/$mod in *$'\n'*) echo "prove.sh: refusing a path with a newline" >&2; exit 2 ;; esac   # $(pwd) drops one at the end and names the folder beside it
mkdir -p "$out/testkit" "$mod/db"; out=$(cd "$out" && pwd)
ln -sfnT "$kit" "$mod/testkit"   # -T: never into a folder that has the name already
ln -sfnT "$kit/../db/schema" "$mod/db/schema"
cd "$mod"
set +e
"$bazel" run //testkit:cascabel_testkit.dev -- --threads 8 > "$out/testkit/proof-dev.log" 2>&1; trial=$?
grep -E 'passes|^error|goal ' "$out/testkit/proof-dev.log"
# proved-build.sh owns proof.log and proof.log.sources under proof.log.lock (never remove them unlocked).
BAZEL="$bazel" "$kit/../tools/evidence/proved-build.sh" "$PWD" "$out/testkit/proof.log" //testkit:cascabel_testkit
code=$?
[ ! -f "$out/testkit/proof.log" ] || grep -E 'INFO: Build|^ERROR|goal ' "$out/testkit/proof.log" | head -20
echo "trial: exit $trial; bazel build //testkit:cascabel_testkit: exit $code"
if [ "$code" = 0 ] && [ "$trial" != 0 ]; then
    # Invalidate the build result under the same lock so a failed trial never leaves a usable proof log.
    exec 9>>"$out/testkit/proof.log.lock"
    if python3 -B -c 'import fcntl; fcntl.flock(9, fcntl.LOCK_EX | fcntl.LOCK_NB)' 2>/dev/null; then
        rm -f -- "$out/testkit/proof.log" "$out/testkit/proof.log.sources"
    fi
    exec 9>&-
    echo "FAIL: the trial (see $out/testkit/proof-dev.log)" >&2
    exit 1
fi
exit $code
