#!/usr/bin/env bash
# The verified build of cascabel_observe, in a lane module of its own (PROVING.md):
#   scripts/prove.sh MODULE_DIR
# (and the shell's, //observe/shell:cascabel_observe_shell: the dialect's safety proof, no contracts)
# makes MODULE_DIR (MODULE.bazel, .bazelrc, .bazelversion copied from the shared proof setup;
# `observe`, `json`, `authz` linked to this repository), runs the `.dev` trial and
# `bazel build //observe:cascabel_observe`, and writes MODULE_DIR/proved.json and open.json.
#
# The verdict line is one of:
#   VERDICT: proved            the build exited 0
#   VERDICT: proved (own checks; build blocked upstream by cascabel_json)
#       cascabel_observe's contracts, theorem, tests theorem and typing all passed and the only
#       failed action is cascabel_json's theorem (its decode clauses are open upstream)
#   VERDICT: FAILS             a check of cascabel_observe itself failed
set -uo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
root=$(cd "$here/.." && pwd)
mod=${1:?usage: prove.sh MODULE_DIR}
BAZEL=${BAZEL:-$(command -v bazel || true)}
TEMPLATE=${TEMPLATE:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/lanes/lib-observe/module}
mkdir -p "$mod"
for f in MODULE.bazel .bazelrc .bazelversion; do
    [ -e "$mod/$f" ] || cp "$TEMPLATE/$f" "$mod/$f"
done
[ -e "$mod/BUILD.bazel" ] || touch "$mod/BUILD.bazel"
for d in observe json authz; do ln -sfn "$root/$d" "$mod/$d"; done
cd "$mod"
"$BAZEL" run //observe:cascabel_observe.dev -- --threads 8 > dev.log 2>&1
trial=$?
grep -E 'passes its trial|^error' dev.log | head -20
"$BAZEL" build //observe:cascabel_observe //observe/shell:cascabel_observe_shell > build.log 2>&1
code=$?
grep -E '^ERROR|Build completed' build.log | cut -c1-160
# With --keep_going (in .bazelrc) every action that does not depend on a failed one still runs,
# and cascabel_observe's contracts, theorem and typing do not read cascabel_json's theorem
# (`bazel aquery 'mnemonic("RattleTheorem", //observe:cascabel_observe)'`). So when the only
# failure is cascabel_json's theorem, every check of cascabel_observe passed. (Outputs fetched
# from the disk cache are not always written to bazel-bin, so their presence proves nothing.)
uses_json_theorem=$("$BAZEL" aquery 'mnemonic("RattleTheorem|RattleTyping|RattleContracts", //observe:cascabel_observe + //observe/shell:cascabel_observe_shell)' 2>/dev/null | grep -c 'json/cascabel_json.theorem' || true)
fresh=$([ "$uses_json_theorem" = 0 ] && echo 1 || echo 0)
own_failed=$(grep -cE 'of //observe(/shell)?:cascabel_observe(_shell)?(\.tests)? failed' build.log || true)
others=$(grep -E '^ERROR: .* failed' build.log | grep -vc 'Checking the theorem of //json:cascabel_json failed' || true)
names=$(python3 "$here/scripts/contracts.py")
if [ "$trial" = 0 ] && [ "$code" = 0 ]; then
    echo "VERDICT: proved"; echo "$names" > proved.json; echo "[]" > open.json
elif [ "$trial" = 0 ] && [ "$own_failed" = 0 ] && [ "$others" = 0 ] && [ "$fresh" = 1 ]; then
    echo "VERDICT: proved (own checks; build blocked upstream by cascabel_json)"; echo "$names" > proved.json; echo "[]" > open.json
else
    echo "VERDICT: FAILS"; echo "[]" > proved.json
    grep -oE '^error: `[^`]+`' dev.log | sed 's/error: `//; s/`//' | python3 -c 'import sys,json; print(json.dumps([l.strip() for l in sys.stdin if l.strip()]))' > open.json
fi
