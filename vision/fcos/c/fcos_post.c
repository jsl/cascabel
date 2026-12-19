// fcos_post.c: torchvision FCOS (fcos_resnet50_fpn) postprocessing in C, for a single image.
// SPDX-License-Identifier: Apache-2.0 OR MIT
//
// Reproduces torchvision.models.detection.FCOS.postprocess_detections + transform.postprocess at resize scale 1:
//   per level: score = sqrt(sigmoid(cls) * sigmoid(ctr)), keep score > thresh, top-k (descending), decode with
//   BoxLinearCoder(normalize_by_size=True) against anchors [sx - s/2, sy - s/2, sx + s/2, sy + s/2],
//   stride = (image_h // grid_h, image_w // grid_w), clip to the unpadded image; then batched NMS by the coordinate
//   trick (boxes + label * (max + 1)), IoU > nms_thresh suppressed, stable descending score order; keep the first
//   max_det. All arithmetic in float32 in torch's operation order. Ties in score are broken by input order (a stable
//   sort); torch's CUDA topk does not specify tie order, so exact ties may order differently (reported by the harness).
#include "fcos_post.h"

#include <math.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

typedef struct { float s; int32_t i; } cand;

static int cmp_desc(const void* a, const void* b) {
  const cand *x = a, *y = b;
  if (x->s > y->s) return -1;
  if (x->s < y->s) return 1;
  return (x->i > y->i) - (x->i < y->i);  // stable: earlier index first
}

static float sigmoidf_(float x) { return 1.0f / (1.0f + expf(-x)); }

// Every count below is a size_t with an explicit upper bound, so the compiler (and a reader) can see that no buffer
// size is negative or wraps: anchors * classes must fit an int32 candidate index (FCOS_MAX_CANDIDATES), and the
// candidates kept for NMS are at most levels * FCOS_MAX_TOPK.
static size_t anchors_times_classes(const fcos_levels* lv, int num_classes) {
  if (!lv || lv->n < 1 || lv->n > FCOS_MAX_LEVELS || num_classes < 1) return 0;
  size_t a = 0;
  for (int l = 0; l < lv->n; l++) {
    if (lv->h[l] < 1 || lv->w[l] < 1) return 0;
    size_t na = (size_t)lv->h[l] * (size_t)lv->w[l];
    if (na > FCOS_MAX_CANDIDATES || a > FCOS_MAX_CANDIDATES - na) return 0;
    a += na;
  }
  if (a > FCOS_MAX_CANDIDATES / (size_t)num_classes) return 0;
  return a * (size_t)num_classes;
}

size_t fcos_post_scratch_bytes(const fcos_levels* lv, int num_classes) {
  size_t ac = anchors_times_classes(lv, num_classes);
  if (!ac) return 0;
  size_t keep_cap = (size_t)lv->n * FCOS_MAX_TOPK;
  size_t keep_bytes = keep_cap * (sizeof(fcos_det) + sizeof(cand) + 1);   // <= 8 * 4096 * 33: no overflow
  if (ac > (SIZE_MAX - keep_bytes) / sizeof(cand)) return 0;             // only reachable with a 32-bit size_t
  return ac * sizeof(cand) + keep_bytes;
}

int fcos_postprocess(const float* cls, const float* reg, const float* ctr, const fcos_levels* lv, int num_classes,
                     const fcos_params* p, void* scratch, size_t scratch_bytes, fcos_det* out, int out_cap) {
  if (!cls || !reg || !ctr || !lv || !p || !scratch || num_classes < 1 || lv->n < 1 || lv->n > FCOS_MAX_LEVELS) return -1;
  if (p->topk < 1 || p->topk > FCOS_MAX_TOPK || p->image_h < 1 || p->image_w < 1 || p->max_det < 0) return -1;
  if (out_cap < 0 || (out_cap > 0 && !out)) return -1;
  size_t need = fcos_post_scratch_bytes(lv, num_classes);  // 0: a level is empty or the sizes overflow the limits
  if (!need) return -1;
  if (scratch_bytes < need) return -2;
  const size_t total_ac = anchors_times_classes(lv, num_classes);
  const size_t keep_cap = (size_t)lv->n * FCOS_MAX_TOPK;
  const size_t topk = (size_t)p->topk;
  cand* c = scratch;
  fcos_det* all = (fcos_det*)(c + total_ac);
  cand* order = (cand*)(all + keep_cap);
  unsigned char* removed = (unsigned char*)(order + keep_cap);
  size_t n_all = 0;
  size_t base = 0;
  for (int l = 0; l < lv->n; l++) {
    int gh = lv->h[l], gw = lv->w[l];
    int stride_h = lv->pad_h / gh, stride_w = lv->pad_w / gw;   // AnchorGenerator: image_size // grid_size
    float half = roundf(lv->anchor_size[l] / 2.0f);             // base anchors: round([-s, -s, s, s] / 2)
    size_t na = (size_t)gh * (size_t)gw;
    size_t nk = 0;                                              // <= na * num_classes <= total_ac
    for (size_t a = 0; a < na; a++) {
      float sc = sigmoidf_(ctr[base + a]);
      for (int k = 0; k < num_classes; k++) {
        float s = sqrtf(sigmoidf_(cls[(base + a) * (size_t)num_classes + (size_t)k]) * sc);
        if (s > p->score_thresh) { c[nk].s = s; c[nk].i = (int32_t)(a * (size_t)num_classes + (size_t)k); nk++; }
      }
    }
    qsort(c, nk, sizeof(cand), cmp_desc);
    if (nk > topk) nk = topk;                                   // per level <= FCOS_MAX_TOPK, so n_all <= keep_cap
    for (size_t j = 0; j < nk; j++) {
      int32_t ai = c[j].i / num_classes, lab = c[j].i % num_classes;
      int gy = ai / gw, gx = ai % gw;
      float sx = (float)(gx * stride_w), sy = (float)(gy * stride_h);
      float a0 = sx - half, a1 = sy - half, a2 = sx + half, a3 = sy + half;
      float cx = 0.5f * (a0 + a2), cy = 0.5f * (a1 + a3);
      float bw = a2 - a0, bh = a3 - a1;
      const float* r = reg + (base + (size_t)ai) * 4;
      float x1 = cx - r[0] * bw, y1 = cy - r[1] * bh, x2 = cx + r[2] * bw, y2 = cy + r[3] * bh;
      // clip_boxes_to_image: clamp(min=0, max=width/height)
      x1 = fminf(fmaxf(x1, 0.f), (float)p->image_w); x2 = fminf(fmaxf(x2, 0.f), (float)p->image_w);
      y1 = fminf(fmaxf(y1, 0.f), (float)p->image_h); y2 = fminf(fmaxf(y2, 0.f), (float)p->image_h);
      fcos_det* d = &all[n_all++];
      d->x1 = x1; d->y1 = y1; d->x2 = x2; d->y2 = y2; d->score = c[j].s; d->label = lab;
    }
    base += na;
  }
  if (n_all == 0 || out_cap == 0 || p->max_det == 0) return 0;
  // batched_nms, coordinate trick
  float mx = all[0].x1;
  for (size_t i = 0; i < n_all; i++) {
    mx = fmaxf(mx, fmaxf(fmaxf(all[i].x1, all[i].y1), fmaxf(all[i].x2, all[i].y2)));
  }
  float off_unit = mx + 1.0f;
  for (size_t i = 0; i < n_all; i++) { order[i].s = all[i].score; order[i].i = (int32_t)i; }  // n_all <= keep_cap
  qsort(order, n_all, sizeof(cand), cmp_desc);
  memset(removed, 0, n_all);
  int kept = 0;
  for (size_t oi = 0; oi < n_all && kept < out_cap && kept < p->max_det; oi++) {
    int32_t i = order[oi].i;
    if (removed[oi]) continue;
    out[kept++] = all[i];
    float oa = (float)all[i].label * off_unit;
    float ax1 = all[i].x1 + oa, ay1 = all[i].y1 + oa, ax2 = all[i].x2 + oa, ay2 = all[i].y2 + oa;
    float area_a = (ax2 - ax1) * (ay2 - ay1);
    for (size_t oj = oi + 1; oj < n_all; oj++) {
      if (removed[oj]) continue;
      int32_t j = order[oj].i;
      float ob = (float)all[j].label * off_unit;
      float bx1 = all[j].x1 + ob, by1 = all[j].y1 + ob, bx2 = all[j].x2 + ob, by2 = all[j].y2 + ob;
      float w = fmaxf(fminf(ax2, bx2) - fmaxf(ax1, bx1), 0.f);
      float h = fmaxf(fminf(ay2, by2) - fmaxf(ay1, by1), 0.f);
      float inter = w * h;
      float area_b = (bx2 - bx1) * (by2 - by1);
      if (inter / (area_a + area_b - inter) > p->nms_thresh) removed[oj] = 1;
    }
  }
  return kept;
}
