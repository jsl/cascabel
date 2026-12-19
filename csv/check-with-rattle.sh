#!/usr/bin/env bash
# Everything for csv/, with the real Rattle compiler:
#   1. the unproved build of cascabel_csv and csv_check (tools/agent/build);
#   2. the self-check, which also writes CSV files for every delimiter;
#   3. those files read back by Python's csv module (scripts/validate.py), a reader that is
#      not ours, and compared byte for byte with specs/Lib.antt transcribed;
#   4. tools/agent/check: the self-check, the must-not-compile demo and, unless FAST=1, the
#      verified build, the planted bugs and the contract tools; prints the report.
#
#   csv/check-with-rattle.sh            everything (Markdown report)
#   FAST=1 csv/check-with-rattle.sh     no verified build, no planted bugs
#   CASCABEL_AGENT_OUT=$TMPDIR/... ...  where builds and logs go (never /tmp)
#   PYTHON=/path/to/python ...          the validator's interpreter (default python3)
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/.." && pwd)
out=${CASCABEL_AGENT_OUT:-$root/build/agent}
case "$out" in /tmp/*) echo "CASCABEL_AGENT_OUT must not be under /tmp" >&2; exit 2;; esac
export CASCABEL_AGENT_OUT=$out
python=${PYTHON:-python3}
mkdir -p "$out"

# 1
"$root/tools/agent/build" "$here" > "$out/csv.build.log" 2>&1 || { tail -40 "$out/csv.build.log" >&2; exit 1; }

# 2, 3
mkdir -p "$out/csv-files"
"$out/csv_check" --write "$out/csv-files" | tail -1
"$python" -I "$here/scripts/validate.py" --model
"$python" -I "$here/scripts/validate.py" "$out/csv-files"

# 4
if [ "${FAST:-0}" = 1 ]; then
    exec "$root/tools/agent/check" "$here" --fast --md "$@"
fi
exec "$root/tools/agent/check" "$here" --planted --md "$@"
