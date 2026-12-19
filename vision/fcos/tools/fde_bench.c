// fde_bench: run the native engine over a raw frame file; write detections and per-call timings.
// Usage: fde_bench MODEL.onnx KERNELS.ptx FRAMES.u8 W H THRESH OUT.bin [REPEAT]
// OUT.bin: per frame: int32 n, then n * (float x1,y1,x2,y2,score, int32 label). Timing JSON lines on stdout.
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "fcos_engine.h"
static uint8_t* slurp(const char* p, size_t* n, int nul) {
  FILE* f = fopen(p, "rb"); if (!f) { perror(p); exit(2); }
  fseek(f, 0, SEEK_END); *n = ftell(f); rewind(f);
  uint8_t* b = malloc(*n + 1); if (fread(b, 1, *n, f) != *n) exit(2); fclose(f);
  if (nul) b[(*n)++] = 0;
  return b;
}
int main(int argc, char** argv) {
  if (argc < 8) { fprintf(stderr, "usage\n"); return 2; }
  int W = atoi(argv[4]), H = atoi(argv[5]), rep = argc > 8 ? atoi(argv[8]) : 1;
  float th = strtof(argv[6], NULL);
  size_t pn; uint8_t* ptx = slurp(argv[2], &pn, 1);
  size_t mn = strlen(argv[1]) + 1;
  uint64_t id;
  int rc = fde_open((const uint8_t*)argv[1], mn, ptx, pn, W, H, 4096, &id);
  if (rc) { uint8_t e[512]; size_t k = fde_last_error(e, sizeof e); fprintf(stderr, "open %d: %.*s\n", rc, (int)k, e); return 1; }
  FILE* ff = fopen(argv[3], "rb"); if (!ff) { perror(argv[3]); return 2; }
  FILE* fo = fopen(argv[7], "wb");
  size_t fb = (size_t)W * H * 3; uint8_t* fr = malloc(fb);
  float out[500]; int32_t lab[100]; double ms[FDE_NSTAGES];
  for (int i = 0; fread(fr, 1, fb, ff) == fb; i++) {
    for (int r = 0; r < rep; r++) {
      int n = fde_detect(id, fr, fb, W, H, W * 3, th, out, 500, lab, 100);
      if (n < 0) { uint8_t e[512]; size_t k = fde_last_error(e, sizeof e); fprintf(stderr, "frame %d: %d %.*s\n", i, n, (int)k, e); return 1; }
      fde_last_timing(id, ms, FDE_NSTAGES);
      printf("{\"i\":%d,\"r\":%d,\"n\":%d,\"copy\":%.4f,\"pre\":%.4f,\"ort\":%.4f,\"post\":%.4f,\"total\":%.4f}\n", i, r, n, ms[0], ms[1], ms[2], ms[3], ms[4]);
      if (r == 0) {
        fwrite(&n, 4, 1, fo);
        for (int j = 0; j < n; j++) { fwrite(&out[j * 5], 4, 5, fo); fwrite(&lab[j], 4, 1, fo); }
      }
    }
  }
  fclose(fo); fde_close(id);
  return 0;
}
