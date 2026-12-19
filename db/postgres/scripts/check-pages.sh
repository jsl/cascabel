#!/usr/bin/env bash
# Run only against a new, disposable PostgreSQL primary in this container.
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
binary=$(realpath "${1:?path to pg_check}")
test -x "$binary"
image=postgres@sha256:1a6ab3f5345eb6dbe04a1349529caabdb0ab09293a09590fad07b2246bfa4b54
docker run --rm --network none --user postgres --entrypoint bash \
    -v "$binary:/pg_check:ro" -v "$here/tests/page.sql:/page.sql:ro" "$image" -euc '
    set -o pipefail
    umask 077
    work=$(mktemp -d /var/lib/postgresql/data/pages.XXXXXXXX)
    export PGDATA="$work/db" TMPDIR="$work"
    export CASCABEL_PG_HOST=127.0.0.1 CASCABEL_PG_PORT=5432
    export CASCABEL_PG_USER=probe CASCABEL_PG_DATABASE=postgres
    od -An -N32 -tx1 /dev/urandom | tr -d " \n" >"$work/pw"
    CASCABEL_PG_PASSWORD=$(cat "$work/pw")
    export CASCABEL_PG_PASSWORD
    initdb -U probe --locale=C --encoding=UTF8 --auth-local=trust \
        --auth-host=scram-sha-256 --pwfile="$work/pw" >/dev/null
    pg_ctl -l "$work/server.log" -o "-k $work -h 127.0.0.1" -w start >/dev/null
    trap "pg_ctl -m fast -w stop >/dev/null" EXIT
    psql -X -h "$work" -U probe -d postgres -v ON_ERROR_STOP=1 -qf /page.sql
    /pg_check --page-fixture | tee "$work/result"
    grep -q "^page fixture: [1-9][0-9]* checks" "$work/result"
    grep -q "^live suites: ran" "$work/result"
    grep -q "^db_postgres self-check: [0-9]* checks, 0 failed" "$work/result"
'
