#!/usr/bin/env bash
# Runs the full TLS test suite:
#   1. tls/scripts/test-hello-tls.sh (in-memory self-check + live HTTPS server checks)
#   2. tls/client/check-with-rattle.sh (end-to-end fetch HTTPS + mail STARTTLS/SMTPS + negative checks)
#
# Env: OUT (default ${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/tls-client/build), TLS_PORT (default 4840),
#      CASCABEL_TEST_PORTS (default 4845-4869).
set -euo pipefail
scripts_dir=$(cd "$(dirname "$0")" && pwd)
tls=$(cd "$scripts_dir/.." && pwd)
export OUT=${OUT:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/tls-client/build}
export CASCABEL_TEST_PORTS=${CASCABEL_TEST_PORTS:-4845-4869}

if [ "${SKIP_BUILD:-0}" != 1 ]; then
    "$tls/scripts/build.sh" hello_tls tls_self_check tls_client tls_client_check
fi
SKIP_BUILD=1 "$tls/scripts/test-hello-tls.sh" "${TLS_PORT:-4840}"
SKIP_BUILD=1 "$tls/client/check-with-rattle.sh"
