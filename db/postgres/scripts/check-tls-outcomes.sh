#!/usr/bin/env bash
# Commit outcomes and pool reuse over verified TLS, against a new, disposable PostgreSQL in a
# container without network. The server accepts TLS sessions only.
#   db/postgres/scripts/check-tls-outcomes.sh PG_TLS_CHECK PKI_DIR    (PKI: tls/scripts/make-certs.sh)
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
binary=$(realpath "${1:?path to pg_tls_check}")
pki=$(realpath "${2:?PKI folder}")
test -x "$binary"
image=postgres@sha256:1a6ab3f5345eb6dbe04a1349529caabdb0ab09293a09590fad07b2246bfa4b54
# As root only to copy the test key, which the postgres user of the image cannot read.
docker run --rm --init --network none --entrypoint bash \
    -v "$binary:/pg_tls_check:ro" -v "$pki:/pki:ro" -v "$here/tests/page.sql:/page.sql:ro" "$image" -euc '
    install -d -o postgres -m 700 /work
    install -o postgres -m 600 /pki/chain.pem /pki/key.pem /pki/ca.pem /pki/other-ca.pem /work/
    exec setpriv --reuid=postgres --regid=postgres --clear-groups bash -euo pipefail -c "$0"
' '
    umask 077
    work=/work
    export HOME=$work PGDATA=$work/db
    export CASCABEL_PG_PORT=5432 CASCABEL_PG_USER=probe CASCABEL_PG_DATABASE=cascabel_disposable
    od -An -N32 -tx1 /dev/urandom | tr -d " \n" >$work/pw
    CASCABEL_PG_PASSWORD=$(cat $work/pw)
    export CASCABEL_PG_PASSWORD
    initdb -U probe --locale=C --encoding=UTF8 --auth-local=trust --auth-host=scram-sha-256 --pwfile=$work/pw >/dev/null
    printf "%s\n" "local all all trust" "hostssl all all 127.0.0.1/32 scram-sha-256" >$PGDATA/pg_hba.conf
    pg_ctl -l $work/server.log -o "-k $work -h 127.0.0.1 -c ssl=on -c ssl_cert_file=$work/chain.pem -c ssl_key_file=$work/key.pem -c log_connections=on" -w start >/dev/null
    trap "pg_ctl -m fast -w stop >/dev/null" EXIT
    sql() { psql -X -h $work -U probe -d cascabel_disposable -v ON_ERROR_STOP=1 "$@"; }
    createdb -h $work -U probe cascabel_disposable
    sql -qf /page.sql
    timeout 300 /pg_tls_check $work --outcomes | tee $work/result
    grep -q "^db_postgres TLS outcomes: [1-9][0-9]* checks, 0 failed" $work/result
    # The server side: every session of the library was TLS 1.3 with SCRAM, and one event per version.
    all=$(grep -c "connection authorized: user=probe .*application_name=cascabel-db" $work/server.log || true)
    tls=$(grep -c "connection authorized: user=probe .*application_name=cascabel-db .*SSL enabled (protocol=TLSv1.3" $work/server.log || true)
    refused=$(grep -c "no pg_hba.conf entry.*no encryption" $work/server.log || true)
    # The local psql sessions are trusted, so only the library logs in with a method.
    scram=$(grep -c "connection authenticated: identity=\"probe\" method=scram-sha-256" $work/server.log || true)
    echo "server log: $all sessions, $tls over TLS 1.3, $scram with SCRAM, $refused refused as plaintext"
    test "$all" -gt 0
    test "$all" = "$tls"
    test "$all" = "$scram"
    test "$refused" = 1
    test "$(sql -Atc "SELECT count(*) FROM (SELECT owner_id, revision FROM cbt_pages.summary UNION ALL SELECT owner_id, revision FROM cbt_pages.two_deferred) s
        FULL JOIN (SELECT owner_id, count(*) AS events, max(revision) AS last FROM cbt_pages.journal GROUP BY owner_id) j USING (owner_id)
        WHERE (s.revision = j.events AND s.revision = j.last) IS NOT TRUE")" = 0
    echo "durable state: every version has its one event"
'
