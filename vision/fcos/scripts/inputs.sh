#!/usr/bin/env bash
# Digests of what fde_d is made from (c/, src/, bench/ and scripts/build-ffi.sh, and the headers directly in ORT_INCLUDE; not the
# compiler or the libraries) and, with OUT, of OUT/fde_d itself. build-ffi.sh stores them as
# OUT/fde_d.inputs; gpu-check.sh compares them, so that an older fde_d cannot pass for the sources it checks.
# Usage: scripts/inputs.sh ORT_INCLUDE [OUT]
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
ortinc=${1:?ORT_INCLUDE}; out=${2:-}
(cd "$here" && find c src bench scripts/build-ffi.sh -type f | LC_ALL=C sort | xargs -r sha256sum)
(cd "$ortinc" && find . -maxdepth 1 -name '*.h' | LC_ALL=C sort | xargs -r sha256sum)
if [ -n "$out" ]; then (cd "$out" && sha256sum fde_d); fi
