#!/usr/bin/env bash
# Smoke test for the shed_reports binary: its self-check, then both files written, checked by
# their headers and for determinism. No network, no ports.
#
#   examples/shed_reports/smoke.sh BINARY
#
# Scratch files go under $TEST_TMPDIR (under Bazel) or $TMPDIR/shed_reports_smoke.
set -euo pipefail

bin=${1:?usage: smoke.sh BINARY}
if [ -n "${TEST_TMPDIR:-}" ]; then
    scratch=$TEST_TMPDIR
else
    scratch=${TMPDIR:?set TMPDIR to a writable scratch folder}/shed_reports_smoke
fi
mkdir -p "$scratch"

failed=0
check() { # check DESCRIPTION COMMAND...
    local what=$1
    shift
    if "$@"; then
        echo "ok   $what"
    else
        echo "FAIL $what"
        failed=$((failed + 1))
    fi
}
starts_with() { [ "$(head -c "${#2}" "$1")" = "$2" ]; }

check "self-check passes" "$bin" --self-check
check "writes the PDF" "$bin" pdf "$scratch/a.pdf"
check "writes the workbook" "$bin" xlsx "$scratch/a.xlsx"
check "PDF header" starts_with "$scratch/a.pdf" "%PDF-1.4"
check "PDF ends with %%EOF" grep -q '%%EOF' "$scratch/a.pdf"
check "workbook is a ZIP" starts_with "$scratch/a.xlsx" "PK"
check "workbook has two sheets" grep -q 'xl/worksheets/sheet2.xml' "$scratch/a.xlsx"
"$bin" pdf "$scratch/b.pdf" >/dev/null
"$bin" xlsx "$scratch/b.xlsx" >/dev/null
check "PDF is deterministic" cmp -s "$scratch/a.pdf" "$scratch/b.pdf"
check "workbook is deterministic" cmp -s "$scratch/a.xlsx" "$scratch/b.xlsx"
if "$bin" bogus >/dev/null 2>&1; then
    echo "FAIL unknown argument refused"
    failed=$((failed + 1))
else
    echo "ok   unknown argument refused"
fi

echo "shed_reports smoke: $failed failed"
[ "$failed" -eq 0 ]
