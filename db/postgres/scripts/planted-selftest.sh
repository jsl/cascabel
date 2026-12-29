#!/usr/bin/env bash
# Checks scripts/planted.sh itself: a planted-bug harness that counts a broken build or a broken
# environment as "refused" proves nothing. Each case runs planted.sh on a one-mutation list
# (PLANTED_FILE) and requires its verdict and exit status:
#   0. a real planted bug, working environment            -> REFUSED, exit 0
#      the same bug, but the list names another check, a check that the unchanged copy prints
#      too, or none                                       -> ERROR, exit 2, never REFUSED
#      no bug but a time limit that fails, in a mutation that names the session limit
#                                                         -> ERROR, exit 2, never REFUSED
#      no bug but a test server that answers too late, in a mutation that names a login fault
#                                                         -> ERROR, exit 2, never REFUSED
#      the same bug, with a compiler that succeeds without writing a program, or that writes the
#      program of the unchanged copy                      -> INVALID or ACCEPTED, never REFUSED
#   1. a NO-OP mutation (a comment)                        -> ACCEPTED, exit 1
#   2. a mutation that does not compile                    -> INVALID, exit 2
#   3. a real planted bug with no compiler (RATTLE unset   -> ERROR baseline, exit 2, never REFUSED
#      to a missing path)
#   4. with PG_TLS_BASE and PG_TLS_PKI: a TLS NO-OP with   -> ERROR baseline, exit 2, never REFUSED
#      no rustc (RUSTC set to a missing path)
#   5. OUT holds a file or a link named planted-results.json.new, or planted-results.json is a link: nothing but
#      OUT/planted-results.json changes, in a good run and with a baseline that does not build
#   6. OUT with a newline in its path                      -> exit 2, and nothing is written, beside it neither
#   7. an empty list, one that is not JSON, or one of which every mutation is skipped, with the results of an earlier
#      run in OUT                                         -> exit 2, and those results are gone
#   8. another folder takes the place of the work folder, or of the copy of the sources in it, before planted.sh opens it,
#      during a build or a check, or at the end           -> exit 2, and that folder is as it was
# Prints `planted-selftest: N cases, 0 failed`; exits 1 on any failed case.
#
#   db/postgres/scripts/planted-selftest.sh [OUT]   (default ${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/db/db_postgres/planted-selftest)
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
out=${1:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/db/db_postgres/planted-selftest}
case "$out" in /tmp/*) echo "planted-selftest: refusing /tmp (RAM-backed)" >&2; exit 2 ;; esac
case $out in /*) ;; *) out=$PWD/$out ;; esac   # not through $(pwd), which drops a newline at the end
case $out in *$'\n'*) echo "planted-selftest: refusing a path with a newline" >&2; exit 2 ;; esac   # before anything is written
[ -z "${TEST_INNER:-}" ] || { echo "TEST_INNER is set: not refused" >&2; exit 9; }   # started by the test of the line above
mkdir -p "$out"; out=$(mktemp -d "$out/selftest.XXXXXX"); trap 'rm -rf "$out"' EXIT
cases=0; failed=0
# holds DIR [NAME...]: DIR has exactly these entries. Not through ls, whose output depends on QUOTING_STYLE.
holds() { local d=$1; shift; cmp -s <({ find "$d" -mindepth 1 -maxdepth 1 -printf '%f\0' || printf 'not listed\0'; } 2> /dev/null | LC_ALL=C sort -z) <([ $# = 0 ] || printf '%s\0' "$@" | LC_ALL=C sort -z); }

# case NAME WANT_STATUS WANT_PREFIX MUTATION_JSON [ENV=VALUE...]
case_() {
    local name=$1 want_status=$2 want=$3 json=$4; shift 4
    cases=$((cases + 1))
    printf '[%s]\n' "$json" > "$out/$name.json"
    local status=0
    env "$@" PLANTED_FILE="$out/$name.json" bash "$here/scripts/planted.sh" "$out/$name" > "$out/$name.out" 2>&1 || status=$?
    local refused_ok=0
    case "$want" in REFUSED*) refused_ok=1 ;; esac
    if [ "$status" = "$want_status" ] && grep -aq "^$want" "$out/$name.out" \
        && { [ "$refused_ok" = 1 ] || ! grep -aq '^REFUSED' "$out/$name.out"; }; then
        echo "ok   $name: exit $status, $(grep -am1 "^$want" "$out/$name.out" | cut -c1-100)"
    else
        echo "FAIL $name: want exit $want_status and a line starting '$want' (and no REFUSED unless wanted); got exit $status:"
        sed 's/^/     /' "$out/$name.out" | tail -5
        failed=$((failed + 1))
    fi
}

noop='{"name": "NO-OP (a comment)", "file": "src/lib.rt", "old": "#![targets(\"x86_64-linux\")]", "new": "#![targets(\"x86_64-linux\")]\n// planted-selftest: no change"}'
broken='{"name": "does not compile", "file": "src/lib.rt", "old": "#![targets(\"x86_64-linux\")]", "new": "#![targets(\"x86_64-linux\")]\nthis is not rattle"}'
real='{"name": "is_fk_violation misses 23503", "file": "src/errmap.rt", "old": "code == b\"23503\" || code == b\"23001\"", "new": "code == b\"23001\"", "refused_by": "is_fk_violation: 23503 and 23001 only"}'
other=${real/is_fk_violation: 23503 and 23001 only/a check that passes}
printed=${real/is_fk_violation: 23503 and 23001 only/db_postgres self-check: }
unnamed=${real/, \"refused_by\": \"is_fk_violation: 23503 and 23001 only\"/}
# The probe-limit test gives up at once, as on a machine too busy for it: a FAIL line, but not of the bug.
late='{"name": "no session limit", "file": "tests/pool_checks.rs", "old": "Duration::from_secs(120)", "new": "Duration::from_secs(0)", "refused_by": "pool: a caller out of probes keeps to the cap (2 sessions for 1;"}'

# 7. A run that ends before it tried a mutation leaves no results of an earlier run.
earlier() {   # NAME WANT LIST ENTRIES
    cases=$((cases + 1)); mkdir "$out/$1"; printf '[%s]\n' "$entry" > "$out/$1/planted-results.json"; printf '%s\n' "$3" > "$out/$1.json"; local status=0
    PLANTED_FILE="$out/$1.json" PG_TLS_BASE= PG_TLS_PKI= CASCABEL_PG_HOST= bash "$here/scripts/planted.sh" "$out/$1" > "$out/$1.out" 2>&1 || status=$?
    if [ $status = 2 ] && grep -aq "$2" "$out/$1.out" && python3 -c 'import json, sys; r = json.load(open(sys.argv[1])); sys.exit(len(r) != int(sys.argv[2]) or any(e["result"] == "REFUSED" for e in r))' "$out/$1/planted-results.json" "$4"
    then echo "ok   $1: exit $status, and the earlier results are gone"; else echo "FAIL $1: exit $status, wanted 2, or the earlier results are still there"; failed=$((failed + 1)); fi
}
no_compiler() { case_ no-compiler 2 "ERROR baseline" "$real" RATTLE=/nonexistent/rattle PG_TLS_BASE= PG_TLS_PKI= CASCABEL_PG_HOST=; }
if [ "${2:-}" = inner ]; then no_compiler; exit $failed; fi   # started below, with = in every path
# holds itself: an entry too many, one too few, and a folder that is not there.
cases=$((cases + 1)); mkdir "$out/few"; : > "$out/few/a"
if holds "$out/few" a && ! holds "$out/few" && ! holds "$out/few" a b && ! holds "$out/none"; then echo "ok   holds: exact"; else echo "FAIL holds: not exact"; failed=$((failed + 1)); fi
# 0. The real mutation is refused in a working environment (else case 3 would say nothing).
case_ real-bug 0 "REFUSED is_fk_violation" "$real" PG_TLS_BASE= PG_TLS_PKI= CASCABEL_PG_HOST=
# 5. The names beside the result, and the target of a link, are not planted.sh's.
theirs() { mkdir "$out/$1"; echo mine > "$out/$1.target"; echo mine > "$out/$1/planted-results.json.new"; ln -s "$out/$1.target" "$out/$1/planted-results.json"; }
linked() { mkdir "$out/$1"; echo mine > "$out/$1.target"; ln -s "$out/$1.target" "$out/$1/planted-results.json.new"; }
same() {   # KIND DIR: the file or link of that kind is as it was, of the same type and with the same target
    cmp -s "$2.target" <(echo mine) && [ ! -L "$2.target" ] && case $1 in
        theirs) [ -f "$2/planted-results.json.new" ] && [ ! -L "$2/planted-results.json.new" ] && cmp -s "$2/planted-results.json.new" <(echo mine) ;;
        linked) [ -L "$2/planted-results.json.new" ] && cmp -s <(readlink -n "$2/planted-results.json.new") <(printf %s "$2.target") ;;
    esac
}
# RESULTS LIST ENTRIES: the results are a JSON list with ENTRIES entries, none, or the only mutation of LIST, refused by
# the check that LIST names.
results() {
    python3 - "$1" "$2" "$3" <<'PY'
import json, sys
r, muts, n = json.load(open(sys.argv[1])), json.load(open(sys.argv[2])), int(sys.argv[3])
def refused(e, m):
    return (isinstance(e, dict) and e.get("name") == m["name"] and e.get("refused_by") == m["refused_by"] and e.get("result") == "REFUSED"
            and e.get("exit") is not True and e.get("exit") == 1 and isinstance(e.get("fail_lines"), list)
            and any(isinstance(l, str) and l.startswith("FAIL db_postgres: " + m["refused_by"]) for l in e["fail_lines"]))
sys.exit(not (isinstance(r, list) and len(r) == n and all(refused(e, m) for e, m in zip(r, muts, strict=n > 0))))
PY
}
kept() {   # KIND NAME ENTRIES: as above, and the result is a file of its own with the ENTRIES verdicts of this run
    cases=$((cases + 1)); local d=$out/$2
    if same "$1" "$d" && [ -f "$d/planted-results.json" ] && [ ! -L "$d/planted-results.json" ] \
        && results "$d/planted-results.json" "$out/$2.json" "$3" && holds "$d" planted-results.json planted-results.json.new
    then echo "ok   $2: the other files are unchanged"; else echo "FAIL $2: another file of OUT was changed, or the result is not that of this run"; ls -lA "$d" | sed 's/^/     /'; failed=$((failed + 1)); fi
}
# The comparison itself: a file in place of a link, or a link in place of a file, is a change although both read the same.
for kind in theirs linked; do
    cases=$((cases + 1)); d=$out/$kind-swapped; $kind $kind-swapped; same $kind "$d" && before=same || before=changed
    rm "$d/planted-results.json.new"; if [ $kind = linked ]; then echo mine > "$d/planted-results.json.new"; else ln -s "$d.target" "$d/planted-results.json.new"; fi
    if [ $before = same ] && ! same $kind "$d"; then echo "ok   $kind-swapped: noticed"; else echo "FAIL $kind-swapped: $before before, and the swap was not noticed"; failed=$((failed + 1)); fi
done
for kind in theirs linked; do
    $kind $kind-good; case_ $kind-good 0 "REFUSED is_fk_violation" "$real" PG_TLS_BASE= PG_TLS_PKI= CASCABEL_PG_HOST=; kept $kind $kind-good 1
    $kind $kind-baseline; case_ $kind-baseline 2 "ERROR baseline" "$real" RATTLE=/nonexistent/rattle PG_TLS_BASE= PG_TLS_PKI= CASCABEL_PG_HOST=; kept $kind $kind-baseline 0
done
# The target of a link counts whole, a newline at its end too; and the results of another run are not taken for these.
cases=$((cases + 1)); d=$out/linked-newline; linked linked-newline; ln -sfn "$d.target"$'\n' "$d/planted-results.json.new"
if ! same linked "$d"; then echo "ok   linked-newline: noticed"; else echo "FAIL linked-newline: another target was not noticed"; failed=$((failed + 1)); fi
printf '[%s]\n' "$real" > "$out/list"
judge() {   # NAME WANT ENTRIES RESULTS
    local got=no; cases=$((cases + 1)); printf '%s\n' "$4" > "$out/judged"; results "$out/judged" "$out/list" "$3" 2> /dev/null && got=yes
    if [ $got = "$2" ]; then echo "ok   results, $1: $got"; else echo "FAIL results, $1: $got, wanted $2"; failed=$((failed + 1)); fi
}
entry='{"name": "is_fk_violation misses 23503", "refused_by": "is_fk_violation: 23503 and 23001 only", "result": "REFUSED", "exit": 1, "fail_lines": ["FAIL db_postgres: is_fk_violation: 23503 and 23001 only"]}'
earlier empty-list "nothing counted (the list is empty)" "[]" 0
earlier no-list "JSONDecodeError" "[" 0
earlier all-skipped "nothing counted (every mutation was skipped)" "[${real/\{/\{\"live\": true, }]" 1
judge "none" yes 0 '[]'; judge "an object for a list" no 0 '{}'; judge "one that should not be there" no 0 "[$entry]"
judge "the refusal" yes 1 "[$entry]"; judge "none for one" no 1 '[]'
judge "another mutation" no 1 "[${entry/misses 23503/misses 23001}]"
judge "another check in the list" no 1 "[${entry/\"refused_by\": \"is_fk/\"refused_by\": \"another\", \"was\": \"is_fk}]"
judge "refused by another check" no 1 "[${entry/FAIL db_postgres: is_fk_violation: 23503 and 23001 only/FAIL db_postgres: another check}]"
judge "not refused" no 1 "[${entry/REFUSED/ACCEPTED}]"
# 6. $(pwd) would drop the newline and name the folder beside it.
mkdir "$out/beside" "$out/beside"$'\n'; echo mine > "$out/beside/planted-results.json"
newline() {   # NAME FOLDER OUT: planted.sh in FOLDER with that OUT
    local status=0 text; cases=$((cases + 1))
    text=$(cd "$2" && PLANTED_FILE="$out/list" RATTLE=/nonexistent/rattle PG_TLS_BASE= PG_TLS_PKI= CASCABEL_PG_HOST= bash "$here/scripts/planted.sh" "$3" 2>&1) || status=$?
    if [ $status = 2 ] && [ "$text" = "planted: refusing a path with a newline" ] && holds "$out/beside" planted-results.json \
        && cmp -s "$out/beside/planted-results.json" <(echo mine) && holds "$out/beside"$'\n' && [ ! -e "$out/new"$'\n' ]; then echo "ok   newline, $1: refused"
    else echo "FAIL newline, $1: exit $status, or something was written: $text"; failed=$((failed + 1)); fi
}
for style in literal shell-always c locale; do export QUOTING_STYLE=$style   # how ls writes names must not matter
    newline "at the end of OUT ($style)" "$out" "$out/beside"$'\n'; newline "in the current folder ($style)" "$out/beside"$'\n' .; newline "in a new OUT ($style)" "$out" "$out/new"$'\n'
done; unset QUOTING_STYLE
# The checkout itself: with the newline dropped, its sources would come from the checkout beside it.
mkdir -p "$out/checkout"$'\n'/db/postgres/scripts "$out/of-checkout"; cp "$here/scripts/planted.sh" "$out/checkout"$'\n'/db/postgres/scripts/
cases=$((cases + 1)); status=0; text=$(PLANTED_FILE="$out/list" bash "$out/checkout"$'\n'/db/postgres/scripts/planted.sh "$out/of-checkout" 2>&1) || status=$?
if [ $status = 2 ] && [ "$text" = "planted: refusing a path with a newline" ] && holds "$out/of-checkout"; then echo "ok   newline, at the end of the checkout: refused"
else echo "FAIL newline, at the end of the checkout: exit $status: $text"; failed=$((failed + 1)); fi
cases=$((cases + 1)); status=0; TEST_INNER=1 bash "$here/scripts/planted-selftest.sh" "$out/new"$'\n' > /dev/null 2>&1 || status=$?
if [ $status = 2 ] && [ ! -e "$out/new"$'\n' ]; then echo "ok   newline, this script: refused"; else echo "FAIL newline, this script: exit $status"; failed=$((failed + 1)); fi
case_ another-check 2 "ERROR is_fk_violation" "$other" PG_TLS_BASE= PG_TLS_PKI= CASCABEL_PG_HOST=
case_ always-printed 2 "ERROR is_fk_violation misses 23503  (the baseline prints" "$printed" PG_TLS_BASE= PG_TLS_PKI= CASCABEL_PG_HOST=
case_ no-check-named 2 "ERROR is_fk_violation misses 23503  (the list does not name" "$unnamed" PG_TLS_BASE= PG_TLS_PKI= CASCABEL_PG_HOST=
stalled='{"name": "login not checked", "file": "tests/self_check.rs", "old": "fn serve(stream: &mut TcpStream, mode: Fake) {", "new": "fn serve(stream: &mut TcpStream, mode: Fake) {\n    std::thread::sleep(Duration::from_secs(3));", "refused_by": "planted: AuthenticationOk without SCRAM is refused when a password is configured: connected"}'
case_ stalled-server 2 "ERROR login not checked  (exit 1, without" "$stalled" PG_TLS_BASE= PG_TLS_PKI= CASCABEL_PG_HOST=
# A compiler that builds the unchanged copy, then does nothing or repeats that program.
cat > "$out/once" <<'EOF'
#!/usr/bin/env bash
while [ $# -gt 0 ]; do args+=("$1"); [ "$1" != --output ] || output=$2; shift; done
if [ ! -e "$KEEP" ]; then "$REAL" "${args[@]}" && cp "$output" "$KEEP"; elif [ -n "${REPEAT:-}" ]; then cp "$KEEP" "$output"; fi
EOF
chmod +x "$out/once"
compiler=${RATTLE:-${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}/build/rattle}
case_ no-program 2 "INVALID" "$real" RATTLE="$out/once" REAL="$compiler" KEEP="$out/kept1" PG_TLS_BASE= PG_TLS_PKI= CASCABEL_PG_HOST=
case_ old-program 1 "ACCEPTED" "$real" RATTLE="$out/once" REAL="$compiler" KEEP="$out/kept2" REPEAT=1 PG_TLS_BASE= PG_TLS_PKI= CASCABEL_PG_HOST=
case_ time-limit 2 "ERROR no session limit  (exit 1, without" "$late" PG_TLS_BASE= PG_TLS_PKI= CASCABEL_PG_HOST=
case_ noop 1 "ACCEPTED" "$noop" PG_TLS_BASE= PG_TLS_PKI= CASCABEL_PG_HOST=
case_ does-not-compile 2 "INVALID" "$broken" PG_TLS_BASE= PG_TLS_PKI= CASCABEL_PG_HOST=
no_compiler
# env before a path with = would print all settings of the caller.
cases=$((cases + 1)); status=0; mkdir -p "$out/x=1/db" "$out/x=1/tools"; cp -r "$here" "$out/x=1/db/"; cp -r "$here/../../tools/evidence" "$out/x=1/tools/"
mkdir "$out/x=1/tls"; cp -r "$here/../../tls/scripts" "$out/x=1/tls/"
text=$(PLANTED_SENTINEL=setting-of-the-caller bash "$out/x=1/db/postgres/scripts/planted-selftest.sh" "$out/x=1/out" inner 2>&1) || status=$?
if [ $status = 0 ] && ! grep -aq setting-of-the-caller <<<"$text"; then echo "ok   a case with = in all paths: passed, and no setting printed"
else echo "FAIL a case with = in all paths: exit $status, or a setting was printed"; failed=$((failed + 1)); fi
# A source that changes during the run: every mutation is made in a new copy, so a refusal could be of that change.
mkdir -p "$out/edited/db" "$out/edited/tools"; cp -r "$here" "$out/edited/db/"; cp -r "$here/../../tools/evidence" "$out/edited/tools/"
for d in "$here"/../../*/ "$here"/../*/; do d=${d%/}; case $d in "$here/../../db"|*/tools|*/build|*/postgres) ;; *) p=${d#"$here/../"}; p=${p#../}; case $d in "$here"/../../*) t=$out/edited/$p ;; *) t=$out/edited/db/$p ;; esac; [ -e "$t" ] || ln -s "$d" "$t" ;; esac; done
cat > "$out/editor" <<'EOF'
#!/usr/bin/env bash
[ -z "${EDIT:-}" ] || echo "// edited" >> "$EDIT"
exec "$REAL" "$@"
EOF
chmod +x "$out/editor"; printf '[%s]\n' "$real" > "$out/edited.json"
for edit in "" "$out/edited/db/postgres/src/new.rt"; do
    cases=$((cases + 1)); status=0
    EDIT=$edit REAL=$compiler RATTLE="$out/editor" PLANTED_FILE="$out/edited.json" PG_TLS_BASE= PG_TLS_PKI= CASCABEL_PG_HOST= bash "$out/edited/db/postgres/scripts/planted.sh" "$out/edited-out" > "$out/edited.out" 2>&1 || status=$?
    if [ -z "$edit" ]; then want="0 true"; else want="2 false"; fi
    got="$status $(python3 -c 'import json, sys; print(str(bool(json.load(open(sys.argv[1])))).lower())' "$out/edited-out/planted-results.json")"
    if [ "$got" = "$want" ] && { [ -z "$edit" ] || grep -q "a source changed during this run" "$out/edited.out"; }; then echo "ok   edited${edit:+ during the run}: exit $status"
    else echo "FAIL edited${edit:+ during the run}: exit and results $got, wanted $want"; sed 's/^/     /' "$out/edited.out" | tail -5; failed=$((failed + 1)); fi
done
# 8. Another folder takes the place of the work folder (PART is empty) or of the copy in it (PART=/src-copy), at one moment.
# These programs stand in for the compiler, mktemp and python3, so no compiler decides what happens to that folder.
mkdir "$out/stand-ins" "$out/theirs" "$out/theirs/src"; echo theirs > "$out/theirs/src/lib.rt"; echo theirs > "$out/theirs/keep"
cat > "$out/exchange" <<'EOF'
exchange() {   # MOMENT
    [ "$1" = "$MOMENT" ] || return 0
    local at=("$TO"/planted.*); at=${at[0]}$PART
    [ ! -e "$at" ] || mv "$at" "$TO.moved"
    cp -r "$THEIRS" "$at"; printf %s "$at" > "$TO.at"
}
EOF
cat > "$out/stand-ins/compiler" <<'EOF'
#!/usr/bin/env bash
# The first program passes, the second prints a FAIL line.
. "$EXCHANGE"
while [ $# -gt 0 ]; do [ "$1" != --output ] || output=$2; shift; done
if [ -e "$TO.built" ]; then n=2; else n=1; : > "$TO.built"; fi
exchange build$n
if [ $n = 1 ]; then printf '%s\n' '#!/bin/sh' 'echo passed' > "$output"
else printf '%s\n' '#!/usr/bin/env bash' '. "$EXCHANGE"; exchange check; echo "FAIL stand-in"; exit 1' > "$output"; fi
chmod +x "$output"
EOF
printf '%s\n' '#!/usr/bin/env bash' '. "$EXCHANGE"; "$MKTEMP" "$@"; status=$?; exchange made; exit $status' > "$out/stand-ins/mktemp"
printf '%s\n' '#!/usr/bin/env bash' '. "$EXCHANGE"; "$PYTHON" "$@"; status=$?; exchange end; exit $status' > "$out/stand-ins/python3"
chmod +x "$out/stand-ins/"*
printf '[%s, "refused_by": "stand-in"}]\n' "${noop%\}}" > "$out/exchanged.json"
exchanged() {   # MOMENT PART WANT_STATUS WANT_TEXT
    local name=exchanged-$1${2:+-copy} status=0 at=; cases=$((cases + 1))
    MOMENT=$1 PART=$2 TO=$out/$name THEIRS=$out/theirs EXCHANGE=$out/exchange MKTEMP=$(command -v mktemp) PYTHON=$(command -v python3) PATH=$out/stand-ins:$PATH \
        RATTLE=$out/stand-ins/compiler PLANTED_FILE=$out/exchanged.json PG_TLS_BASE= PG_TLS_PKI= CASCABEL_PG_HOST= bash "$here/scripts/planted.sh" "$out/$name" > "$out/$name.out" 2>&1 || status=$?
    [ ! -e "$out/$name.at" ] || at=$(cat "$out/$name.at")
    if [ $status = "$3" ] && grep -aqF "$4" "$out/$name.out" && case $1 in
            never) [ -z "$at" ] && holds "$out/$name" planted-results.json ;;   # the work folder is gone
            *) [ -n "$at" ] && diff -r "$out/theirs" "$at" > /dev/null ;;
        esac && case $1 in
            never|end) ;;   # counted before the exchange
            *) ! grep -aq '^planted: 1 refused' "$out/$name.out" && { [ "$1" = made ] || cmp -s "$out/$name/planted-results.json" <(printf '[]'); } ;;
        esac
    then echo "ok   $name: exit $status"
    else echo "FAIL $name: exit $status, wanted $3 and '$4', or the other folder was changed:"; { diff -r "$out/theirs" "$at" 2>&1 || true; } | sed 's/^/     /'
        sed 's/^/     /' "$out/$name.out" | tail -5; failed=$((failed + 1)); fi
}
exchanged never "" 0 "planted: 1 refused, 0 accepted, 0 skipped"
exchanged made "" 2 "was replaced before it was opened"
for moment in build1 build2 check; do for part in "" /src-copy; do exchanged $moment "$part" 2 "is no longer the folder that this run made"; done; done
for part in "" /src-copy; do exchanged end "$part" 2 "planted: not removed: "; done
# pg_check that refuses the server has not tested the planted bug, so it must not count as refused.
if [ -n "${CASCABEL_PG_HOST:-}" ] && [ -n "${CASCABEL_PG_PASSWORD:-}" ]; then
    moved='{"name": "another server", "live": true, "file": "tests/pool_checks.rs", "old": "DATABASE: &str = \"cascabel_disposable\"", "new": "DATABASE: &str = \"elsewhere\""}'
    case_ server-refused 2 "ERROR another server  (FAIL pg_check refuses this server" "$moved" PG_TLS_BASE= PG_TLS_PKI=
else
    echo "skip server-refused (set CASCABEL_PG_HOST and the others)"
fi
if [ -n "${PG_TLS_BASE:-}" ] && [ -n "${PG_TLS_PKI:-}" ]; then
    tlsnoop='{"name": "TLS NO-OP (a comment)", "binary": "pg_tls_check", "file": "shell/src/tls.rs", "old": "use cascabel_tls", "new": "// planted-selftest: no change\nuse cascabel_tls"}'
    case_ tls-no-rustc 2 "ERROR baseline" "$tlsnoop" RUSTC=/nonexistent/rustc CASCABEL_PG_HOST=
else
    echo "skip tls-no-rustc (set PG_TLS_BASE and PG_TLS_PKI)"
fi
echo "planted-selftest: $cases cases, $failed failed"
[ "$failed" = 0 ]
