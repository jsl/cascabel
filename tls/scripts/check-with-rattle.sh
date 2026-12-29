#!/usr/bin/env bash
# Runs the full TLS test suite:
#   0. tls/scripts/test-make-certs.sh (the test certificates never replace a file), and
#      tls/scripts/test-own-folder.sh (the folders that the scripts make and remove, also in the POSIX mode of bash)
#   1. tls/scripts/test-hello-tls.sh (in-memory self-check + live HTTPS server checks)
#   2. tls/client/check-with-rattle.sh (end-to-end fetch HTTPS + mail STARTTLS/SMTPS + negative checks)
#
# Env: OUT (default ${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/tls-client/build), TLS_PORT (default 4840),
#      CASCABEL_TEST_PORTS (default 4845-4869).
# Refuses an OUT with a newline or a colon in its path (exit 2), as test-make-certs.sh does.
set -euo pipefail
scripts_dir=$(cd "$(dirname "$0")" && pwd)
tls=$(cd "$scripts_dir/.." && pwd)
export OUT=${OUT:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/tls-client/build}
case $OUT in /*) full=$OUT ;; *) full=$PWD/$OUT ;; esac
case $full in *[$'\n':]*) echo "tls check: refusing an OUT with a newline or a colon in its path" >&2; exit 2 ;; esac
export CASCABEL_TEST_PORTS=${CASCABEL_TEST_PORTS:-4845-4869}

if [ "${SKIP_BUILD:-0}" != 1 ]; then
    "$tls/scripts/build.sh" hello_tls tls_self_check tls_client tls_client_check
fi
"$tls/scripts/test-make-certs.sh" "$OUT"
"$tls/scripts/test-own-folder.sh" "$OUT"
SKIP_BUILD=1 "$tls/scripts/test-hello-tls.sh" "${TLS_PORT:-4840}"
SKIP_BUILD=1 "$tls/client/check-with-rattle.sh"
