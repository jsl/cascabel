#!/usr/bin/env bash
# Run only against new, disposable PostgreSQL servers in this container. The fixture changes settings
# of the whole server and ends sessions, so pg_check itself refuses a server that was not made for it
# (USAGE.md, "Checking it"). That is tested first: a refused run changes nothing and leaves a session
# of somebody else alone, also when the address leads to another server after the first connection.
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
binary=$(realpath "${1:?path to pg_check}")
test -x "$binary"
image=postgres@sha256:1a6ab3f5345eb6dbe04a1349529caabdb0ab09293a09590fad07b2246bfa4b54
docker run --rm --init --network none --user postgres --entrypoint bash -v "$binary:/pg_check:ro" \
    -v "$here/tests/page.sql:/page.sql:ro" -v "$here/tests/forward.pl:/forward.pl:ro" "$image" -euc '
    set -o pipefail
    umask 077
    work=$(mktemp -d /var/lib/postgresql/data/pages.XXXXXXXX)
    export TMPDIR="$work"
    export CASCABEL_PG_HOST=127.0.0.1 CASCABEL_PG_PORT=5432
    export CASCABEL_PG_USER=probe CASCABEL_PG_DATABASE=cascabel_disposable
    od -An -N32 -tx1 /dev/urandom | tr -d " \n" >"$work/pw"
    CASCABEL_PG_PASSWORD=$(cat "$work/pw")
    export CASCABEL_PG_PASSWORD
    marked="-c cluster_name=cascabel-disposable"

    # Servers are named by their port.
    create() { initdb -D "$work/$1" -U probe --locale=C --encoding=UTF8 --auth-local=trust \
        --auth-host=scram-sha-256 --pwfile="$work/pw" >/dev/null; }
    start() { pg_ctl -D "$work/$1" -l "$work/$1.log" -o "-p $1 -k $work -h 127.0.0.1 ${2-}" -w start >/dev/null; }
    stop() { pg_ctl -D "$work/$1" -m fast -w stop >/dev/null; }
    on() { local port=$1; shift; psql -X -h "$work" -p "$port" -U probe -v ON_ERROR_STOP=1 "$@"; }
    sql() { on 5432 -d cascabel_disposable "$@"; }
    prepare() { on "$1" -d postgres -qc "CREATE DATABASE cascabel_disposable"; on "$1" -d cascabel_disposable -qf /page.sql; }
    settings() { cat "$work/$1/postgresql.auto.conf"; on "$1" -d postgres -Atc "SELECT * FROM pg_db_role_setting"; }
    # Everything the fixture could change.
    state() { pg_dumpall -h "$work" -p "$1" -U probe | grep -v "^.\(un\)\?restrict "; settings "$1"; }

    # A session of somebody else that looks like one of the library.
    hold() {   # PORT DATABASE
        rm -f "$work/hold"; mkfifo "$work/hold"
        PGAPPNAME=cascabel-db on "$1" -d "$2" -q <"$work/hold" >/dev/null 2>&1 & held=$!
        exec 9>"$work/hold"
        session=
        for _ in $(seq 200); do
            session=$(on "$1" -d postgres -Atc "SELECT pid, backend_start FROM pg_stat_activity WHERE application_name = \$\$cascabel-db\$\$")
            [ -z "$session" ] || return 0
            sleep 0.05
        done
        echo "FAIL: no session to hold" >&2; exit 1
    }
    alive() { [ "$(on "$1" -d postgres -Atc "SELECT pid, backend_start FROM pg_stat_activity WHERE application_name = \$\$cascabel-db\$\$ AND pid = ${session%%|*}")" = "$session" ]; }
    release() { exec 9>&-; wait "$held" || true; }

    refuses() {   # WHY [ARGUMENT]
        state 5432 >"$work/before"
        if /pg_check ${2---page-fixture} >"$work/refused" 2>&1; then echo "FAIL: it ran although $1" >&2; exit 1; fi
        grep -qF "FAIL pg_check refuses this server: $1" "$work/refused" || { cat "$work/refused" >&2; exit 1; }
        state 5432 | cmp "$work/before" - || { echo "FAIL: a refused run changed the server" >&2; exit 1; }
        alive 5432 || { echo "FAIL: a refused run ended a session" >&2; exit 1; }
        echo "refused, nothing changed, other session alive${2+ (without the fixture)}: $1"
    }
    trap "for d in 5432 5434 5435; do [ ! -e $work/\$d/postmaster.pid ] || pg_ctl -D $work/\$d -m immediate stop >/dev/null; done" EXIT
    create 5432
    start 5432
    hold 5432 postgres
    missing="startup error: 3D000: database \"cascabel_disposable\" does not exist"
    refuses "$missing"
    refuses "$missing" ""
    release
    prepare 5432
    hold 5432 cascabel_disposable
    refuses "it is not marked as disposable"
    refuses "it is not marked as disposable" ""
    CASCABEL_PG_HOST=localhost refuses "the fixture needs CASCABEL_PG_HOST=127.0.0.1"
    CASCABEL_PG_HOST=localhost refuses "the host must be a loopback address" ""
    CASCABEL_PG_DATABASE=postgres refuses "the database must be cascabel_disposable" ""
    release
    stop 5432

    start 5432 "$marked"
    hold 5432 cascabel_disposable
    cp "$work/5432/pg_hba.conf" "$work/hba"
    echo "host all all 127.0.0.1/32 password" >"$work/clear"; cat "$work/clear" "$work/hba" >"$work/5432/pg_hba.conf"
    sql -qc "SELECT pg_reload_conf()" >/dev/null; sleep 1
    refuses "the server asks for the password in clear text"
    refuses "the server asks for the password in clear text" ""
    cat "$work/hba" >"$work/5432/pg_hba.conf"
    sql -qc "SELECT pg_reload_conf()" >/dev/null; sleep 1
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
    refuses "it has other sessions"
    # The test of the other session is able to fail.
    sql -qc "SELECT pg_terminate_backend(${session%%|*})" >/dev/null; sleep 0.2
    if alive 5432; then echo "FAIL: an ended session counts as alive" >&2; exit 1; fi
    release

    # The checked address leads to another server from the second or a later connection on. That server is
    # not marked. Without the database nothing on it may change; with it, no setting and no session.
    for has in no yes; do for count in 1 40; do for mode in --page-fixture ""; do
        rm -rf "$work/5434" "$work/5435" "$work/5435.log"
        create 5434; start 5434 "$marked"; prepare 5434
        create 5435; start 5435 "-c log_statement=all"
        in=postgres; what=state
        if [ $has = yes ]; then prepare 5435; in=cascabel_disposable; what=settings; fi
        hold 5435 $in
        $what 5435 >"$work/before"
        perl /forward.pl 5433 $count 5434 5435 >"$work/forwarded" & forward=$!
        for i in $(seq 200); do ! grep -q ":1539 00000000:0000 0A" /proc/net/tcp || break; [ $i != 200 ] || { echo "FAIL: forward.pl does not listen" >&2; exit 1; }; sleep 0.05; done
        status=0; CASCABEL_PG_PORT=5433 timeout 300 /pg_check $mode >"$work/moved" 2>&1 || status=$?
        # Exit 1 means that a check failed; a time limit or a crash gives another status.
        [ $status = 1 ] || { echo "FAIL: exit $status on two servers, wanted 1" >&2; tail -5 "$work/moved" >&2; exit 1; }
        kill $forward; wait $forward 2>/dev/null || true
        grep -q "to 5435" "$work/forwarded" || { echo "FAIL: the other server was never reached" >&2; cat "$work/moved" >&2; exit 1; }
        $what 5435 | cmp "$work/before" - || { echo "FAIL: the other server was changed ($mode, $count, $has)" >&2; exit 1; }
        # Also not for a moment.
        used() { grep -E "ALTER (SYSTEM|DATABASE|ROLE)|pg_reload_conf|pg_terminate_backend" "$work/5435.log"; }
        if used >&2; then echo "FAIL: the other server was used ($mode, $count, $has)" >&2; exit 1; fi
        # This look at the log is able to fail.
        on 5435 -d postgres -Atc "SELECT pg_terminate_backend(0) WHERE false" >/dev/null
        used >/dev/null || { echo "FAIL: the log of the other server does not show its statements" >&2; exit 1; }
        alive 5435 || { echo "FAIL: a session on the other server was ended ($mode, $count, $has)" >&2; exit 1; }
        echo "other server after $count connections (its database: $has), ${mode:-without the fixture}: $(grep -c "to 5435" "$work/forwarded") connections, unchanged, session alive"
        release
        stop 5435; stop 5434
    done; done; done

    /pg_check --page-fixture | tee "$work/result"
    grep -q "^page fixture: [1-9][0-9]* checks" "$work/result"
    grep -q "^live suites: ran" "$work/result"
    grep -q "^db_postgres self-check: [1-9][0-9]* checks, 0 failed" "$work/result"
'
