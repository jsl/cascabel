#!/usr/bin/env bash
# Tests that check-with-rattle.sh does not skip a TLS check that was asked for. Needs no server and no build.
# The last part runs check-with-rattle.sh itself, unchanged, among stand-ins for the programs that it builds.
# Usage: db/postgres/scripts/test-tls-request.sh OUT    (not under /tmp: check-with-rattle.sh refuses that)
set -euo pipefail
unset CDPATH
here=$(cd "$(dirname "$0")/.." && pwd); out=${1:?usage: test-tls-request.sh OUT}; bad=0
case $out in /*) ;; *) out=$PWD/$out ;; esac   # not through $(pwd), which drops a newline at the end
case $out in *$'\n'*) echo "tls request test: refusing a path with a newline" >&2; exit 2 ;; esac   # before anything is written
[ -z "${TEST_INNER:-}" ] || { echo "TEST_INNER is set: not refused" >&2; exit 9; }   # started by the test of the line above
# bash before each script: env would take a path with = in it for a setting, and print all settings.
clean=(env); for v in PG_TLS_BASE PG_TLS_PKI CASCABEL_PG_TLS_{HOST,PORT,USER,DATABASE,ROOTS,PASSWORD}; do clean+=(-u "$v"); done
case_() {   # NAME WANT [SETTING...]
    local name=$1 want=$2 got status=0; shift 2
    got=$("${clean[@]}" "$@" bash "$here/scripts/tls-request.sh" 2>/dev/null) || status=$?; got="${got:-refused} $status"
    if [ "$got" = "$want" ]; then echo "ok   $name: $got"; else echo "FAIL $name: $got, wanted $want"; bad=1; fi
}
case_ "nothing asked for" "none 0"
case_ "empty settings" "none 0" PG_TLS_BASE= PG_TLS_PKI= CASCABEL_PG_TLS_HOST=
case_ "the check against fake servers" "offline 0" PG_TLS_BASE=/b PG_TLS_PKI=/p
case_ "the live check" "live 0" PG_TLS_BASE=/b PG_TLS_PKI=/p CASCABEL_PG_TLS_HOST=localhost
case_ "no PG_TLS_BASE" "refused 2" PG_TLS_PKI=/p
case_ "no PG_TLS_PKI" "refused 2" PG_TLS_BASE=/b
for name in HOST PORT USER DATABASE ROOTS PASSWORD; do case_ "only CASCABEL_PG_TLS_$name" "refused 2" "CASCABEL_PG_TLS_$name=x"; done
case_ "live, no PG_TLS_PKI" "refused 2" PG_TLS_BASE=/b CASCABEL_PG_TLS_HOST=localhost
case_ "live, no PG_TLS_BASE" "refused 2" PG_TLS_PKI=/p CASCABEL_PG_TLS_HOST=localhost
mkdir -p "$out"; tree=$(mktemp -d "$out/it's the \"wrapper\" x=\$x.XXXXXX"); trap 'rm -rf "$tree"' EXIT
# holds DIR [NAME...]: DIR has exactly these entries. Not through ls, whose output depends on QUOTING_STYLE.
holds() { local d=$1; shift; cmp -s <({ find "$d" -mindepth 1 -maxdepth 1 -printf '%f\0' || printf 'not listed\0'; } 2> /dev/null | LC_ALL=C sort -z) <([ $# = 0 ] || printf '%s\0' "$@" | LC_ALL=C sort -z); }
# The whole script stops at once, in fast mode too. RATTLE names no compiler, so one that goes on fails otherwise.
for miss in PG_TLS_PKI PG_TLS_BASE; do
    status=0; [ $miss = PG_TLS_PKI ] && have=PG_TLS_BASE || have=PG_TLS_PKI
    text=$("${clean[@]}" FAST=1 RATTLE=/nonexistent CASCABEL_AGENT_OUT="$tree/early" $have=/x CASCABEL_PG_TLS_HOST=localhost bash "$here/check-with-rattle.sh" 2>&1) || status=$?
    if [ $status = 2 ] && grep -q 'needs both PG_TLS_BASE and PG_TLS_PKI' <<<"$text"; then echo "ok   check-with-rattle.sh without $miss: refused"
    else echo "FAIL check-with-rattle.sh without $miss: exit $status, wanted 2 and the reason"; bad=1; fi
done
# A path with a newline is refused before anything is written: by the wrapper, and by this script.
for script in check-with-rattle.sh scripts/test-tls-request.sh; do
    status=0; TEST_INNER=1 FAST=1 RATTLE=/nonexistent CASCABEL_AGENT_OUT="$tree/line"$'\n' "${clean[@]}" bash "$here/$script" "$tree/line"$'\n' > /dev/null 2>&1 || status=$?
    if [ $status = 2 ] && holds "$tree"; then echo "ok   $script, OUT with a newline: refused"; else echo "FAIL $script, OUT with a newline: exit $status, wanted 2 and nothing written"; bad=1; fi
done
mkdir -p "$tree/line"$'\n'/db/postgres/scripts; cp "$here/check-with-rattle.sh" "$tree/line"$'\n'/db/postgres/; cp "$here/scripts/tls-request.sh" "$tree/line"$'\n'/db/postgres/scripts/
status=0; text=$("${clean[@]}" FAST=1 RATTLE=/nonexistent CASCABEL_AGENT_OUT="$tree/early" bash "$tree/line"$'\n'/db/postgres/check-with-rattle.sh 2>&1) || status=$?
if [ $status = 2 ] && [ "$text" = "check: refusing a path with a newline" ] && [ ! -e "$tree/early" ]; then echo "ok   check-with-rattle.sh in a checkout with a newline: refused"; else echo "FAIL check-with-rattle.sh in a checkout with a newline: exit $status: $text"; bad=1; fi
# With both prerequisites: the real wrapper and the real tls-request.sh in a tree of stand-ins. pg_tls_check prints
# $TEST_TLS_OUTPUT (where \0 stands for a NUL) and succeeds, so only the wrapper can notice a live run that did not happen.
mkdir -p "$tree/tools/agent" "$tree/db/postgres/scripts"
cp "$here/check-with-rattle.sh" "$tree/db/postgres/"; cp "$here/scripts/tls-request.sh" "$tree/db/postgres/scripts/"
printf '%s\n' '#!/usr/bin/env bash' 'while [ $# -gt 0 ]; do [ "$1" != --out ] || echo "{}" > "$2"; shift; done' > "$tree/tools/agent/check"
: > "$tree/db/postgres/scripts/sync-usage.py"
cat > "$tree/db/postgres/scripts/build-unproved.sh" <<'EOF'
#!/usr/bin/env bash
mkdir -p "$1"; printf '%s\n' '#!/usr/bin/env bash' 'printf "%b\n" "$TEST_PG_OUTPUT"' > "$1/pg_check"; chmod +x "$1/pg_check"
EOF
cat > "$tree/db/postgres/scripts/build-tls.sh" <<'EOF'
#!/usr/bin/env bash
mkdir -p "$OUT"; printf '%s\n' '#!/usr/bin/env bash' 'printf "%b\n" "$TEST_TLS_OUTPUT"' > "$OUT/pg_tls_check"; chmod +x "$OUT/pg_tls_check"
EOF
chmod +x "$tree/tools/agent/check" "$tree/db/postgres/scripts/"*.sh
wrapper() {   # NAME WANTED_EXIT WANTED_TEXT TLS_OUTPUT [SETTING...]
    local name=$1 want=$2 text=$3 output=$4 status=0 got; shift 4
    got=$("${clean[@]}" -u CASCABEL_PG_HOST -u CASCABEL_PG_PASSWORD_FILE FAST=1 CASCABEL_AGENT_OUT="$tree/out" TEST_TLS_OUTPUT="$output" TEST_PG_OUTPUT="$offline" \
        PG_TLS_BASE=/b PG_TLS_PKI=/p "$@" bash "$tree/db/postgres/check-with-rattle.sh" 2>&1 | tr -d '\0') || status=$?
    if [ $status = "$want" ] && grep -qF -- "$text" <<<"$got"; then echo "ok   check-with-rattle.sh, $name: exit $status"
    else echo "FAIL check-with-rattle.sh, $name: exit $status, wanted $want and '$text'"; tail -3 <<<"$got"; bad=1; fi
}
offline='db_postgres self-check: 1 checks, 0 failed'
summary='db_postgres TLS check: 18 checks, 0 failed'; passed='db/postgres check (fast): passed'
wrapper "live run done" 0 "$passed" $'live TLS: ran\n'"$summary" CASCABEL_PG_TLS_HOST=localhost
wrapper "live asked for, but the check says nothing of it" 1 'the live TLS check did not run' "$summary" CASCABEL_PG_TLS_HOST=localhost
wrapper "live asked for, but skipped" 1 'the live TLS check did not run' $'live TLS: skipped\n'"$summary" CASCABEL_PG_TLS_PORT=5432
for line in 'live TLS: ran 0 checks' 'live TLS: ran (0 checks)' 'live TLS: ran, but skipped' 'live TLS: ran ' ' live TLS: ran' 'not live TLS: ran'; do
    wrapper "live asked for, but the line is '$line'" 1 'the live TLS check did not run' "$line"$'\n'"$summary" CASCABEL_PG_TLS_HOST=localhost
done
nul='live TLS: ran\0, but skipped\n'$summary$'\nend\nend'
wrapper "live asked for, but a NUL and more text follow in the line" 1 'the live TLS check did not run' "$nul" CASCABEL_PG_TLS_HOST=localhost
wrapper "live run done, but a NUL and more text follow in the summary" 1 "check: pg_tls_check reports no passed check" 'live TLS: ran\n'"$summary"'\0, 3 not run\nend\nend' CASCABEL_PG_TLS_HOST=localhost
wrapper "live run done, but the summary goes on" 1 "check: pg_tls_check reports no passed check" $'live TLS: ran\n'"$summary, 3 not run" CASCABEL_PG_TLS_HOST=localhost
wrapper "live run done, but no check counted" 1 "check: pg_tls_check reports no passed check" $'live TLS: ran\ndb_postgres TLS check: 0 checks, 0 failed' CASCABEL_PG_TLS_HOST=localhost
wrapper "no live run asked for" 0 "$passed" "$summary"
# The same for the lines of pg_check: a live run that was asked for with CASCABEL_PG_HOST, and the summary.
pg=(CASCABEL_PG_HOST=127.0.0.1 CASCABEL_PG_DATABASE=cascabel_disposable); ran='live suites: ran against CASCABEL_PG_HOST (3 checks)'
wrapper "live suites done" 0 "$passed" "$summary" "${pg[@]}" TEST_PG_OUTPUT="$ran\\n$offline"
for line in 'live suites: skipped' "${ran/3/0}" "$ran, but skipped" "$ran\\0, but skipped"; do
    wrapper "live suites asked for, but the line is '$line'" 1 'the live suites did not run' "$summary" "${pg[@]}" TEST_PG_OUTPUT="$line\\n$offline"
done
for line in "${offline/1/0}" "$offline, 3 not run" "$offline\\0, 3 not run"; do wrapper "the summary of pg_check is '$line'" 1 'pg_check reports no passed check' "$summary" TEST_PG_OUTPUT="$line"; done
# The whole wrapper, not the fast mode: what the caller has under the name of a log that it might write stays.
for name in check-pages.sh test-tls-request.sh planted-selftest.sh planted.sh; do printf '%s\n' '#!/usr/bin/env bash' 'echo "planted: 1 refused, 0 accepted, 0 skipped"; echo "planted-selftest: 1 cases, 0 failed"' > "$tree/db/postgres/scripts/$name"; done
chmod +x "$tree/db/postgres/scripts/"*.sh; mkdir "$tree/db/postgres/broken" "$tree/out/tls-request"
: > "$tree/db/postgres/broken/one.rs"; : > "$tree/db/postgres/scripts/write-status.py"; echo '[]' > "$tree/db/postgres/planted-selfcheck.json"; echo '{}' > "$tree/db/postgres/status.json"
wrapper "whole run, live run done" 0 'db/postgres check: all passed' $'live TLS: ran\n'"$summary" CASCABEL_PG_TLS_HOST=localhost FAST=0
wrapper "whole run, live asked for, but skipped" 1 'the live TLS check did not run' $'live TLS: skipped\n'"$summary" CASCABEL_PG_TLS_HOST=localhost FAST=0
wrapper "whole run, live asked for, but a NUL and more text follow in the line" 1 'the live TLS check did not run' "$nul" CASCABEL_PG_TLS_HOST=localhost FAST=0
echo mine > "$tree/target"
for kind in file link; do
    rm -f "$tree/out/tls-request.out"; if [ $kind = file ]; then echo mine > "$tree/out/tls-request.out"; else ln -s "$tree/target" "$tree/out/tls-request.out"; fi
    wrapper "whole run, tls-request.out is a $kind of the caller" 0 'db/postgres check: all passed' "$summary" FAST=0
    [ -L "$tree/out/tls-request.out" ] && now=link || now=file
    if [ $now = $kind ] && cmp -s "$tree/out/tls-request.out" <(echo mine) && cmp -s "$tree/target" <(echo mine); then echo "ok   the $kind is unchanged"
    else echo "FAIL the $kind was changed"; bad=1; fi
done
# holds itself: an entry too many, one too few, and a folder that is not there.
mkdir "$tree/few"; : > "$tree/few/a"
if holds "$tree/few" a && ! holds "$tree/few" && ! holds "$tree/few" a b && ! holds "$tree/none"; then echo "ok   holds: exact"; else echo "FAIL holds: not exact"; bad=1; fi
if [ "${2:-}" != inner ]; then
    # Once more with = in every path. A setting of the caller must not get into the output.
    mkdir -p "$tree/x=1/db/postgres"; cp -r "$here/scripts" "$here/check-with-rattle.sh" "$tree/x=1/db/postgres/"; status=0
    text=$(TLS_REQUEST_SENTINEL=setting-of-the-caller bash "$tree/x=1/db/postgres/scripts/test-tls-request.sh" "$tree/x=1/out" inner 2>&1) || status=$?
    if [ $status = 0 ] && ! grep -aq setting-of-the-caller <<<"$text"; then echo "ok   this test with = in all paths: passed, and no setting printed"
    else echo "FAIL this test with = in all paths: exit $status, or a setting was printed"; bad=1; fi
fi
[ $bad = 0 ] && echo "tls request test: all passed"
exit $bad
