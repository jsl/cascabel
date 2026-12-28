#!/usr/bin/env bash
# Builds and runs the end-to-end outbound TLS client checks (`tls_client_check`):
# real HTTPS via `cascabel_fetch_shell::Client` + `TlsConnector`, real SMTP STARTTLS &
# SMTPS via `cascabel_mail_mailer` + `TlsMailTransport`, and negative fail-closed checks
# (untrusted CA, wrong hostname, empty/corrupt PEM roots).
#
# Env: OUT (default ${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/tls-client/build), CASCABEL_TEST_PORTS (default 4845-4869),
#      SKIP_BUILD=1 to reuse binaries.
set -euo pipefail
client_dir=$(cd "$(dirname "$0")" && pwd)
tls=$(cd "$client_dir/.." && pwd)
export OUT=${OUT:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/tls-client/build}
export CASCABEL_TEST_PORTS=${CASCABEL_TEST_PORTS:-4845-4869}
mkdir -p "$OUT/tls"

if [ "${SKIP_BUILD:-0}" != 1 ]; then
    "$tls/scripts/build.sh" tls_client_check
fi

. "$tls/scripts/own-folder.sh"
new_folder "$OUT/tls/client-test-certs.XXXXXX"; pki=$folder; trap 'drop_folder "$folder_fd" "$pki"' EXIT
"$tls/scripts/make-certs.sh" "$pki" >/dev/null
"$OUT/tls_client_check" \
    "$pki/ca.pem" \
    "$pki/chain.pem" \
    "$pki/key.pem" \
    "$pki/other-ca.pem" \
    "$pki/other-chain.pem" \
    "$pki/other-key.pem"
