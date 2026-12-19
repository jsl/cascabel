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
- PTX must be NUL-terminated exactly once; it is JIT-compiled by the driver (`cuModuleLoadData`).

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
bit-exact at an odd 641x37 shape with a padded stride) and 15 misuse cases: zero, forged and stale handles,
wrong-kind handles, use after close, aliasing, out-of-bounds offsets, oversize allocations, an empty frame, a bad
stride, a bad device ordinal. On a host without a GPU it prints `no_driver` or `no_device` and exits 3; CI treats 3 as
an explicit skip.

`fixtures/kernels.ptx` was generated offline from `fixtures/kernels.cu` by `scripts/gen_ptx.c` (NVRTC 13.0.3,
`--gpu-architecture=compute_120 --fmad=false`; PTX ISA 9.0, `.target sm_120`); `fixtures/SHA256SUMS` pins both.
This PTX loads only on compute capability 12.0 devices; for older GPUs regenerate with a lower virtual architecture
(the kernels use no 12.x features): `cc scripts/gen_ptx.c -lnvrtc -o gen_ptx && ./gen_ptx fixtures/kernels.cu
compute_80 kernels.ptx`. Only the sm_120 file was tested.

## Hardware results (2026-12-19)

RTX 5090 (cc 12.0), driver 615.71.09 (driver API 13.4): self-check passes; driver init 97 ms, 1 MiB round trip
0.33 ms, PTX JIT 15.8 ms (three kernels), u8 mismatches 0, f32 bit mismatches 0. A C control program
(same kernels, raw driver API) gives the same results. Full unproved build: 2.7 s.

## Trust

See [TRUST.md](TRUST.md). This package is **not pure** and has **no contract lock**: the contracts in `src/ffi.rt`
are axioms about C and driver code that no proof checks, and no host proof covers a GPU kernel.
