#!/usr/bin/env bash
# Says whether the settings ask for the TLS check: prints "none", "offline" (PG_TLS_BASE and PG_TLS_PKI) or
# "live" (one of the six CASCABEL_PG_TLS_* settings below too). Exit 2 if something is asked for that cannot run, so that
# check-with-rattle.sh never skips it. scripts/test-tls-request.sh checks this.
set -euo pipefail
live=
for name in HOST PORT USER DATABASE ROOTS PASSWORD; do
    var=CASCABEL_PG_TLS_$name; [ -z "${!var:-}" ] || live=$var
done
if [ -n "${PG_TLS_BASE:-}" ] && [ -n "${PG_TLS_PKI:-}" ]; then
    if [ -n "$live" ]; then echo live; else echo offline; fi
elif [ -n "$live${PG_TLS_BASE:-}${PG_TLS_PKI:-}" ]; then
    echo "check: the TLS check was asked for (${live:-PG_TLS_BASE or PG_TLS_PKI} is set), but it needs both PG_TLS_BASE and PG_TLS_PKI" >&2; exit 2
else
    echo none
fi
