#!/bin/bash
# Lays out an out-of-tree Bazel module at OUT for proving this crate with Rattle's rules
# (see ${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/proofs/PROVING.md): MODULE.bazel with Rattle's rules_rust
# toolchain block, the shared-cache .bazelrc, a BUILD.bazel with `rattle_library`, and
# symlinks to this folder's src/, specs/ and proofs/ (so edits here are what gets proved).
#   scripts/proof-module.sh ${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/proofs/json/mod
#   cd ${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/proofs/json/mod
#   bazel run //:cascabel_json.dev -- --threads 8    # trial, no verdict
#   bazel build //:cascabel_json                     # the real check
set -eu
here=$(cd "$(dirname "$0")/.." && pwd)
out=${1:?usage: proof-module.sh OUT}
template=${TEMPLATE:-$here/..}
mkdir -p "$out"
sed 's/module(name = "cascabel")/module(name = "cascabel_json")/' "$template/MODULE.bazel" > "$out/MODULE.bazel"
cp "$template/.bazelrc" "$template/.bazelversion" "$template/.gitignore" "$out/"
printf 'common --override_module=rattle=%s\n' "${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}" > "$out/.bazelrc.user"
for d in src specs proofs; do ln -sfn "$here/$d" "$out/$d"; done
cat > "$out/BUILD.bazel" <<'B'
load("@rattle//bazel:rules.bzl", "rattle_library")

rattle_library(
    name = "cascabel_json",
    deps = ["@rattle//library/std"],
    visibility = ["//visibility:public"],
)
B
echo "laid out $out"
