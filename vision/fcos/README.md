# fcos_native: a native FCOS detector engine for Rattle (optional, native)

`fcos_native` runs a torchvision-style FCOS detector (ResNet50-FPN backbone and head exported to ONNX) without a
Python interpreter: ONNX Runtime's C API with the CUDA execution provider for the network, a PTX kernel for
preprocessing (BGR u8 -> RGB, /255, ImageNet normalisation, zero padding to a multiple of 32), and a C
postprocess (`c/fcos_post.c`) that reproduces `torchvision.models.detection.FCOS.postprocess_detections` at resize
scale 1. Rattle sees one `Engine` handle (`u64` id), byte slices in and detections out as f32 bit patterns.

It is an **optional foreign-FFI package** with no dependency from, or on, Cascabel's core. No model weights or
footage are included: bring your own ONNX export with outputs `cls_logits [1,A,C]`, `bbox_regression [1,A,4]`,
`bbox_ctrness [1,A,1]` (A = anchors over 5 FPN levels),
all float32, with at most 4096 classes (C). A model with other outputs is refused with a runtime error at `detect`.

```rust
let eng = fcos_native::Engine::open("model.onnx", ptx_bytes, 1920, 1080, 4096)?;
let dets = eng.detect(&bgr_frame, 1920, 1080, 1920 * 3, 0.25f32.to_bits())?;   // Vec<Detection>, score-sorted
eng.close()?;
```

Layout:

| Path | What |
|---|---|
| `c/fcos_post.c` | postprocess: score `sqrt(sigmoid(cls) * sigmoid(ctr))`, `> thresh`, top-k per level, `BoxLinearCoder(normalize_by_size)`, anchor strides `pad // grid`, clip, batched NMS (coordinate trick), max detections |
| `c/fcos_engine.c` | engine: pinned staging, H2D, preprocessing kernel, ORT run with device-bound input, postprocess; handle ids; per-stage timings |
| `c/fdr_shim.c` | float-free ABI for Rattle (f32 as bits, timings as ns) |
| `src/` | Rattle crate `fcos_native` (`Engine`, `Detection`, `DetError`) |
| `bench/main.rs` | `fde_d`: Rattle bench, writes the same output format as `tools/fde_bench.c` for byte comparison; `--misuse` |
| `tools/fde_bench.c`, `tools/fde_worker.c` | C bench; a bounded Unix-socket + shared-memory detection worker (protocol v1, deadlines, clean drain on SIGTERM) |
| `tests/post_test.c` | CPU-only postprocess tests with hand-derived vectors |
| `tests/lifecycle_test.c`, `tests/lifecycle/main.rs` | CPU-only retained-state lifecycle conformance of the real engine sources, in C and through the Rattle crate (`fde_life`) |
| `tests/fake/` | test double for the CUDA driver API and the ONNX Runtime C API (CPU only; never link it with the real libraries) |
| `scripts/check-ort-headers.sh`, `scripts/test-ort-headers.sh` | refuses `tests/fake` (or any directory without the C API header) as `ORT_INCLUDE` before a build; the engine source itself refuses that header in every build that is not a CPU test. The second script tests both |

Environment knobs: `FDE_TF32` (1 default = ORT CUDA EP default TF32 convolutions; 0 = fp32), `FDE_CONV_ALGO`
(`HEURISTIC` default, `EXHAUSTIVE`, `DEFAULT`), `FDE_GRAPH_OPT` (0, 1, 2; default all).

## Build and check

```sh
scripts/ci-cpu.sh            # CPU only: kernel digests, C warnings as errors, postprocess tests (+ASan/UBSan if available)
ORT_INCLUDE=... scripts/ci-cpu.sh                                             # also compiles the engine against ORT headers
scripts/build-ffi.sh RATTLE RATTLE_LIBRARY /abs/out ORT_INCLUDE ORT_LIBDIR    # fde_d (unproved; needs ORT 1.31 + CUDA EP libs)
scripts/gpu-check.sh /abs/out ORT_INCLUDE ORT_LIBDIR MODEL.onnx FRAMES.u8 W H [REF.bin]   # Rattle == C, misuse, [== REF]; needs a current build-ffi.sh
python tools/export_synthetic.py /abs/synth   # seeded random-weight FCOS ONNX + synthetic frames (torch, torchvision)
scripts/cpu-lifecycle.sh /abs/out [RATTLE_CHECKOUT]       # lifecycle: C (plain, ASan+UBSan, TSan) and, with Rattle, fde_life
```

The scripts work in new folders of their own inside the output folder and leave its other files alone. `build-ffi.sh`
leaves `fde_d` and `fde_d.inputs` there; it replaces an `fde_d` only if it finds its own `fde_d.inputs` beside it, and
a failed build keeps the earlier pair. `gpu-check.sh` keeps each run's results in a new `gpu.XXXXXX`, so an earlier
result can serve as `REF.bin`.

The lifecycle test links `c/fcos_engine.c`, `c/fdr_shim.c` and `c/fcos_post.c` unmodified against `tests/fake/`,
which counts every context, module, buffer and ORT object it hands out, checks every handle and bound it is given, runs
a CPU port of the preprocessing kernel and a seeded synthetic head, and can fail any checked call. The test requires
that open and detect release everything on every failure path, that ids are never reused and failed opens consume
none, that a failure does not poison a live engine, that a retained engine's detections equal a fresh engine's byte
for byte (sizes, orders, threads), and that nothing grows over 300 retained calls. It fails every status-returning
call of open (19 points) and detect (21 points) in turn, refuses models whose output shapes or element types are not FCOS heads, and
requires a row-padded frame to give the packed frame's bytes at the engine's own maximum size. It says nothing about ONNX Runtime,
cuDNN or the GPU. The preflight reads procfs, file metadata, the loader cache and ELF headers only, and looks for
ONNX Runtime and CUDA libraries only where `ORT_INCLUDE`, `ORT_LIBDIR` and `CUDA_LIBDIR` point.

`ci-cpu.sh` prints an explicit `SKIP` line for every check it cannot run (sanitizers the compiler lacks, the engine
compile without `ORT_INCLUDE`, all GPU checks). GPU checks need a CUDA device, ONNX Runtime 1.31 (GPU build) and its
CUDA 13 libraries, a model and frames; ONNX Runtime and the CUDA libraries are not vendored.

The preprocessing kernel is this package's own: `kernels/preprocess.cu`, compiled offline to `kernels/preprocess.ptx`
by `scripts/gen_ptx.c` with NVRTC 12.8.93 (`compute_75`, `--fmad=false`; PTX ISA 8.7, `.target sm_75`), pinned by
`kernels/SHA256SUMS`. It loads on compute capability 7.5 or newer with a driver for CUDA 12.8 or newer. To regenerate:
`cc scripts/gen_ptx.c -ldl -o gen_ptx && ./gen_ptx libnvrtc.so.12 kernels/preprocess.cu compute_75 kernels/preprocess.ptx`.

One engine serves one input size best: ONNX Runtime's CUDA convolutions re-plan when the input shape changes, so a
caller alternating two sizes on one engine pays that cost on every switch. Open one engine per input size.

## Packaging

There is no active Shed manifest. `Shed.proposal.toml` records the intended one (`kind = "foreign-ffi"`, contract
status `none`); today `shed verify` rejects foreign packages under the pure-only policy, as intended, and there is no
Bazel target `//vision/fcos:fcos_native`. The build is `scripts/build-ffi.sh`, which needs `c/`, `src/`, `bench/`,
`kernels/` and `scripts/` from this directory and nothing outside it; `tests/` and `tools/` hold the CPU tests, the
C bench and worker, and the synthetic exporter.

## Results (2026-12-19, RTX 5090, driver 615.71.09, ORT 1.31.0, one 2-class FCOS-ResNet50-FPN fp32 export, 420 frames 1920x1080)

| Check | Result |
|---|---|
| vs torchvision FCOS, both fp32 (TF32 off) | 3332/3332 boxes matched, worst IoU 0.999996, worst score diff 2.6e-6 |
| Rattle (`fde_d`) vs C (`fde_bench`) | byte-identical output, twice |
| Rattle adapter overhead per call | 0.9 us p50, 4.7 us p99 |
| Warm call, TF32 (default) | p50 17.9 ms, p99 18.2 ms (torchvision eager TF32: 28.4 / 30.2 ms) |
| Warm call, fp32 | p50 33.9 ms (torchvision eager fp32: 42.9 ms) |
| Engine ready (session + warm-up), worker | 0.53-0.57 s (5 runs) |
| Misuse (`fde_d --misuse`) | 10/10 refused with typed errors |
| Postprocess CPU tests | 19/19, also under ASan+UBSan |

TF32 changes results: with TF32 on, detections differ from an fp32 reference beyond 1e-3 in score on about 1% of
boxes near the threshold, as torch's own TF32 setting does. Pick the precision explicitly; `FDE_TF32=0` reproduces fp32.
Exact score ties are ordered by input index (stable); torch's CUDA top-k leaves tie order unspecified.

Deployment footprint: only `libonnxruntime`, its CUDA provider, cuBLAS/cuBLASLt, cuRAND, cudart and the cuDNN
graph/heuristic/ops/engine libraries are mapped at runtime (1.7 GB); cuFFT and cuDNN adv/ext/cnn are not loaded
with this model (outputs byte-identical without them, all three conv algorithm modes and both precisions).

## Trust

See [TRUST.md](TRUST.md). Not pure, no contract lock, unproved build. The engine's correctness rests on ONNX Runtime,
cuDNN/cuBLAS and the driver; the checks above are empirical at the tested shapes and hardware.
