// Offline PTX generator: NVRTC (pip cuda-toolkit 13.0.3) -> kernels.ptx.
// Runtime consumers then need only libcuda.so.1 (driver JIT).
#include <nvrtc.h>
#include <stdio.h>
#include <stdlib.h>
#define CK(x) do { nvrtcResult r_ = (x); if (r_ != NVRTC_SUCCESS) { fprintf(stderr, "%s: %s\n", #x, nvrtcGetErrorString(r_)); return 1; } } while (0)
int main(int argc, char** argv) {
  if (argc != 4) { fprintf(stderr, "usage: gen_ptx kernels.cu arch out.ptx\n"); return 2; }
  FILE* f = fopen(argv[1], "rb"); if (!f) { perror(argv[1]); return 1; }
  fseek(f, 0, SEEK_END); long n = ftell(f); rewind(f);
  char* src = malloc(n + 1); if (fread(src, 1, n, f) != (size_t)n) return 1; src[n] = 0; fclose(f);
  int maj, min; CK(nvrtcVersion(&maj, &min)); fprintf(stderr, "nvrtc %d.%d\n", maj, min);
  nvrtcProgram p; CK(nvrtcCreateProgram(&p, src, "kernels.cu", 0, NULL, NULL));
  char arch[64]; snprintf(arch, sizeof arch, "--gpu-architecture=%s", argv[2]);
  const char* opts[] = { arch, "--fmad=false", "-default-device" };
  nvrtcResult r = nvrtcCompileProgram(p, 3, opts);
  size_t ls; nvrtcGetProgramLogSize(p, &ls); if (ls > 1) { char* l = malloc(ls); nvrtcGetProgramLog(p, l); fprintf(stderr, "%s\n", l); }
  CK(r);
  size_t ps; CK(nvrtcGetPTXSize(p, &ps)); char* ptx = malloc(ps); CK(nvrtcGetPTX(p, ptx));
  FILE* o = fopen(argv[3], "wb"); fwrite(ptx, 1, ps - 1, o); fclose(o);
  return 0;
}
