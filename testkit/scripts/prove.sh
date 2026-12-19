#!/usr/bin/env bash
# The verified build of cascabel_testkit (${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/proofs/PROVING.md), from a lane
# module that symlinks testkit/ and db/schema/ of this checkout:
#
#   MOD=${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/lanes/lib-testkit/proof/module OUT=... testkit/scripts/prove.sh
#
# MOD must hold MODULE.bazel (Rattle by local_path_override), .bazelrc and .bazelversion as in
# PROVING.md §1. Writes $OUT/testkit/proof.log, which check-with-rattle.sh reads (PROOF_LOG).
set -euo pipefail
kit=$(cd "$(dirname "$0")/.." && pwd)
mod=${MOD:?set MOD to a lane module folder}
out=${OUT:-$kit/../build}
bazel=${BAZEL:-$(command -v bazel || true)}
mkdir -p "$out/testkit" "$mod/db"
ln -sfn "$kit" "$mod/testkit"
ln -sfn "$kit/../db/schema" "$mod/db/schema"
cd "$mod"
"$bazel" run //testkit:cascabel_testkit.dev -- --threads 8 2>&1 | tee "$out/testkit/proof-dev.log" | grep -E 'passes|^error|goal ' || true
set +e
"$bazel" build //testkit:cascabel_testkit > "$out/testkit/proof.log" 2>&1
code=$?
set -e
grep -E 'INFO: Build|^ERROR|goal ' "$out/testkit/proof.log" | head -20
echo "bazel build //testkit:cascabel_testkit: exit $code"
exit $code
