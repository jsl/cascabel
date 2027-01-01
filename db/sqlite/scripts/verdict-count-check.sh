#!/usr/bin/env bash
# Fails if a self-check run and the committed VERDICT.txt disagree on the number of checks.
# scripts/build-ffi.sh runs it after the self-check, so adding a check without regenerating the
# report fails there, without a Bazel build. It compares the count only: the full comparison,
# axiom inventory included, is scripts/verdict-report.sh --check.
#
# Usage: scripts/verdict-count-check.sh SELF_CHECK_OUTPUT [VERDICT.txt]
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
output=${1:?usage: verdict-count-check.sh SELF_CHECK_OUTPUT [VERDICT.txt]}
report=${2:-$here/VERDICT.txt}

count() {
    local lines
    lines=$(sed -n 's/^self-check: all passed (\([0-9][0-9]*\) checks)$/\1/p' "$1")
    [[ $lines =~ ^[0-9]+$ ]] || { echo "verdict-count-check: $1 does not hold exactly one passing self-check line" >&2; exit 2; }
    echo "$lines"
}
ran=$(count "$output")
reported=$(count "$report")
if [ "$ran" != "$reported" ]; then
    echo "verdict-count-check: the self-check ran $ran checks, $report records $reported; run scripts/verdict-report.sh --check" >&2
    exit 1
fi
echo "verdict-count-check: $ran checks, as VERDICT.txt records"
