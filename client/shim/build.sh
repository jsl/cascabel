#!/usr/bin/env bash
# Builds crate `client_shim`, its self-check and the `stopwatch_wasm` example with real Rattle,
# `rattle build --unproved`, through the root ../../build.sh (whose CRATES table lists
# wasm_spec, client_wasm and client_shim).
#
#   ./build.sh [BINARY...]                 default: shim_self_check stopwatch_wasm
#   OUT=/some/scratch/dir ./build.sh       default OUT: ${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/wasm/shim/build
# RATTLE, RATTLE_LIBRARY, RATTLE_FLAGS and REUSE go to ../../build.sh.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
export OUT=${OUT:-${CASCABEL_SCRATCH:-$HOME/.cache/cascabel}/wasm/shim/build}
case "$OUT" in "${RATTLE_CHECKOUT:-$HOME/src/rattle/rattle}"/*|/tmp*) echo "OUT must not be inside the Rattle checkout or /tmp" >&2; exit 2 ;; esac
[ $# -gt 0 ] || set -- shim_self_check stopwatch_wasm
exec "$here/../../build.sh" "$@"
