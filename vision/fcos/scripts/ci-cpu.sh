#!/usr/bin/env bash
# CPU-only checks for fcos_native: compile every C file with warnings as errors (ORT headers optional) and run the
# postprocess tests, with ASan/UBSan when the compiler supports them. GPU checks are skipped explicitly.
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
# A new folder in OUT (default: the system's folder for temporary files), removed at the end.
if [ -n "${OUT:-}" ]; then mkdir -p "$OUT"; out=$(mktemp -d "$(cd "$OUT" && pwd)/ci-cpu.XXXXXX"); else out=$(mktemp -d); fi
trap 'rm -rf "$out"' EXIT
# fcos_post.c is always built with -ffp-contract=off: with FMA available (-march=...) gcc would otherwise fuse
# operations in the box decode and change detections, and the Rattle port (post/) is byte-identical only to this form.
(cd "$here/kernels" && sha256sum -c SHA256SUMS)
cc -O2 -std=gnu11 -Wall -Werror -ffp-contract=off -c "$here/c/fcos_post.c" -o "$out/fcos_post.o"
cc -O2 -std=gnu11 -Wall -Werror -c "$here/scripts/gen_ptx.c" -o "$out/gen_ptx.o"
cc -O2 -std=gnu11 -Wall -Werror -ffp-contract=off -I "$here/c" "$here/tests/post_test.c" "$here/c/fcos_post.c" -lm -o "$out/post_test"
"$out/post_test"
if cc -fsanitize=address,undefined -x c -o /dev/null - <<<'int main(void){return 0;}' 2>/dev/null; then
  cc -O1 -g -fsanitize=address,undefined -std=gnu11 -ffp-contract=off -I "$here/c" "$here/tests/post_test.c" "$here/c/fcos_post.c" -lm -o "$out/post_test_san"
  "$out/post_test_san"
else
  echo "SKIP sanitizers: not supported by cc"
fi
cc -O2 -std=gnu11 -Wall -Werror -c "$here/c/fdr_shim.c" -o "$out/fdr_shim.o"
# Retained-state lifecycle of the real engine sources against the CPU test double (scripts/cpu-lifecycle.sh runs the
# sanitizer and Rattle variants as well).
cc -O2 -std=gnu11 -Wall -Werror -ffp-contract=off -DFCOS_CPU_TEST_BUILD -I "$here/tests/fake" -I "$here/c" "$here/tests/lifecycle_test.c" \
   "$here/tests/fake/fake_gpu.c" "$here/c/fcos_engine.c" "$here/c/fcos_post.c" "$here/c/fdr_shim.c" -lm -lpthread \
   -o "$out/lifecycle_test"
mkdir -p "$out/lifecycle"
"$out/lifecycle_test" "$out/lifecycle" "$here/kernels/preprocess.ptx" --threads | tail -1
# The test double shares the real header's file name: no production build may use it, from whatever folder.
mkdir -p "$out/ort-headers"
"$here/scripts/test-ort-headers.sh" "$out/ort-headers"
if [ -n "${ORT_INCLUDE:-}" ]; then
  ORT_INCLUDE=$(cd "$ORT_INCLUDE" && pwd)
  "$here/scripts/check-ort-headers.sh" "$ORT_INCLUDE"
  cc -O2 -std=gnu11 -Wall -Werror -Wno-unused-result -I "$ORT_INCLUDE" -c "$here/c/fcos_engine.c" -o "$out/fcos_engine.o"
  echo "engine compiles against ORT headers in $ORT_INCLUDE"
else
  echo "SKIP engine compile: set ORT_INCLUDE to the ONNX Runtime 1.31 C API headers"
fi
echo "SKIP GPU checks (fde_d parity/misuse, scripts/gpu-check.sh): need a CUDA device, ORT GPU libraries, a model and frames"
