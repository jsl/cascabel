#!/usr/bin/env bash
# Checks scripts/planted.sh itself: a planted-bug harness that counts a broken build or a broken
# environment as "refused" proves nothing. Each case runs planted.sh on a one-mutation list
# (PLANTED_FILE) and requires its verdict and exit status:
#   0. a real planted bug, working environment            -> REFUSED, exit 0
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
mkdir -p "$out"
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
real='{"name": "is_fk_violation misses 23503", "file": "src/errmap.rt", "old": "code == b\"23503\" || code == b\"23001\"", "new": "code == b\"23001\""}'

# 0. The real mutation is refused in a working environment (else case 3 would say nothing).
case_ real-bug 0 "REFUSED is_fk_violation" "$real" PG_TLS_BASE= PG_TLS_PKI= CASCABEL_PG_HOST=
case_ noop 1 "ACCEPTED" "$noop" PG_TLS_BASE= PG_TLS_PKI= CASCABEL_PG_HOST=
case_ does-not-compile 2 "INVALID" "$broken" PG_TLS_BASE= PG_TLS_PKI= CASCABEL_PG_HOST=
case_ no-compiler 2 "ERROR baseline" "$real" RATTLE=/nonexistent/rattle PG_TLS_BASE= PG_TLS_PKI= CASCABEL_PG_HOST=
if [ -n "${PG_TLS_BASE:-}" ] && [ -n "${PG_TLS_PKI:-}" ]; then
    tlsnoop='{"name": "TLS NO-OP (a comment)", "binary": "pg_tls_check", "file": "shell/src/tls.rs", "old": "use cascabel_tls", "new": "// planted-selftest: no change\nuse cascabel_tls"}'
    case_ tls-no-rustc 2 "ERROR baseline" "$tlsnoop" RUSTC=/nonexistent/rustc CASCABEL_PG_HOST=
else
    echo "skip tls-no-rustc (set PG_TLS_BASE and PG_TLS_PKI)"
fi
echo "planted-selftest: $cases cases, $failed failed"
[ "$failed" = 0 ]
