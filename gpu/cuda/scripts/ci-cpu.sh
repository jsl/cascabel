#!/usr/bin/env bash
# CPU-only checks for gpu_cuda: the C adapter compiles with warnings as errors, fixture checksums match, and (when a
# Rattle compiler is given) the self-check builds and either passes on a GPU or exits 3 (explicit skip) without one.
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd); out=${OUT:-$(mktemp -d)}
cc -O2 -std=gnu11 -Wall -Werror -c "$here/c/rattle_cuda.c" -o "$out/rattle_cuda.o"
(cd "$here/fixtures" && sha256sum -c SHA256SUMS)
if [ -n "${RATTLE:-}" ] && [ -n "${RATTLE_LIBRARY:-}" ]; then
  "$here/scripts/build-ffi.sh" "$RATTLE" "$RATTLE_LIBRARY" "$out/build"
  set +e; "$out/build/gpu_cuda_check" "$here/fixtures/kernels.ptx"; rc=$?; set -e
  case $rc in 0) echo "gpu_cuda_check: pass" ;; 3) echo "SKIP gpu_cuda_check: no CUDA driver or device" ;; *) exit $rc ;; esac
else
  echo "SKIP Rattle build: set RATTLE and RATTLE_LIBRARY"
fi
