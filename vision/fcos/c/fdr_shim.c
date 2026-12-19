// SPDX-License-Identifier: Apache-2.0 OR MIT
// Float-free ABI over fcos_engine for Rattle (fcos_native crate): engines are u64 handle ids validated by the engine,
// host memory crosses only as (pointer, length) slices, f32 values cross as their IEEE-754 bits, timings as ns.
#include <string.h>
#include "fcos_engine.h"

int fdr_open(const uint8_t* path, size_t path_len, const uint8_t* ptx, size_t ptx_len, int32_t max_w, int32_t max_h,
             int32_t gpu_mem_mb, uint64_t* out) {
  *out = 0;
  if (path_len == 0 || path[path_len - 1] != 0) return FDE_E_ARG;
  return fde_open(path, path_len, ptx, ptx_len, max_w, max_h, gpu_mem_mb, out);
}

int fdr_close(uint64_t id) { return fde_close(id); }

// Returns the detection count (>= 0) or an FDE_E_* code. out_bits: 5 words per detection (x1,y1,x2,y2,score bits).
int fdr_detect(uint64_t id, const uint8_t* frame, size_t frame_len, int32_t w, int32_t h, int32_t stride,
               uint32_t thresh_bits, uint32_t* out_bits, size_t out_len, int32_t* labels, size_t labels_len) {
  float th;
  memcpy(&th, &thresh_bits, 4);
  if (out_len / 5 < labels_len) labels_len = out_len / 5;
  if (labels_len > 1000) labels_len = 1000;
  float tmp[5000];  // no type punning across the engine boundary
  int n = fde_detect(id, frame, frame_len, w, h, stride, th, tmp, labels_len * 5, labels, labels_len);
  if (n > 0) memcpy(out_bits, tmp, (size_t)n * 5 * sizeof(float));
  return n;
}

// Per-stage timings of the last detect, as integer nanoseconds (FDE_NSTAGES values).
int fdr_last_timing_ns(uint64_t id, uint64_t* out, size_t n) {
  double ms[FDE_NSTAGES];
  if (n < FDE_NSTAGES) return FDE_E_SIZE;
  int rc = fde_last_timing(id, ms, FDE_NSTAGES);
  if (rc) return rc;
  for (int i = 0; i < FDE_NSTAGES; i++) out[i] = ms[i] > 0 ? (uint64_t)(ms[i] * 1e6 + 0.5) : 0;
  return 0;
}

size_t fdr_last_error(uint8_t* out, size_t len) { return fde_last_error(out, len); }
