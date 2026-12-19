# gpu_cuda trust inventory

| Component | Origin | Checked by | Trusted for |
|---|---|---|---|
| `src/lib.rs` (Rattle wrappers) | this package | Rattle type checker, unproved build; self-check | handle ownership, error mapping |
| `src/ffi.rt` contracts | this package | nothing (axioms) | output lengths stay within the given slices |
| `c/rattle_cuda.c` (handle registry, bounds checks) | this package, C11 | self-check misuse cases, `-Wall -Werror` | all memory safety at the boundary |
| `libcuda.so.1` | NVIDIA driver, `dlopen` at runtime | nothing | device memory, copies, PTX JIT, launches |
| `fixtures/kernels.ptx` | generated from `kernels.cu` by NVRTC 12.8.93 (`compute_75`) | CPU oracles (byte/bit exact), SHA256SUMS | layout kernels' arithmetic |
| NVRTC | NVIDIA, offline only | not needed at runtime | PTX generation |

- Build mode: `rattle link --unproved`. There is no verdict for this package and no `CONTRACTS.lock`
  (`Shed.proposal.toml` says `status = "none"`; it is not an active manifest). Candidate locks need human review; none is proposed here.
- No proof covers GPU code. Kernel results are checked only by the CPU oracles in `check/`, at the tested shapes.
- Concurrency: one mutex serialises the registry; calls on one device are synchronous (`cuCtxSynchronize` before
  returning), so no asynchronous state outlives a call.
- Failure behaviour: without a driver or device every entry point returns `NoDriver` / `NoDevice`; the self-check exits 3.
- Claims kept apart: compiled (GCC 13.3 and 15, `-Wall -Werror`), GPU-tested (the self-check on the devices and
  drivers in the README table), unproved (everything; no proof covers this package).
