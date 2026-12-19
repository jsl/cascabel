# fcos_native trust inventory

| Component | Origin | Checked by | Trusted for |
|---|---|---|---|
| `src/lib.rs` | this package (Rattle) | type checker, unproved build; `fde_d --misuse` | handle ownership, slice lengths, error mapping |
| `src/ffi.rt` contracts | this package | nothing (axioms) | counts and lengths within the given slices |
| `c/fdr_shim.c` | this package, C11 | `-Wall -Werror`; byte-identical bench output | bit-preserving float/ns conversion |
| `c/fcos_engine.c` | this package, C11 | misuse cases; parity vs torchvision fp32 | handle registry, bounds, staging, ORT/CUDA calls |
| `c/fcos_post.c` | this package, C11 | `tests/post_test.c` (CPU, ASan/UBSan); parity vs torchvision | postprocess semantics |
| `kernels/preprocess.cu` → `kernels/preprocess.ptx` | this package; PTX from NVRTC 12.8.93 (`scripts/gen_ptx.c`, offline) | end-to-end parity vs torchvision fp32; SHA256SUMS | layout + normalisation arithmetic |
| ONNX Runtime 1.31.0 + CUDA EP | Microsoft, binary | parity results only | the network forward pass |
| cuDNN 9, cuBLAS/cuBLASLt 13, cuRAND, cudart | NVIDIA, binary | parity results only | convolution and GEMM arithmetic |
| `libcuda.so.1` | NVIDIA driver | nothing | device memory, launches |
| the ONNX model | user supplied | user | everything the model computes |

- Build mode: `rattle link --unproved`; no verdict; no active Shed manifest (`Shed.proposal.toml`, contract status
  `none`). No candidate lock is proposed.
- Checked separately: compiled (GCC 13.3 and 15, warnings as errors), CPU-tested (`tests/post_test.c`, also under
  ASan/UBSan), GPU-tested (parity and misuse on the GPUs listed in the README). Nothing here is proved.
- No host proof covers GPU code (kernels, cuDNN, ORT CUDA EP). Precision (TF32 vs fp32) is a caller decision.
- Shape ops run on ORT's CPU EP by ORT's own placement; compute nodes run on CUDA (no silent CPU fallback for
  convolutions was observed; the engine does not prevent ORT's placement decisions).
