// CPU-only tests for fcos_post.c with hand-derived vectors (no GPU, no model, no torch).
// SPDX-License-Identifier: Apache-2.0 OR MIT
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "fcos_post.h"

static int fails = 0, total = 0;
#define CHECK(c, ...) do { total++; if (!(c)) { fails++; printf("FAIL %s:%d ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); } } while (0)

// Two levels: 2x2 grid (stride 8, anchor 8) and 1x1 grid (stride 16, anchor 16); padded 16x16; 2 classes.
enum { C = 2, A = 5 };
static float cls[A * C], reg[A * 4], ctr[A];
static fcos_levels lv;
static fcos_params pp;
static void reset(void) {
  for (int i = 0; i < A * C; i++) cls[i] = -20.f;
  for (int i = 0; i < A; i++) ctr[i] = 20.f;
  for (int i = 0; i < A * 4; i++) reg[i] = 0.5f;
  memset(&lv, 0, sizeof lv);
  lv.n = 2; lv.h[0] = 2; lv.w[0] = 2; lv.h[1] = 1; lv.w[1] = 1;
  lv.anchor_size[0] = 8; lv.anchor_size[1] = 16; lv.pad_h = 16; lv.pad_w = 16;
  pp.score_thresh = 0.2f; pp.nms_thresh = 0.45f; pp.topk = 1000; pp.max_det = 100; pp.image_h = 16; pp.image_w = 16;
}
static float score_of(float c, float t) { return sqrtf((1.f / (1.f + expf(-c))) * (1.f / (1.f + expf(-t)))); }
static int run(fcos_det* out, int cap) {
  size_t sb = fcos_post_scratch_bytes(&lv, C);
  void* s = malloc(sb);
  int n = fcos_postprocess(cls, reg, ctr, &lv, C, &pp, s, sb, out, cap);
  free(s);
  return n;
}

int main(void) {
  fcos_det d[16];
  reset();
  CHECK(run(d, 16) == 0, "all-negative logits give no detections");

  // One anchor: level 0, gx=1, gy=0 (anchor index 1): centre (8,0), anchor box 8x8.
  reset();
  cls[1 * C + 1] = 2.f; ctr[1] = 2.f;
  reg[4 + 0] = 0.5f; reg[4 + 1] = 0.5f; reg[4 + 2] = 1.f; reg[4 + 3] = 1.f;
  int n = run(d, 16);
  CHECK(n == 1, "one detection, got %d", n);
  CHECK(d[0].label == 1, "label 1");
  CHECK(d[0].x1 == 4.f && d[0].y1 == 0.f && d[0].x2 == 16.f && d[0].y2 == 8.f, "decode+clip: %g %g %g %g", d[0].x1, d[0].y1, d[0].x2, d[0].y2);
  CHECK(fabsf(d[0].score - score_of(2.f, 2.f)) < 1e-7f, "score sqrt(sig*sig)");

  // Threshold is strict (score > thresh).
  pp.score_thresh = d[0].score;
  CHECK(run(d, 16) == 0, "score == thresh is dropped");

  // Level 1 stride derives from pad // grid = 16; anchor 16 at (0,0) -> [-8,-8,8,8]; reg 0.5*16 -> [-8,-8,8,8] -> clipped [0,0,8,8].
  reset();
  cls[4 * C + 0] = 3.f;
  n = run(d, 16);
  CHECK(n == 1 && d[0].x1 == 0.f && d[0].y1 == 0.f && d[0].x2 == 8.f && d[0].y2 == 8.f, "level-1 anchors: %g %g %g %g", d[0].x1, d[0].y1, d[0].x2, d[0].y2);

  // NMS: same box, same class -> one survives (the higher score); different classes -> both (batched NMS).
  reset();
  for (int a = 0; a < 4; a++) { reg[a * 4 + 0] = reg[a * 4 + 1] = reg[a * 4 + 2] = reg[a * 4 + 3] = 4.f; }
  cls[0 * C + 0] = 3.f; cls[3 * C + 0] = 2.f;  // anchors 0 and 3 both cover the whole image after clipping
  n = run(d, 16);
  CHECK(n == 1 && fabsf(d[0].score - score_of(3.f, 20.f)) < 1e-7f, "same-class overlap suppressed, got %d", n);
  cls[3 * C + 0] = -20.f; cls[3 * C + 1] = 2.f;
  n = run(d, 16);
  CHECK(n == 2 && d[0].label == 0 && d[1].label == 1, "different classes not suppressed, got %d", n);

  // Top-k per level.
  reset();
  cls[0 * C + 0] = 1.f; cls[3 * C + 0] = 2.f; pp.topk = 1;
  n = run(d, 16);
  CHECK(n == 1 && fabsf(d[0].score - score_of(2.f, 20.f)) < 1e-7f, "topk=1 keeps the best of the level");

  // max_det and out_cap.
  reset();
  for (int a = 0; a < 4; a++) cls[a * C + 0] = 1.f + a;  // four disjoint small boxes (reg 0.5 -> 8x8 at each centre)
  pp.max_det = 2;
  CHECK(run(d, 16) == 2, "max_det caps");
  pp.max_det = 100;
  CHECK(run(d, 3) == 3, "out_cap caps");

  // Exact ties keep input order (stable).
  reset();
  cls[0 * C + 0] = 1.f; cls[3 * C + 0] = 1.f;
  n = run(d, 16);
  CHECK(n == 2 && d[0].x1 == 0.f && d[1].x1 == 4.f, "ties: earlier anchor first (%g, %g)", d[0].x1, d[1].x1);

  // Invalid arguments and scratch.
  reset();
  char small[8];
  CHECK(fcos_postprocess(cls, reg, ctr, &lv, C, &pp, small, sizeof small, d, 16) == -2, "small scratch -> -2");
  lv.n = 0;
  CHECK(fcos_post_scratch_bytes(&lv, C) == 0, "scratch size of invalid levels is 0");
  CHECK(fcos_postprocess(cls, reg, ctr, &lv, C, &pp, small, sizeof small, d, 16) == -1, "no levels -> -1");
  lv.n = FCOS_MAX_LEVELS + 1;
  CHECK(fcos_postprocess(cls, reg, ctr, &lv, C, &pp, small, sizeof small, d, 16) == -1, "too many levels -> -1");
  reset(); pp.topk = 0;
  void* s = malloc(fcos_post_scratch_bytes(&lv, C));
  CHECK(fcos_postprocess(cls, reg, ctr, &lv, C, &pp, s, fcos_post_scratch_bytes(&lv, C), d, 16) == -1, "topk 0 -> -1");
  free(s);
  CHECK(fcos_postprocess(NULL, reg, ctr, &lv, C, &pp, small, sizeof small, d, 16) == -1, "NULL input -> -1");

  // ---- bounds regressions (GCC 13 -Werror=stringop-overflow at the NMS memset): counts are size_t and bounded
  reset();
  {  // empty input after thresholding: the NMS buffers are never touched; with ASan any write would be reported
    size_t sb = fcos_post_scratch_bytes(&lv, C);
    unsigned char* s2 = malloc(sb);
    memset(s2, 0xAB, sb);
    CHECK(fcos_postprocess(cls, reg, ctr, &lv, C, &pp, s2, sb, d, 16) == 0, "empty after threshold -> 0");
    free(s2);
  }
  reset(); cls[2] = 2.f;
  CHECK(fcos_postprocess(cls, reg, ctr, &lv, C, &pp, NULL, 1 << 20, d, 16) == -1, "NULL scratch -> -1");
  reset(); cls[2] = 2.f;
  CHECK(run(NULL, 0) == 0, "out_cap 0 with NULL out -> 0 (nothing written)");
  CHECK(run(NULL, 1) == -1, "NULL out with out_cap > 0 -> -1");
  CHECK(run(d, -1) == -1, "negative out_cap -> -1");
  pp.max_det = 0; CHECK(run(d, 16) == 0, "max_det 0 -> 0");
  pp.max_det = -1; CHECK(run(d, 16) == -1, "negative max_det -> -1");
  reset(); pp.topk = FCOS_MAX_TOPK + 1; CHECK(run(d, 16) == -1, "topk above FCOS_MAX_TOPK -> -1");
  reset(); lv.h[1] = 0;
  CHECK(fcos_post_scratch_bytes(&lv, C) == 0, "empty level: scratch size 0");
  CHECK(fcos_postprocess(cls, reg, ctr, &lv, C, &pp, small, sizeof small, d, 16) == -1, "empty level -> -1");
  reset(); lv.h[0] = 65536; lv.w[0] = 65536;    // 2^32 anchors: past the int32 candidate index
  CHECK(fcos_post_scratch_bytes(&lv, C) == 0, "anchor count past FCOS_MAX_CANDIDATES: scratch size 0");
  CHECK(fcos_postprocess(cls, reg, ctr, &lv, C, &pp, small, sizeof small, d, 16) == -1, "anchor overflow -> -1, input untouched");
  reset(); lv.h[0] = 46341; lv.w[0] = 46341;    // 2147488281 anchors on one level: just past INT32_MAX
  CHECK(fcos_post_scratch_bytes(&lv, C) == 0, "one level just past INT32_MAX anchors: 0");
  reset(); lv.n = 1; lv.h[0] = 32768; lv.w[0] = 32768;   // 2^30 anchors fit, * 2 classes = 2^31 does not
  CHECK(fcos_post_scratch_bytes(&lv, 1) != 0 && fcos_post_scratch_bytes(&lv, 2) == 0, "anchors * classes past INT32_MAX: 0");

  {  // candidate limit: one 70x70 level (4900 anchors, 1 class) all above threshold, topk = FCOS_MAX_TOPK
    enum { GH = 70, GW = 70, NA = GH * GW };
    float* bc = malloc(NA * sizeof(float)); float* bt = malloc(NA * sizeof(float)); float* br = malloc(NA * 4 * sizeof(float));
    for (int i = 0; i < NA; i++) { bc[i] = (float)(i % 97) / 10.f; bt[i] = 20.f; for (int k = 0; k < 4; k++) br[i * 4 + k] = 0.5f; }
    fcos_levels big = { .n = 1, .h = { GH }, .w = { GW }, .anchor_size = { 8 }, .pad_h = GH * 8, .pad_w = GW * 8 };
    fcos_params bp = { .score_thresh = 0.05f, .nms_thresh = 0.45f, .topk = FCOS_MAX_TOPK, .max_det = 100,
                       .image_h = GH * 8, .image_w = GW * 8 };
    size_t sb = fcos_post_scratch_bytes(&big, 1);
    CHECK(sb == (size_t)NA * 8 + (size_t)FCOS_MAX_TOPK * (24 + 8 + 1), "scratch layout: %zu", sb);
    void* s3 = malloc(sb);
    fcos_det many[100];
    int n = fcos_postprocess(bc, br, bt, &big, 1, &bp, s3, sb, many, 100);
    CHECK(n > 0 && n <= 100, "candidate limit: topk truncates 4900 -> 4096, NMS keeps <= max_det (got %d)", n);
    int sorted = 1;
    for (int i = 1; i < n; i++) sorted &= many[i - 1].score >= many[i].score;
    CHECK(sorted, "candidate limit: output sorted by descending score");
    CHECK(fcos_postprocess(bc, br, bt, &big, 1, &bp, s3, sb - 1, many, 100) == -2, "one byte short at the limit -> -2");
    free(s3); free(bc); free(bt); free(br);
  }

  printf("fcos_post tests: %d/%d passed\n", total - fails, total);
  return fails ? 1 : 0;
}
