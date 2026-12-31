#!/usr/bin/env bash
# The verified build of cascabel_observe, in a lane module of its own (PROVING.md):
#   scripts/prove.sh MODULE_DIR
# (and the shell's, //observe/shell:cascabel_observe_shell: the dialect's safety proof, no contracts)
# makes MODULE_DIR (MODULE.bazel, .bazelrc, .bazelversion copied from the shared proof setup;
# `observe`, `json`, `authz` linked to this repository), runs the `.dev` trial and
# `bazel build //observe:cascabel_observe`, and writes MODULE_DIR/proved.json and open.json.
#
# The verdict line is one of:
#   VERDICT: proved            the trial passed, the build exited 0 naming both targets, and aquery showed the theorem
#   VERDICT: FAILS             a check failed, here or in a crate that this one needs, or no proof ran (exit 1)
set -uo pipefail
here=$(cd "$(dirname "$0")/.." && pwd -P)   # -P: also when it is started through the link in the module
root=$(cd "$here/.." && pwd)
mod=${1:?usage: prove.sh MODULE_DIR}
case $PWD/$0/$mod in *$'\n'*) echo "prove.sh: refusing a path with a newline" >&2; exit 2 ;; esac   # $(pwd) drops one at the end and names the folder beside it
BAZEL=${BAZEL:-$(command -v bazel || true)}
TEMPLATE=${TEMPLATE:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/lanes/lib-observe/module}
mkdir -p "$mod"
for f in MODULE.bazel .bazelrc .bazelversion; do
    [ -e "$mod/$f" ] || cp "$TEMPLATE/$f" "$mod/$f"
done
[ -e "$mod/BUILD.bazel" ] || touch "$mod/BUILD.bazel"
for d in observe json authz; do ln -sfnT "$root/$d" "$mod/$d" || { echo "VERDICT: FAILS (no proof ran: $mod/$d is not a link)"; exit 1; }; done
cd "$mod" || exit 1
rm -f proved.json open.json axioms.json unproved.json   # of an earlier run (proved-build.sh owns build.log under lock)
"$BAZEL" run //observe:cascabel_observe.dev -- --threads 8 > dev.log 2>&1
trial=$?
grep -E 'passes its trial|^error' dev.log | head -20
BAZEL="$BAZEL" "$root/tools/evidence/proved-build.sh" "$PWD" build.log //observe:cascabel_observe //observe/shell:cascabel_observe_shell
code=$?   # 1: Bazel refused the build; 2: no proof ran
[ ! -f build.log ] || grep -E '^ERROR|Build completed' build.log | cut -c1-160
names=$(python3 "$here/scripts/contracts.py") || exit 1
axioms_json="[]"; unproved_json="[]"
if [ "$trial" = 0 ] && [ "$code" = 0 ]; then
    theorem=$("$BAZEL" aquery 'mnemonic("RattleTheorem", //observe:cascabel_observe)' 2>/dev/null) && grep -q 'Mnemonic: RattleTheorem' <<< "$theorem" ||
        { echo "FAIL: bazel aquery does not show the theorem, so its axioms are not known" >&2; code=2; }
    if [ "$code" = 0 ]; then
        axioms_json=$(awk '$1 == "--axiom" { getline; gsub(/[ \\'"'"']/, ""); print }' <<< "$theorem" | sort -u | python3 -c 'import json, sys; print(json.dumps([l.strip() for l in sys.stdin if l.strip()]))')
        unproved_json=$(awk '$1 == "--unproved-module" { getline; gsub(/[ \\'"'"']/, ""); print }' <<< "$theorem" | sort -u | python3 -c 'import json, sys; print(json.dumps([l.strip() for l in sys.stdin if l.strip()]))')
    fi
fi
[ "$code" != 0 ] || "${PYTHON:-python3}" "$root/tools/evidence/sources.py" check build.log.sources || code=2
if [ "$trial" = 0 ] && [ "$code" = 0 ]; then
    echo "VERDICT: proved"; echo "$names" > proved.json; echo "[]" > open.json
    echo "$axioms_json" > axioms.json; echo "$unproved_json" > unproved.json
else
    echo "VERDICT: FAILS"; echo "[]" > proved.json; echo "[]" > axioms.json; echo "[]" > unproved.json
    grep -oE '^error: `[^`]+`' dev.log | sed 's/error: `//; s/`//' | python3 -c 'import sys,json; print(json.dumps([l.strip() for l in sys.stdin if l.strip()]))' > open.json
    exit 1
fi
