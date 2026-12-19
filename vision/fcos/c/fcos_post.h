// SPDX-License-Identifier: Apache-2.0 OR MIT
#pragma once
#include <stddef.h>
#include <stdint.h>

#define FCOS_MAX_LEVELS 8
#define FCOS_MAX_TOPK 4096

typedef struct {
  int n;                              // number of FPN levels
  int h[FCOS_MAX_LEVELS], w[FCOS_MAX_LEVELS];
  float anchor_size[FCOS_MAX_LEVELS]; // torchvision default: 8, 16, 32, 64, 128
  int pad_h, pad_w;                   // padded batch size (anchor strides derive from it)
} fcos_levels;

typedef struct {
  float score_thresh;  // keep score > thresh
  float nms_thresh;    // suppress IoU > thresh
  int topk;            // per-level candidates (torchvision 1000)
  int max_det;         // detections per image (torchvision default 100)
  int image_h, image_w;// unpadded image size: clip bounds
} fcos_params;

typedef struct { float x1, y1, x2, y2, score; int32_t label; } fcos_det;

size_t fcos_post_scratch_bytes(const fcos_levels* lv, int num_classes);
// cls [A, C], reg [A, 4], ctr [A] for all levels concatenated. Returns #detections (<= out_cap, <= max_det),
// sorted by descending score, or < 0 on invalid arguments (-1) / scratch too small (-2).
int fcos_postprocess(const float* cls, const float* reg, const float* ctr, const fcos_levels* lv, int num_classes,
                     const fcos_params* p, void* scratch, size_t scratch_bytes, fcos_det* out, int out_cap);
