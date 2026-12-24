#!/usr/bin/env bash
# Run only against a new, disposable PostgreSQL primary in this container. The fixture changes
# settings of the whole server and ends sessions, so pg_check itself refuses a server without the
# cluster_name given here, and the fixture one with other databases, sessions or settings. That is
# tested first.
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
    start() { pg_ctl -l "$work/server.log" -o "-k $work -h 127.0.0.1 $1" -w start >/dev/null; }
    sql() { psql -X -h "$work" -U probe -d postgres -v ON_ERROR_STOP=1 "$@"; }
    # Everything the fixture could change.
    state() {
        pg_dumpall -h "$work" -U probe | grep -v "^.\(un\)\?restrict "
        cat "$PGDATA/postgresql.auto.conf"
    }
    refuses() {   # WHY [ARGUMENT]
        state >"$work/before"
        if /pg_check ${2---page-fixture} >"$work/refused" 2>&1; then echo "FAIL: it ran although $1" >&2; exit 1; fi
        grep -qF "FAIL pg_check refuses this server: $1" "$work/refused" || { cat "$work/refused" >&2; exit 1; }
        state | cmp "$work/before" - || { echo "FAIL: a refused run changed the server" >&2; exit 1; }
        echo "refused, nothing changed${2+ (without the fixture)}: $1"
    }
    trap "pg_ctl -m fast -w stop >/dev/null" EXIT
    start ""
    sql -qf /page.sql
    refuses "it is not marked as disposable"
    refuses "it is not marked as disposable" ""
    CASCABEL_PG_HOST=localhost refuses "the fixture needs CASCABEL_PG_HOST=127.0.0.1"
    pg_ctl -m fast -w stop >/dev/null
    start "-c cluster_name=cascabel-disposable"
    sql -qc "CREATE ROLE plain LOGIN PASSWORD \$\$$CASCABEL_PG_PASSWORD\$\$"
    CASCABEL_PG_USER=plain refuses "the fixture needs a superuser"
    sql -qc "DROP ROLE plain"
    sql -qc "CREATE DATABASE other"
    refuses "it has other databases"
    sql -qc "DROP DATABASE other"
    sql -qc "ALTER SYSTEM SET synchronous_standby_names = \$\$\$\$" -c "SELECT pg_reload_conf()" >/dev/null
    sleep 1
    refuses "a setting that the fixture changes is already set"
    sql -qc "ALTER SYSTEM RESET synchronous_standby_names" -c "SELECT pg_reload_conf()" >/dev/null
    sleep 1
    sql -qc "ALTER ROLE probe SET work_mem = 8192"
    refuses "a database or role has settings of its own"
    sql -qc "ALTER ROLE probe RESET work_mem"
    mkfifo "$work/hold"
    sql -q <"$work/hold" >/dev/null & held=$!
    exec 9>"$work/hold"
    echo "SELECT 1;" >&9
    until [ "$(sql -Atc "SELECT count(*) FROM pg_stat_activity WHERE backend_type = \$\$client backend\$\$")" = 2 ]; do :; done
    refuses "it has other sessions"
    exec 9>&-
    wait "$held"
    /pg_check --page-fixture | tee "$work/result"
    grep -q "^page fixture: [1-9][0-9]* checks" "$work/result"
    grep -q "^live suites: ran" "$work/result"
    grep -q "^db_postgres self-check: [0-9]* checks, 0 failed" "$work/result"
'
