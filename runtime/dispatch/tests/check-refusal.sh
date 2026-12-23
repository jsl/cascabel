#!/usr/bin/env bash
# Exercise the dispatch compiler checks with synthetic output and exit status.
set -euo pipefail
cd "$(dirname "$0")/../../.."
source runtime/dispatch/tests/refusal.sh
OUT=$(mktemp -d)
trap 'rm -f "$OUT/lost.log" "$OUT/twice.log"; rmdir "$OUT"' EXIT

build() {
    printf '%s\n' "$diagnostic" "$summary" >&2
    return "$status"
}

must_fail() {
    local diagnostic=$3 status=${4:-1} summary=${5-"found 1 error"}
    if check_refusal "$1" "$2" >/dev/null 2>&1; then
        echo "unexpected pass for $1 (exit $status): $diagnostic / $summary" >&2
        exit 1
    fi
}

check_case() {
    local file=$1 code=$2 text=$3 other=$4 diagnostic
    local status=1 summary="found 1 error"
    diagnostic="error: $text"
    check_refusal "$file" "$code"
    diagnostic="error[$code]: $text"
    check_refusal "$file" "$code"

    must_fail "$file" "$code" "$diagnostic" 0
    must_fail "$file" "$code" "$diagnostic" 1 ""
    must_fail "$file" "$code" "$diagnostic" 1 "found 2 errors"
    must_fail "$file" "$code" "$diagnostic"$'\nerror: unrelated'
    must_fail "$file" "$code" "error[$code]: unrelated"
    must_fail "$file" "$code" "error: unrelated"
    must_fail "$file" "$code" "error[$other]: $text"
    must_fail "$file" "$code" "note: error: $text"
    must_fail "$file" "$code" "3 | $diagnostic"
    must_fail "$file" "$code" "$text"
}

check_case lost lost-value "a value that can't be dropped is lost here; pass it on" moved-value
check_case twice moved-value "this value may have been moved" lost-value
