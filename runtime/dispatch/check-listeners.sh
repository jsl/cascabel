#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."
export OUT=${OUT:-$PWD/build}/listeners
tls/scripts/build.sh bounded_listener
tls/scripts/make-certs.sh "$OUT/test-certs"
python3 -B runtime/dispatch/tests/listener.py
