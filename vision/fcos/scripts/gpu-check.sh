#!/usr/bin/env bash
# GPU checks for fcos_native: the Rattle bench (fde_d, from build-ffi.sh) and the C bench (fde_bench) must write
# byte-identical detections for the same model and frames, fde_d --misuse must refuse every misuse case, and, when a
# reference file is given, the output must equal it byte for byte (e.g. an earlier run on another GPU or driver).
# Usage: scripts/gpu-check.sh OUT ORT_INCLUDE ORT_LIBDIR MODEL.onnx FRAMES.u8 W H [REF.bin]
#   OUT: the absolute directory build-ffi.sh built fde_d into. FRAMES.u8: W*H*3 BGR bytes per frame, concatenated.
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
out=${1:?OUT}; ortinc=${2:?ORT_INCLUDE}; ortlib=${3:?ORT_LIBDIR}; model=${4:?MODEL}; frames=${5:?FRAMES}
w=${6:?W}; h=${7:?H}; ref=${8:-}
ptx=$here/kernels/preprocess.ptx
(cd "$here/kernels" && sha256sum -c --quiet SHA256SUMS)
cc -O2 -std=gnu11 -Wall -Wno-unused-result -I "$ortinc" -I "$here/c" "$here/c/fcos_post.c" "$here/c/fcos_engine.c" \
   "$here/tools/fde_bench.c" -L "$ortlib" -l:libonnxruntime.so.1 -lcuda -lm -lpthread -lrt -Wl,-rpath,"$ortlib" \
   -o "$out/fde_bench"
export LD_LIBRARY_PATH=$ortlib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}
"$out/fde_bench" "$model" "$ptx" "$frames" "$w" "$h" 0.25 "$out/c.bin" > "$out/c.jsonl"
"$out/fde_d" "$model" "$ptx" "$frames" "$w" "$h" 0x3e800000 "$out/rattle.bin" > "$out/rattle.jsonl"
fail=0
if cmp -s "$out/c.bin" "$out/rattle.bin"; then echo "PASS rattle == C: byte-identical ($(wc -c < "$out/c.bin") bytes)"
else echo "FAIL rattle != C"; fail=1; fi
if "$out/fde_d" "$model" "$ptx" "$frames" "$w" "$h" 0x3e800000 /dev/null --misuse; then echo "PASS misuse"
else echo "FAIL misuse"; fail=1; fi
if [ -n "$ref" ]; then
  if cmp -s "$ref" "$out/rattle.bin"; then echo "PASS == reference $(basename "$ref")"
  else echo "FAIL != reference $(basename "$ref")"; fail=1; fi
else
  echo "SKIP reference comparison: no REF.bin given"
fi
exit $fail
