#!/usr/bin/env bash
# Everything for db/postgres/: the unproved build with the real compiler, the self-check
# (`pg_check`: offline always, the shared live suites when CASCABEL_PG_* are set), the USAGE
# example, the must-not-compile demos (all through `tools/agent/check --fast`), the USAGE.md
# sync check, isolated PostgreSQL 16 page tests (Docker), the planted-bug harness self-test, and the planted bugs the self-check must refuse;
# rewrites the tested counts of status.json (scripts/write-status.py; proved claims are kept as
# committed, never written by this script).
#
#   db/postgres/check-with-rattle.sh            everything
#   FAST=1 db/postgres/check-with-rattle.sh     build, self-check, example and demos only
#   CASCABEL_AGENT_OUT=$CASCABEL_SCRATCH/... ...            where builds and logs go (never /tmp)
#
# Live: CASCABEL_PG_HOST, CASCABEL_PG_PORT, CASCABEL_PG_USER, CASCABEL_PG_DATABASE and
# CASCABEL_PG_PASSWORD (or CASCABEL_PG_PASSWORD_FILE, see scripts/run-live.sh).
# TLS: with PG_TLS_BASE (a finished scripts/build-tls.sh or tls/scripts/build.sh output) and
# PG_TLS_PKI (tls/scripts/make-certs.sh), also builds and runs pg_tls_check; skipped only if neither
# they nor any of CASCABEL_PG_TLS_HOST, _PORT, _USER, _DATABASE, _ROOTS and _PASSWORD (the live TLS check) is set.
# CASCABEL_PG_FAKE_PORTS=LO-HI: the local ports of the fake servers (default 4850-4859).
# Nothing here checks a contract: the verified build is `bazel build //db/postgres:db_postgres_wire`
# (PROOF-STATUS.md records its last result).
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
out=${CASCABEL_AGENT_OUT:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/db/db_postgres/agent}
case "$out" in /tmp/*) echo "check: refusing /tmp (RAM-backed)" >&2; exit 2 ;; esac
case $PWD/$0/$out in *$'\n'*) echo "check: refusing a path with a newline" >&2; exit 2 ;; esac   # before anything is written
tls_request=$("$here/scripts/tls-request.sh")   # exit 2 if it is asked for but cannot run
mkdir -p "$out"
if [ -z "${CASCABEL_PG_PASSWORD:-}" ] && [ -n "${CASCABEL_PG_PASSWORD_FILE:-}" ]; then
    line=$(grep -E '^(export )?(PGLANE_PASSWORD|CASCABEL_PG_PASSWORD)=' "$CASCABEL_PG_PASSWORD_FILE" | head -1 || true)
    [ -n "$line" ] || { echo "check: no password line in CASCABEL_PG_PASSWORD_FILE" >&2; exit 2; }
    value=${line#*=}; value=${value#\"}; value=${value%\"}; value=${value#\'}; value=${value%\'}
    export CASCABEL_PG_PASSWORD="$value"
fi

# The example writes too, so it gets the address and database rules of pg_check, but it does not read the
# mark of the server. Every connection names the database; never use that name for anything else.
if [ -n "${CASCABEL_PG_HOST:-}" ]; then
    case "$CASCABEL_PG_HOST ${CASCABEL_PG_DATABASE:-}" in
        "127.0.0.1 cascabel_disposable"|"::1 cascabel_disposable") ;;
        *) echo "check: refusing this server: the live checks need CASCABEL_PG_HOST=127.0.0.1 and CASCABEL_PG_DATABASE=cascabel_disposable (USAGE.md)" >&2; exit 2 ;;
    esac
fi
# The example gets a schema of its own, whatever CASCABEL_PG_SCHEMA says, and it is dropped after.
export CASCABEL_PG_SCHEMA=cbt_example_$$
drop_example() {
    [ -n "${CASCABEL_PG_HOST:-}" ] && [ -x "$out/bin/pg_example" ] && "$out/bin/pg_example" --drop-schema-after > /dev/null || true
}

echo "== tools/agent/check --fast (build, pg_check, pg_example, broken/)"
CASCABEL_AGENT_OUT="$out" "$root/tools/agent/check" "$here" --fast --out "$out/report.json" > "$out/report.txt" 2>&1 || {
    cat "$out/report.txt"; echo "check: tools/agent/check failed" >&2; exit 1; }
python3 - "$out/report.json" <<'PY'
import json, sys
r = json.load(open(sys.argv[1]))
for s in r.get("steps", []):
    print(f"  {s.get('name')}: {s.get('status')}  {s.get('summary', '')}")
PY

echo "== USAGE.md example is examples/minimal.rs"
python3 "$here/scripts/sync-usage.py"

echo "== pg_check output"
"$here/scripts/build-unproved.sh" "$out/bin" > /dev/null
drop_example
"$out/bin/pg_check" | tee "$out/pg_check.out" | tail -3
# -a: without it grep takes a NUL in the output for the end of a line
grep -aqx 'db_postgres self-check: [1-9][0-9]* checks, 0 failed' "$out/pg_check.out" || { echo "check: pg_check reports no passed check" >&2; exit 1; }
live_ran='live suites: ran against CASCABEL_PG_HOST ([1-9][0-9]* checks)'
if [ -n "${CASCABEL_PG_HOST:-}" ]; then   # asked for a live run: a wrong setting must not skip it
    grep -aqx "$live_ran" "$out/pg_check.out" || { echo "check: CASCABEL_PG_HOST is set, but the live suites did not run; check the other CASCABEL_PG_* settings" >&2; exit 1; }
fi

echo "== pg_tls_check (the TLS build of db_postgres, shell/src/lib_tls.rs)"
tls_checks=null
if [ "$tls_request" != none ]; then
    status=0
    OUT="$out/tls" TLS_BASE="$PG_TLS_BASE" "$here/scripts/build-tls.sh" > "$out/tls-build.log" 2>&1 || status=$?
    if [ "$status" != 0 ]; then
        tail -20 "$out/tls-build.log"
        # PG_TLS_BASE asked for the TLS check: a missing toolchain (exit 3) fails, it does not skip.
        [ "$status" = 3 ] && echo "check: build-tls.sh found no Rust toolchain; set RUSTC and CARGO (see USAGE.md, TLS)" >&2
        echo "check: build-tls.sh failed (exit $status)" >&2; exit 1
    fi
    "$out/tls/pg_tls_check" "$PG_TLS_PKI" | tee "$out/pg_tls_check.out" | tail -2
    grep -aqx 'db_postgres TLS check: [1-9][0-9]* checks, 0 failed' "$out/pg_tls_check.out" || { echo "check: pg_tls_check reports no passed check" >&2; exit 1; }
    if [ "$tls_request" = live ]; then
        grep -aqx 'live TLS: ran' "$out/pg_tls_check.out" || { echo "check: a CASCABEL_PG_TLS_* setting is given, but the live TLS check did not run" >&2; exit 1; }
    fi
    tls_checks=$(sed -n 's/^db_postgres TLS check: \([0-9]*\) checks.*/\1/p' "$out/pg_tls_check.out")
else
    echo "  skipped (set PG_TLS_BASE and PG_TLS_PKI)"
fi
[ "${FAST:-0}" = 1 ] && { echo "db/postgres check (fast): passed"; exit 0; }

echo "== typed pages and versioned operations (isolated PostgreSQL 16)"
"$here/scripts/check-pages.sh" "$out/bin/pg_check" | tee "$out/pages.out"

echo "== a TLS check that was asked for is never skipped"
"$here/scripts/test-tls-request.sh" "$out/tls-request"   # writes only in a new folder there

echo "== planted-bug harness self-test (a broken build or toolchain never counts as refused)"
"$here/scripts/planted-selftest.sh" "$out/planted-selftest" | tee "$out/planted-selftest.out" | grep -E "^(skip|FAIL|planted-selftest:)"

echo "== planted bugs (the self-check must refuse each)"
"$here/scripts/planted.sh" "$out/planted" | tee "$out/planted.out" | tail -1

echo "== status.json"
checks=$(sed -n 's/^db_postgres self-check: \([0-9]*\) checks.*/\1/p' "$out/pg_check.out")
offline=$(sed -n 's/^offline checks: \([0-9]*\)/\1/p' "$out/pg_check.out")
live=false; grep -aqx "$live_ran" "$out/pg_check.out" && live=true
refused=$(sed -n 's/^planted: \([0-9]*\) refused.*/\1/p' "$out/planted.out")
skipped=$(sed -n 's/^planted: .* \([0-9]*\) skipped/\1/p' "$out/planted.out")
total=$(python3 -c 'import json, sys; print(len(json.load(open(sys.argv[1]))))' "$here/planted-selfcheck.json")
demos=$(ls "$here"/broken/*.rs | wc -l)
python3 "$here/scripts/write-status.py" "$here/status.json" "$checks" "$offline" "$live" "$tls_checks" "$demos" "$refused" "$skipped" "$total"
cat "$here/status.json"
echo "db/postgres check: all passed"
