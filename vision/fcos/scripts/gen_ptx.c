// gen_ptx: offline PTX generator for kernels/preprocess.ptx. Loads NVRTC at run time (no CUDA headers or toolkit
// needed to build this file); consumers of the PTX need only the driver (libcuda.so.1), which JIT-compiles it.
// SPDX-License-Identifier: Apache-2.0 OR MIT
//
// Usage: gen_ptx LIBNVRTC kernels.cu ARCH out.ptx     e.g. gen_ptx libnvrtc.so.12 kernels/preprocess.cu compute_75 kernels/preprocess.ptx
// The fixture is built with NVRTC 12.8.93 (PyPI nvidia-cuda-nvrtc-cu12==12.8.93), ARCH compute_75, which gives
// `.version 8.7` / `.target sm_75`: loadable by drivers that support CUDA 12.8 or newer, on compute capability >= 7.5.
#include <dlfcn.h>
#include <stdio.h>
#include <stdlib.h>

typedef int nvrtcResult;
typedef struct _nvrtcProgram* nvrtcProgram;

int main(int argc, char** argv) {
  if (argc != 5) { fprintf(stderr, "usage: gen_ptx LIBNVRTC kernels.cu ARCH out.ptx\n"); return 2; }
  void* h = dlopen(argv[1], RTLD_NOW | RTLD_LOCAL);
  if (!h) { fprintf(stderr, "dlopen %s: %s\n", argv[1], dlerror()); return 1; }
  nvrtcResult (*version)(int*, int*) = (nvrtcResult (*)(int*, int*))dlsym(h, "nvrtcVersion");
  nvrtcResult (*create)(nvrtcProgram*, const char*, const char*, int, const char* const*, const char* const*) =
      (nvrtcResult (*)(nvrtcProgram*, const char*, const char*, int, const char* const*, const char* const*))dlsym(h, "nvrtcCreateProgram");
  nvrtcResult (*compile)(nvrtcProgram, int, const char* const*) =
      (nvrtcResult (*)(nvrtcProgram, int, const char* const*))dlsym(h, "nvrtcCompileProgram");
  nvrtcResult (*log_size)(nvrtcProgram, size_t*) = (nvrtcResult (*)(nvrtcProgram, size_t*))dlsym(h, "nvrtcGetProgramLogSize");
  nvrtcResult (*get_log)(nvrtcProgram, char*) = (nvrtcResult (*)(nvrtcProgram, char*))dlsym(h, "nvrtcGetProgramLog");
  nvrtcResult (*ptx_size)(nvrtcProgram, size_t*) = (nvrtcResult (*)(nvrtcProgram, size_t*))dlsym(h, "nvrtcGetPTXSize");
  nvrtcResult (*get_ptx)(nvrtcProgram, char*) = (nvrtcResult (*)(nvrtcProgram, char*))dlsym(h, "nvrtcGetPTX");
  if (!version || !create || !compile || !log_size || !get_log || !ptx_size || !get_ptx) {
    fprintf(stderr, "%s: missing NVRTC symbols\n", argv[1]);
    return 1;
  }
  FILE* f = fopen(argv[2], "rb");
  if (!f) { perror(argv[2]); return 1; }
  if (fseek(f, 0, SEEK_END) != 0) { fclose(f); return 1; }
  long n = ftell(f);
  if (n < 0 || n > (1L << 24)) { fprintf(stderr, "%s: bad size\n", argv[2]); fclose(f); return 1; }
  rewind(f);
  char* src = malloc((size_t)n + 1);
  if (!src || fread(src, 1, (size_t)n, f) != (size_t)n) { fprintf(stderr, "%s: read failed\n", argv[2]); fclose(f); return 1; }
  src[n] = 0;
  fclose(f);
  int maj = 0, min = 0;
  if (version(&maj, &min)) return 1;
  fprintf(stderr, "nvrtc %d.%d\n", maj, min);
  nvrtcProgram p;
  if (create(&p, src, "kernels.cu", 0, NULL, NULL)) { fprintf(stderr, "nvrtcCreateProgram failed\n"); return 1; }
  char arch[64];
  snprintf(arch, sizeof arch, "--gpu-architecture=%s", argv[3]);
  // --fmad=false: no fused multiply-add, so the kernels round like the CPU oracle in check/ (bit-exact).
  const char* opts[] = { arch, "--fmad=false", "-default-device" };
  nvrtcResult r = compile(p, 3, opts);
  size_t ls = 0;
  if (!log_size(p, &ls) && ls > 1) {
    char* l = malloc(ls);
    if (l && !get_log(p, l)) fprintf(stderr, "%s\n", l);
    free(l);
  }
  if (r) { fprintf(stderr, "nvrtcCompileProgram failed: %d\n", r); return 1; }
  size_t ps = 0;
  if (ptx_size(p, &ps) || ps < 1) return 1;
  char* ptx = malloc(ps);
  if (!ptx || get_ptx(p, ptx)) return 1;
  FILE* o = fopen(argv[4], "wb");
  if (!o || fwrite(ptx, 1, ps - 1, o) != ps - 1 || fclose(o) != 0) { perror(argv[4]); return 1; }
  return 0;
}
