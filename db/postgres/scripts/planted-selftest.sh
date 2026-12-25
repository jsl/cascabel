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
# Prints `planted-selftest: N cases, 0 failed`; exits 1 on any failed case.
#
#   db/postgres/scripts/planted-selftest.sh [OUT]   (default ${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/db/db_postgres/planted-selftest)
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
out=${1:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/db/db_postgres/planted-selftest}
case "$out" in /tmp/*) echo "planted-selftest: refusing /tmp (RAM-backed)" >&2; exit 2 ;; esac
mkdir -p "$out"; out=$(mktemp -d "$(cd "$out" && pwd)/selftest.XXXXXX"); trap 'rm -rf "$out"' EXIT
cases=0; failed=0

# case NAME WANT_STATUS WANT_PREFIX MUTATION_JSON [ENV=VALUE...]
case_() {
    local name=$1 want_status=$2 want=$3 json=$4; shift 4
    cases=$((cases + 1))
    printf '[%s]\n' "$json" > "$out/$name.json"
    local status=0
    env "$@" PLANTED_FILE="$out/$name.json" "$here/scripts/planted.sh" "$out/$name" > "$out/$name.out" 2>&1 || status=$?
    local refused_ok=0
    case "$want" in REFUSED*) refused_ok=1 ;; esac
    if [ "$status" = "$want_status" ] && grep -q "^$want" "$out/$name.out" \
        && { [ "$refused_ok" = 1 ] || ! grep -q '^REFUSED' "$out/$name.out"; }; then
        echo "ok   $name: exit $status, $(grep -m1 "^$want" "$out/$name.out" | cut -c1-100)"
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

# 0. The real mutation is refused in a working environment (else case 3 would say nothing).
case_ real-bug 0 "REFUSED is_fk_violation" "$real" PG_TLS_BASE= PG_TLS_PKI= CASCABEL_PG_HOST=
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
case_ no-compiler 2 "ERROR baseline" "$real" RATTLE=/nonexistent/rattle PG_TLS_BASE= PG_TLS_PKI= CASCABEL_PG_HOST=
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
