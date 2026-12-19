#!/usr/bin/env bash
# Everything for xlsx/, with the real Rattle compiler:
#   1. the unproved build of cascabel_xlsx, cascabel_xlsx_lists and the three binaries
#      (tools/agent/build);
#   2. USAGE.md's example must equal examples/export.rs between usage:begin and usage:end;
#   3. the workbooks the self-checks and the example write, read back by readers that are not
#      ours (tests/validate.py): Python's zipfile and xml.etree always, openpyxl when the
#      interpreter in PYTHON can import it (this script installs nothing);
#   4. tools/agent/check: the self-checks, the must-not-compile demos and, unless FAST=1, the
#      verified build, the planted bugs and status.json; prints the report.
#
#   xlsx/check-with-rattle.sh            everything (Markdown report)
#   FAST=1 xlsx/check-with-rattle.sh     no verified build, no planted bugs
#   CASCABEL_AGENT_OUT=$CASCABEL_SCRATCH/... ...     where builds and logs go (never /tmp)
#   PYTHON=/path/to/python ...           the validator's interpreter (default python3)
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/.." && pwd)
out=${CASCABEL_AGENT_OUT:-$root/build/agent}
case "$out" in /tmp/*) echo "CASCABEL_AGENT_OUT must not be under /tmp" >&2; exit 2;; esac
export CASCABEL_AGENT_OUT=$out
python=${PYTHON:-python3}

# 1
"$root/tools/agent/build" "$here" > "$out.build.log" 2>&1 || { tail -40 "$out.build.log" >&2; exit 1; }

# 2
mkdir -p "$out/xlsx-files"
sed -n '/^\/\/ usage:begin$/,/^\/\/ usage:end$/p' "$here/examples/export.rs" | sed '1d;$d' > "$out/xlsx-files/usage.from-example"
sed -n '/^```rust usage$/,/^```$/p' "$here/USAGE.md" | sed '1d;$d' > "$out/xlsx-files/usage.from-doc"
if ! cmp -s "$out/xlsx-files/usage.from-example" "$out/xlsx-files/usage.from-doc"; then
    diff "$out/xlsx-files/usage.from-example" "$out/xlsx-files/usage.from-doc" | head -20 >&2
    echo "FAIL: USAGE.md's example differs from examples/export.rs" >&2
    exit 1
fi
echo "USAGE.md example = examples/export.rs (usage:begin..usage:end)"

# 3
"$out/xlsx_check" --write "$out/xlsx-files" | tail -1
"$out/xlsx_lists_check" --write "$out/xlsx-files" | tail -1
"$out/xlsx_example" "$out/xlsx-files/hours.xlsx"
PYTHONDONTWRITEBYTECODE=1 "$python" -I -B "$here/tests/validate.py" "$out/xlsx-files" | tail -3

# 4
if [ "${FAST:-0}" = 1 ]; then
    exec "$root/tools/agent/check" "$here" --fast --md "$@"
fi
exec "$root/tools/agent/check" "$here" --planted --write-status --md "$@"
