// SPDX-License-Identifier: Apache-2.0 OR MIT
#pragma once
#include <stddef.h>
#include <stdint.h>
#define FDE_E_ARG -1
#define FDE_E_SIZE -2
#define FDE_E_HANDLE -3
#define FDE_E_LIMIT -4
#define FDE_E_CUDA -5
#define FDE_E_RUNTIME -6
#define FDE_MAX_ENGINES 4
#define FDE_NSTAGES 5  // host copy to pinned, h2d+preprocess, ort run (incl. output d2h), postprocess, total
int fde_open(const uint8_t* model_path, size_t model_len, const uint8_t* ptx, size_t ptx_len, int32_t max_w, int32_t max_h,
             int32_t gpu_mem_mb, uint64_t* out);
int fde_close(uint64_t id);
int fde_detect(uint64_t id, const uint8_t* frame, size_t frame_len, int32_t w, int32_t h, int32_t stride,
               float score_thresh, float* out, size_t out_len, int32_t* out_labels, size_t labels_len);
int fde_last_timing(uint64_t id, double* ms, size_t n);
size_t fde_last_error(uint8_t* out, size_t len);
