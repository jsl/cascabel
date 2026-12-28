#!/usr/bin/env bash
set -euo pipefail
unset CDPATH   # it could lead the next line into another checkout
cd "$(dirname "$0")/../.."
export OUT=${OUT:-$PWD/build}/listeners
tls/scripts/build.sh bounded_listener
. tls/scripts/own-folder.sh
new_folder "$OUT/test-certs.XXXXXX"; export CERTS=$folder; trap 'drop_folder "$folder_fd" "$CERTS"' EXIT
tls/scripts/make-certs.sh "$CERTS"
python3 -B runtime/dispatch/tests/listener.py
