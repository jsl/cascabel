#!/usr/bin/env bash
# CPU-only checks for fcos_native: compile every C file with warnings as errors (ORT headers optional) and run the
# postprocess tests, with ASan/UBSan when the compiler supports them. GPU checks are skipped explicitly.
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd); out=${OUT:-$(mktemp -d)}
(cd "$here/kernels" && sha256sum -c SHA256SUMS)
cc -O2 -std=gnu11 -Wall -Werror -c "$here/c/fcos_post.c" -o "$out/fcos_post.o"
cc -O2 -std=gnu11 -Wall -Werror -c "$here/scripts/gen_ptx.c" -o "$out/gen_ptx.o"
cc -O2 -std=gnu11 -Wall -Werror -I "$here/c" "$here/tests/post_test.c" "$here/c/fcos_post.c" -lm -o "$out/post_test"
"$out/post_test"
if cc -fsanitize=address,undefined -x c -o /dev/null - <<<'int main(void){return 0;}' 2>/dev/null; then
  cc -O1 -g -fsanitize=address,undefined -std=gnu11 -I "$here/c" "$here/tests/post_test.c" "$here/c/fcos_post.c" -lm -o "$out/post_test_san"
  "$out/post_test_san"
else
  echo "SKIP sanitizers: not supported by cc"
fi
cc -O2 -std=gnu11 -Wall -Werror -c "$here/c/fdr_shim.c" -o "$out/fdr_shim.o"
if [ -n "${ORT_INCLUDE:-}" ]; then
  cc -O2 -std=gnu11 -Wall -Wno-unused-result -I "$ORT_INCLUDE" -c "$here/c/fcos_engine.c" -o "$out/fcos_engine.o"
  echo "engine compiles against ORT headers in $ORT_INCLUDE"
else
  echo "SKIP engine compile: set ORT_INCLUDE to the ONNX Runtime 1.31 C API headers"
fi
echo "SKIP GPU checks (fde_d parity/misuse, scripts/gpu-check.sh): need a CUDA device, ORT GPU libraries, a model and frames"
