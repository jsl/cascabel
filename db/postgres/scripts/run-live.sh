#!/usr/bin/env bash
# Builds pg_check (scripts/build-unproved.sh) and runs it against a PostgreSQL server: the
# offline checks, then the shared suites (conformance, differential against MemBackend,
# stress), each in a fresh schema that is dropped afterwards. pg_check also ends sessions, so it
# only connects to a loopback address, to the database cascabel_disposable, on a server started
# with cluster_name=cascabel-disposable.
#
#   CASCABEL_PG_HOST=127.0.0.1 CASCABEL_PG_PORT=55432 CASCABEL_PG_USER=cascabel \
#   CASCABEL_PG_DATABASE=cascabel_disposable CASCABEL_PG_PASSWORD_FILE=/path/to/env \
#   db/postgres/scripts/run-live.sh [OUT]
#
# The password comes from CASCABEL_PG_PASSWORD, or from CASCABEL_PG_PASSWORD_FILE: a file of
# shell assignments whose PGLANE_PASSWORD (or CASCABEL_PG_PASSWORD) line is read into the
# environment here. It is never printed.
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
out=${1:-${OUT:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/db/db_postgres}}
: "${CASCABEL_PG_HOST:?set CASCABEL_PG_HOST}" "${CASCABEL_PG_PORT:?set CASCABEL_PG_PORT}"
: "${CASCABEL_PG_USER:?set CASCABEL_PG_USER}" "${CASCABEL_PG_DATABASE:?set CASCABEL_PG_DATABASE}"
if [ -z "${CASCABEL_PG_PASSWORD:-}" ] && [ -n "${CASCABEL_PG_PASSWORD_FILE:-}" ]; then
    line=$(grep -E '^(export )?(PGLANE_PASSWORD|CASCABEL_PG_PASSWORD)=' "$CASCABEL_PG_PASSWORD_FILE" | head -1 || true)
    [ -n "$line" ] || { echo "run-live: no password line in CASCABEL_PG_PASSWORD_FILE" >&2; exit 2; }
    value=${line#*=}
    value=${value#\"}; value=${value%\"}; value=${value#\'}; value=${value%\'}
    export CASCABEL_PG_PASSWORD="$value"
fi
export CASCABEL_PG_HOST CASCABEL_PG_PORT CASCABEL_PG_USER CASCABEL_PG_DATABASE
ONLY=pg_check "$here/scripts/build-unproved.sh" "$out"
"$out/pg_check" | tee "$out/pg_check.out"
grep -q '^live suites: ran' "$out/pg_check.out" || { echo "run-live: the live suites did not run (is CASCABEL_PG_PORT a port number?)" >&2; exit 1; }
