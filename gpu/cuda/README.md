# gpu_cuda: a narrow CUDA driver adapter for Rattle (optional, native)

`gpu_cuda` lets a Rattle program open an NVIDIA device, allocate and copy device buffers, load PTX and launch three
image-layout kernels. It is an **optional foreign-FFI package**: nothing in Cascabel's core depends on it, and it
adds no CUDA or ML dependency to any other package. It follows the pattern of `db/sqlite` (`src/ffi.rt` extern block,
a C adapter, `rattle imports` + `rattle link --unproved --image`).

Design rules (see `c/rattle_cuda.c`):

- **No device pointer reaches Rattle.** Devices, buffers and modules are `u64` handle ids from a registry of 256
  slots under one mutex; ids are never reused, and every call validates the id and its kind (`RCU_E_HANDLE` for
  zero, stale, forged or wrong-kind ids).
- Host bytes cross only as slices (pointer + length), bounds-checked in C. Buffers are capped at 1 GiB; device copies
  check `offset + len <= size`; kernels refuse aliasing source/destination and strides below `3 * width`.
- No float crosses the ABI: f32 parameters travel as their bits (`&[u32]`).
- `libcuda.so.1` is `dlopen`ed at first use, so the binary starts and reports `NoDriver` on a host without a driver.
- PTX must be NUL-terminated exactly once; it is JIT-compiled by the driver (`cuModuleLoadDataEx`). A PTX the
  driver cannot load returns `Ptx(code)`, and `jit_log()` returns the driver's JIT error log.

```rust
let dev = gpu_cuda::Device::open(0)?;                 // Err(NoDriver) / Err(NoDevice) without a GPU
let module = dev.load_module(&ptx_with_one_nul)?;     // PTX text + exactly one trailing NUL
let src = dev.alloc(frame.len() as u64)?;             // a Buffer handle, never a pointer
let dst = dev.alloc((3 * w * h) as u64)?;
src.write(0, &frame)?;
gpu_cuda::bgr_to_chw_rgb_u8(&module, &src, w, h, stride, &dst)?;
let mut planes = vec![0u8; (3 * w * h) as usize];
dst.read(0, &mut planes)?;
```

## Build and check

```sh
scripts/build-ffi.sh RATTLE_BINARY RATTLE_LIBRARY OUT_DIR     # unproved build of check/src/main.rs
OUT_DIR/gpu_cuda_check fixtures/kernels.ptx                  # exit 0 pass, 1 fail, 3 = skipped (no driver/device)
```

The self-check runs a 1 MiB round trip, the u8 and f32 layout kernels against CPU oracles (byte-exact and
bit-exact at an odd 641x37 shape with a padded stride) and 16 misuse cases: zero, forged and stale handles,
wrong-kind handles, use after close, aliasing, out-of-bounds offsets, oversize allocations, an empty frame, a bad
stride, a bad device ordinal, a PTX with an ISA no driver supports. On a host without a GPU it prints `no_driver` or `no_device` and exits 3; CI treats 3 as
an explicit skip.

`fixtures/kernels.ptx` is generated offline from `fixtures/kernels.cu` by `scripts/gen_ptx.c` with NVRTC 12.8.93
(PyPI `nvidia-cuda-nvrtc-cu12==12.8.93`; `--gpu-architecture=compute_75 --fmad=false`), giving PTX ISA 8.7 and
`.target sm_75`; `fixtures/SHA256SUMS` pins both files. To regenerate (byte-identical):

```sh
cc scripts/gen_ptx.c -ldl -o gen_ptx            # no CUDA headers needed: NVRTC is loaded with dlopen
./gen_ptx libnvrtc.so.12 fixtures/kernels.cu compute_75 fixtures/kernels.ptx
```

**Target limits.** The driver JIT-compiles this PTX for the device it runs on, so it loads on compute capability 7.5
or newer (Turing and later) with a driver that supports CUDA 12.8 or newer. Older GPUs (cc < 7.5) and older drivers
are not supported by this file: an older driver returns `GpuError::Ptx` (unsupported PTX ISA) with its JIT log in
`gpu_cuda::jit_log()`. Only the devices and drivers in the table below were tested. The first version of this
package shipped NVRTC 13.0 `compute_120` PTX (ISA 9.0), which loads only on compute capability 12.0 with a CUDA 13
driver; that limitation no longer applies to the fixture, and the same source can be rebuilt for `compute_120`.

## Hardware results (2026-12-19)

Self-check: 1 MiB round trip, both layout kernels against CPU oracles at 641x37 with a padded stride, 16 misuse cases
(including an unloadable PTX ISA, which must return `Ptx`). All rows: `failed_checks` 0, u8 mismatches 0, f32 bit
mismatches 0. The same `fixtures/kernels.ptx` (SHA-256 `84bd0f26...4c4cb`) was used on every host.

| Host GPU | cc | Driver (CUDA driver API) | Built with | Self-check | No-device path |
|---|---|---|---|---|---|
| RTX 5090 | 12.0 | 615.71.09 (13.4) | GCC 15.3, glibc 2.44 | pass | `no_device`, exit 3 |
| RTX 5070 Ti | 12.0 | 595.99.02 (13.2) | GCC 15.2, glibc 2.43 | pass | `no_device`, exit 3 |
| RTX 5070 | 12.0 | 610.88 (13.3) | binary from the GCC 13.3 host (no compiler on this host) | pass | `no_device`, exit 3 |
| Quadro RTX 4000 | 7.5 | 595.112.07 (13.2) | GCC 13.3, glibc 2.39 | pass | `no_device`, exit 3 |
| none (container, no `libcuda.so.1`) | - | - | GCC 13.3 binary | `no_driver`, exit 3 | - |

The no-device path was exercised with `CUDA_VISIBLE_DEVICES=` (the driver loads, no device is visible); the
no-driver path in an `ubuntu:24.04` container without NVIDIA libraries. Each Rattle build on these hosts used only the
files of this directory (from `git archive`) plus the Rattle compiler and library.

## Packaging

There is no active Shed manifest. `Shed.proposal.toml` records the intended one (`kind = "foreign-ffi"`, contract
status `none`); today `shed verify` rejects foreign packages under the pure-only policy, as intended, and there is
no Bazel target `//gpu/cuda:gpu_cuda`. The build is `scripts/build-ffi.sh`, which needs `c/`, `src/`, `check/`,
`fixtures/` and `scripts/` from this directory and nothing outside it. The package adds no CUDA dependency to the
framework: nothing outside `gpu/cuda` refers to it, and `libcuda.so.1` is loaded at run time only.

## Trust

See [TRUST.md](TRUST.md). This package is **not pure** and has **no contract lock**: the contracts in `src/ffi.rt`
are axioms about C and driver code that no proof checks, and no host proof covers a GPU kernel.
