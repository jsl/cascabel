#!/usr/bin/env bash
# Everything for uuid/, with the real Rattle compiler, in this order:
#   1. the unproved build of shed_uuid and uuid_check (tools/agent/build);
#   2. the self-check (fixed vectors, rejection vectors, 20,000 seeded roundtrips);
#   3. scripts/differential.py: the fixed vectors, Python-generated and Rattle-generated
#      inputs against Python's uuid module (seeded, so reproducible);
#   4. tools/agent/check --fast: the must-not-compile demo in broken/;
#   5. unless FAST=1, the verified build: bazel --batch build //uuid:shed_uuid, which checks
#      the contracts and proofs (see PROOF-STATUS.md for what that covers).
#
#   uuid/check-with-rattle.sh                 everything
#   FAST=1 uuid/check-with-rattle.sh          steps 1-4
#   CASCABEL_AGENT_OUT=$TMPDIR/uuid ...       where builds and logs go (never /tmp)
#   RATTLE_CHECKOUT=/path/to/rattle/rattle    the compiler checkout (passed to Bazel)
#   SEED=N COUNT=N                            the differential's seed and size
#   JOBS=N                                    Bazel --jobs (default 4)
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/.." && pwd)
out=${CASCABEL_AGENT_OUT:-$root/build/agent}
case "$out" in /tmp/*) echo "CASCABEL_AGENT_OUT must not be under /tmp" >&2; exit 2;; esac
export CASCABEL_AGENT_OUT=$out
# Leave nothing outside $out: no __pycache__ in tools/, no MODULE.bazel.lock at the root.
export PYTHONDONTWRITEBYTECODE=1
python=${PYTHON:-python3}
mkdir -p "$out"

echo "== 1. unproved build"
"$root/tools/agent/build" "$here" > "$out/uuid.build.log" 2>&1 || { tail -40 "$out/uuid.build.log" >&2; exit 1; }
echo "ok"
echo "== 2. self-check"
"$out/uuid_check" | tail -1
echo "== 3. differential against Python's uuid module"
"$python" -I "$here/scripts/differential.py" "$out/uuid_check" --seed "${SEED:-20261219}" --count "${COUNT:-20000}"
echo "== 4. must-not-compile demo"
"$root/tools/agent/check" "$here" --fast --md --out "$out/uuid.fast.json" > "$out/uuid.fast.md" 2>&1 \
    || { cat "$out/uuid.fast.md" >&2; exit 1; }
grep -i "refused\|gate" "$out/uuid.fast.md" | head -5
if [ "${FAST:-0}" = 1 ]; then
    echo "FAST=1: no verified build"
    exit 0
fi
echo "== 5. verified build"
override=()
if [ -n "${RATTLE_CHECKOUT:-}" ]; then
    override=(--override_module=rattle="$RATTLE_CHECKOUT")
fi
cd "$root"
bazel --batch build --jobs="${JOBS:-4}" --lockfile_mode=off "${override[@]}" //uuid:shed_uuid > "$out/uuid.verify.log" 2>&1 \
    || { tail -60 "$out/uuid.verify.log" >&2; echo "verified build: FAILED" >&2; exit 1; }
echo "verified build: passed (//uuid:shed_uuid)"
