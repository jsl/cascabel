#!/usr/bin/env bash
# Everything for media_type/, with the real Rattle compiler:
#   1. unproved build of shed_media_type, media_type_check and media_type_example (tools/agent/build);
#   2. the self-check and the runnable example;
#   3. the independent RFC 9110 Python table oracle (scripts/oracle.py) against media_type_check;
#   4. tools/agent/check: self-check, must-not-compile demos and, unless FAST=1, the verified
#      Bazel build, planted bugs and contract tools; prints the Markdown report.
#
#   media_type/check-with-rattle.sh            everything (Markdown report)
#   FAST=1 media_type/check-with-rattle.sh     no verified build, no planted bugs
#   CASCABEL_AGENT_OUT=$CASCABEL_SCRATCH/...   where builds and logs go (never /tmp)
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/.." && pwd)
out=${CASCABEL_AGENT_OUT:-$root/build/agent}
case "$out" in /tmp|/tmp/*) echo "CASCABEL_AGENT_OUT must not be under /tmp" >&2; exit 2;; esac
case "${TMPDIR:-}" in /tmp|/tmp/*) echo "TMPDIR must not be under /tmp" >&2; exit 2;; esac
export CASCABEL_AGENT_OUT=$out
python=${PYTHON:-python3}
mkdir -p "$out"

# 1
"$root/tools/agent/build" "$here" > "$out/media_type.build.log" 2>&1 || { tail -40 "$out/media_type.build.log" >&2; exit 1; }

# 2, 3
"$out/media_type_check"
"$out/media_type_example" > "$out/media_type_example.out"
grep -qF 'exclude json despite */*: 406 Not Acceptable' "$out/media_type_example.out"
grep -qF 'unsupported Accept parameter: 400 Bad Request (media_type.unsupported_parameter)' "$out/media_type_example.out"
"$python" -I "$here/scripts/oracle.py" "$out/media_type_check" "$out/oracle-batch.tsv"

# 4
if [ "${FAST:-0}" = 1 ]; then
    exec "$root/tools/agent/check" "$here" --fast --md "$@"
fi
exec "$root/tools/agent/check" "$here" --planted --md "$@"
