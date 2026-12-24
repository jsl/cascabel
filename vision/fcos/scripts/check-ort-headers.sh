#!/usr/bin/env bash
# Refuse early to build the real engine against the CPU test double. tests/fake/onnxruntime_c_api.h shares its file
# name with the ONNX Runtime header but not its ABI; an object compiled against it and linked with libonnxruntime would
# call through the wrong OrtApi slots. The refusal itself is in c/fcos_engine.c, so it also holds in every later
# compilation; this runs the compiler on that file without output.
# Usage: scripts/check-ort-headers.sh ORT_INCLUDE   (exit 0 = the engine compiles against these headers)
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
inc=${1:?usage: check-ort-headers.sh ORT_INCLUDE}
[ -f "$inc/onnxruntime_c_api.h" ] || { echo "REFUSED: no onnxruntime_c_api.h in $inc" >&2; exit 1; }
inc=$(cd "$inc" && pwd)
if ! why=$(cc -std=gnu11 -fsyntax-only -I "$inc" "$here/c/fcos_engine.c" 2>&1); then
  printf '%s\n' "$why" | grep -m3 'error' >&2 || true
  command -v cc >/dev/null || { echo "check-ort-headers: no C compiler (cc)" >&2; exit 1; }
  echo "REFUSED: $inc is the fcos_native CPU test double (tests/fake) or not an ONNX Runtime C API include directory" >&2
  exit 1
fi
