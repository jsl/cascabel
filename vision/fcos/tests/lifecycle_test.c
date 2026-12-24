// CPU-only conformance test for the retained-state lifecycle of fcos_native's engine (c/fcos_engine.c, c/fdr_shim.c,
// c/fcos_post.c, all unmodified) linked against the test double tests/fake/fake_gpu.c instead of ONNX Runtime and
// libcuda. No GPU, driver or ONNX Runtime is touched.
// SPDX-License-Identifier: Apache-2.0 OR MIT
//
// Usage: lifecycle_test SCRATCH_DIR KERNELS.ptx [--threads]
//   Writes SCRATCH_DIR/{model.fake, frames-200x120-n6.u8, c_retained.bin, c_fresh.bin} for the Rattle driver.
//   Prints one line per failed check, then a JSON summary. Exit 0 = all checks passed.
//
// What "retained state" means here: the engine registry (4 slots, ids from a counter, never reused), each engine's
// device/pinned buffers, ORT session, postprocess scratch (grown on demand) and last timings, and the process-wide
// last error. The test checks that this state is created and released exactly (resource accounting in the fake),
// that failures at every checked call in open and detect leave no residue and do not poison a live engine, and that a
// retained engine gives byte-identical detections to a fresh engine per call, across sizes, orders and threads.
#include <math.h>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#if defined(__GLIBC__)
#include <malloc.h>
#endif

#include "fake_gpu.h"
#include "fcos_engine.h"

#if defined(__SANITIZE_ADDRESS__) || defined(__SANITIZE_THREAD__)
#define SANITIZED 1
#else
#define SANITIZED 0
#endif

// c/fdr_shim.c has no header (Rattle declares it in src/ffi.rt).
int fdr_open(const uint8_t*, size_t, const uint8_t*, size_t, int32_t, int32_t, int32_t, uint64_t*);
int fdr_close(uint64_t);
int fdr_detect(uint64_t, const uint8_t*, size_t, int32_t, int32_t, int32_t, uint32_t, uint32_t*, size_t, int32_t*, size_t);
int fdr_last_timing_ns(uint64_t, uint64_t*, size_t);
size_t fdr_last_error(uint8_t*, size_t);

static int fails, total;
static const char findings[] = "";  // engine defects recorded but not asserted: none since the status and stride fixes
#define CHECK(c, ...) do { total++; if (!(c)) { fails++; printf("FAIL %s:%d ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); } } while (0)

static uint8_t* ptx;
static size_t ptx_len;
static char model[1024], model_bad[1024];
static const char* dir;
#define MAXW 640
#define MAXH 360
static const float TH = 0.25f;

typedef struct { int w, h, stride; uint8_t* px; size_t len; } frame;
enum { NF = 6 };
static frame F[NF];  // sizes chosen to exercise padding, odd strides and scratch growth/shrink

static uint64_t sm(uint64_t* s) {
  uint64_t z = (*s += 0x9e3779b97f4a7c15ull);
  z = (z ^ (z >> 30)) * 0xbf58476d1ce4e5b9ull;
  z = (z ^ (z >> 27)) * 0x94d049bb133111ebull;
  return z ^ (z >> 31);
}
static void make_frame(frame* f, int w, int h, int stride, uint64_t seed) {
  f->w = w; f->h = h; f->stride = stride;
  f->len = (size_t)stride * (h - 1) + (size_t)w * 3;
  f->px = malloc(f->len);
  uint64_t s = seed;
  memset(f->px, 0x5a, f->len);  // bytes in the stride gap must not matter
  for (int y = 0; y < h; y++)
    for (int x = 0; x < w; x++)
      for (int c = 0; c < 3; c++)
        f->px[(size_t)y * stride + x * 3 + c] = (uint8_t)((x * (c + 1) + y * (3 - c)) / 3 + (sm(&s) & 15));
  for (int r = 0; r < 4; r++) {  // a few flat rectangles so cell means differ strongly
    int x0 = (int)(sm(&s) % (uint64_t)w), y0 = (int)(sm(&s) % (uint64_t)h), rw = 8 + (int)(sm(&s) % 48), rh = 8 + (int)(sm(&s) % 48);
    uint8_t v[3] = { (uint8_t)sm(&s), (uint8_t)sm(&s), (uint8_t)sm(&s) };
    for (int y = y0; y < h && y < y0 + rh; y++)
      for (int x = x0; x < w && x < x0 + rw; x++) memcpy(&f->px[(size_t)y * stride + x * 3], v, 3);
  }
}

// Serialised result in fde_bench's format: i32 n, n x (5 f32, i32 label).
typedef struct { int rc; size_t n; uint8_t b[4 + 100 * 24]; } result;
static void det(uint64_t id, const frame* f, result* r) {
  float out[500];
  int32_t lab[100];
  r->rc = fde_detect(id, f->px, f->len, f->w, f->h, f->stride, TH, out, 500, lab, 100);
  r->n = 0;
  if (r->rc < 0) return;
  memcpy(r->b, &r->rc, 4);
  for (int j = 0; j < r->rc; j++) { memcpy(r->b + 4 + j * 24, &out[j * 5], 20); memcpy(r->b + 4 + j * 24 + 20, &lab[j], 4); }
  r->n = 4 + (size_t)r->rc * 24;
}
static int same(const result* a, const result* b) { return a->rc == b->rc && a->n == b->n && !memcmp(a->b, b->b, a->n); }
static int open_eng(int mw, int mh, const char* m, uint64_t* id) {
  return fde_open((const uint8_t*)m, strlen(m) + 1, ptx, ptx_len, mw, mh, 1024, id);
}
static result REF[NF];
static void reference(void) {  // a fresh engine per frame: open, one detect, close
  for (int i = 0; i < NF; i++) {
    uint64_t id = 0;
    CHECK(open_eng(MAXW, MAXH, model, &id) == 0, "reference open %d", i);
    det(id, &F[i], &REF[i]);
    CHECK(REF[i].rc >= 0, "reference detect %d: %d", i, REF[i].rc);
    CHECK(fde_close(id) == 0, "reference close");
  }
  int any = 0;
  for (int i = 0; i < NF; i++) any += REF[i].rc > 0;
  CHECK(any == NF, "every synthetic frame yields detections (%d/%d)", any, NF);
}
static void errtext(char* buf, size_t n) {
  size_t k = fde_last_error((uint8_t*)buf, n - 1);
  buf[k] = 0;
}

static void t_initial(void) {
  CHECK(fk_live_total() == 0, "no resources before the first open");
  float out[5];
  int32_t lab[1];
  double ms[FDE_NSTAGES];
  uint8_t px[30] = { 0 };
  CHECK(fde_detect(0, px, 30, 10, 1, 30, TH, out, 5, lab, 1) == FDE_E_HANDLE, "zero id");
  CHECK(fde_detect(1, px, 30, 10, 1, 30, TH, out, 5, lab, 1) == FDE_E_HANDLE, "id 1 before any open");
  CHECK(fde_close(0) == FDE_E_HANDLE && fde_close(1) == FDE_E_HANDLE, "close before any open");
  CHECK(fde_last_timing(1, ms, FDE_NSTAGES) == FDE_E_HANDLE, "timing before any open");
  CHECK(fk_calls("cuInit") == 0, "no driver call before an open");
}

static void t_open_args(void) {
  const char bad_nul[] = "a\0b";
  uint8_t ptx_mid[] = "x\0y";
  struct { const uint8_t* m; size_t ml; const uint8_t* p; size_t pl; int w, h, mb; const char* what; } c[] = {
    { (const uint8_t*)model, 0, ptx, ptx_len, 64, 64, 256, "empty model path" },
    { (const uint8_t*)model, strlen(model), ptx, ptx_len, 64, 64, 256, "model path without NUL" },
    { (const uint8_t*)bad_nul, 4, ptx, ptx_len, 64, 64, 256, "NUL inside model path" },
    { (const uint8_t*)model, strlen(model) + 1, ptx, 1, 64, 64, 256, "PTX shorter than 2" },
    { (const uint8_t*)model, strlen(model) + 1, ptx, ptx_len - 1, 64, 64, 256, "PTX without NUL" },
    { (const uint8_t*)model, strlen(model) + 1, ptx_mid, sizeof ptx_mid, 64, 64, 256, "NUL inside PTX" },
    { (const uint8_t*)model, strlen(model) + 1, ptx, ptx_len, 31, 64, 256, "max_w < 32" },
    { (const uint8_t*)model, strlen(model) + 1, ptx, ptx_len, 64, 8193, 256, "max_h > 8192" },
    { (const uint8_t*)model, strlen(model) + 1, ptx, ptx_len, 64, 64, 255, "gpu_mem_mb < 256" },
  };
  long before = fk_calls("cuInit");
  for (size_t i = 0; i < sizeof c / sizeof c[0]; i++) {
    uint64_t id = 777;
    CHECK(fde_open(c[i].m, c[i].ml, c[i].p, c[i].pl, c[i].w, c[i].h, c[i].mb, &id) == FDE_E_ARG && id == 0, "%s refused, out zeroed", c[i].what);
  }
  CHECK(fk_calls("cuInit") == before && fk_live_total() == 0, "argument refusals reach no driver or runtime call");
  uint64_t id = 777;
  CHECK(fdr_open((const uint8_t*)model, strlen(model), ptx, ptx_len, 64, 64, 256, &id) == FDE_E_ARG && id == 0, "shim: path without NUL");
}

static void t_open_config(void) {
  uint64_t id = 0;
  CHECK(open_eng(MAXW, MAXH, model, &id) == 0 && id, "open");
  const char* tf = fk_cuda_option("use_tf32");
  const char* lim = fk_cuda_option("gpu_mem_limit");
  const char* algo = fk_cuda_option("cudnn_conv_algo_search");
  CHECK(tf && !strcmp(tf, "1"), "TF32 default is 1 (got %s)", tf ? tf : "none");
  CHECK(lim && !strcmp(lim, "1073741824"), "gpu_mem_limit = 1024 MiB in bytes (got %s)", lim ? lim : "none");
  CHECK(algo && !strcmp(algo, "HEURISTIC"), "conv algo default HEURISTIC");
  CHECK(fde_close(id) == 0, "close");
  setenv("FDE_TF32", "0", 1);
  setenv("FDE_CONV_ALGO", "EXHAUSTIVE", 1);
  CHECK(open_eng(MAXW, MAXH, model, &id) == 0, "open with FDE_TF32=0");
  tf = fk_cuda_option("use_tf32");
  algo = fk_cuda_option("cudnn_conv_algo_search");
  CHECK(tf && !strcmp(tf, "0") && algo && !strcmp(algo, "EXHAUSTIVE"), "precision and algorithm knobs reach the EP options");
  result r;
  det(id, &F[0], &r);
  CHECK(same(&r, &REF[0]), "the fake head ignores precision knobs: output unchanged");
  CHECK(fde_close(id) == 0, "close");
  unsetenv("FDE_TF32");
  unsetenv("FDE_CONV_ALGO");
  CHECK(fk_live_total() == 0, "close releases everything (live %ld)", fk_live_total());
}

static uint64_t last_id;
static void t_ids_and_slots(void) {
  uint64_t prev = 0, ids[FDE_MAX_ENGINES], id;
  for (int i = 0; i < 10; i++) {
    CHECK(open_eng(64, 64, model, &id) == 0 && id > prev, "ids strictly increase (%llu after %llu)", (unsigned long long)id, (unsigned long long)prev);
    prev = id;
    CHECK(fde_close(id) == 0, "close");
    CHECK(fde_close(id) == FDE_E_HANDLE, "double close refused");
  }
  for (int i = 0; i < FDE_MAX_ENGINES; i++) {
    CHECK(open_eng(64, 64, model, &ids[i]) == 0 && ids[i] > prev, "fill slot %d", i);
    prev = ids[i];
  }
  long live = fk_live_total();
  id = 777;
  CHECK(open_eng(64, 64, model, &id) == FDE_E_LIMIT && id == 0, "fifth engine refused with LIMIT");
  CHECK(fk_live_total() == live, "a refused open allocates nothing");
  CHECK(fde_close(ids[1]) == 0, "free one slot");
  CHECK(open_eng(64, 64, model, &id) == 0 && id > prev, "reopen takes a fresh id, never a closed one");
  prev = id;
  ids[1] = id;
  for (int i = 0; i < FDE_MAX_ENGINES; i++) CHECK(fde_close(ids[i]) == 0, "close %d", i);
  CHECK(fk_live_total() == 0, "all slots closed, no residue (live %ld)", fk_live_total());
  last_id = prev;
}

static int open_points;
static void t_open_faults(void) {
  char names[1024] = "";
  for (long k = 1; k < 100; k++) {
    uint64_t id = 777;
    fk_arm_seq(k);
    int rc = open_eng(MAXW, MAXH, model, &id);
    const char* f = fk_fired();
    fk_arm_seq(0);
    if (!f) {
      CHECK(rc == 0, "open succeeds once no fault fires (k=%ld rc=%d)", k, rc);
      CHECK(id == last_id + 1, "failed opens consume no ids (got %llu, want %llu)", (unsigned long long)id, (unsigned long long)last_id + 1);
      last_id = id;
      CHECK(fde_close(id) == 0, "close");
      break;
    }
    open_points++;
    snprintf(names + strlen(names), sizeof names - strlen(names), "%s%s", open_points > 1 ? "," : "", f);
    char e[512];
    errtext(e, sizeof e);
    int cuda = !strncmp(f, "cu", 2);
    CHECK(rc == (cuda ? FDE_E_CUDA : FDE_E_RUNTIME), "open failure at %s maps to %s (got %d)", f, cuda ? "CUDA" : "RUNTIME", rc);
    CHECK(id == 0, "open failure at %s zeroes out", f);
    CHECK(cuda ? !strncmp(e, "cuda ", 5) : strstr(e, f) != NULL, "open failure at %s: last error names it (\"%s\")", f, e);
    CHECK(fk_live_total() == 0, "open failure at %s leaves no resources (live %ld)", f, fk_live_total());
  }
  printf("open failure points (%d): %s\n", open_points, names);
  CHECK(open_points == 19, "every status-returning step of open was injected (%d points, want 19)", open_points);
  uint64_t ids[FDE_MAX_ENGINES];
  for (int i = 0; i < FDE_MAX_ENGINES; i++) CHECK(open_eng(64, 64, model, &ids[i]) == 0, "all 4 slots still free after failed opens (%d)", i);
  for (int i = 0; i < FDE_MAX_ENGINES; i++) fde_close(ids[i]);
  last_id = ids[FDE_MAX_ENGINES - 1];
  // Load-time failures that are not injected: a missing model, a PTX without the kernel.
  uint64_t id;
  CHECK(open_eng(64, 64, "/nonexistent/model.onnx", &id) == FDE_E_RUNTIME, "missing model refused");
  char e[512];
  errtext(e, sizeof e);
  CHECK(strstr(e, "/nonexistent/model.onnx") != NULL, "error names the model path (\"%s\")", e);
  const char other[] = ".version 8.7\n.target sm_75\n.visible .entry other_kernel(\n)\n{ret;}\n";
  CHECK(fde_open((const uint8_t*)model, strlen(model) + 1, (const uint8_t*)other, sizeof other, 64, 64, 256, &id) == FDE_E_CUDA, "PTX without the kernel refused");
  errtext(e, sizeof e);
  CHECK(!strncmp(e, "cuda kernel", 11), "error names the missing kernel lookup (\"%s\")", e);
  CHECK(fk_live_total() == 0, "load-time refusals leave no resources");
}

static void t_retained(void) {
  uint64_t a, b, exact;
  CHECK(open_eng(MAXW, MAXH, model, &a) == 0 && open_eng(MAXW, MAXH, model, &b) == 0, "open two engines");
  static const int order[3][NF] = { { 0, 1, 2, 3, 4, 5 }, { 5, 4, 3, 2, 1, 0 }, { 2, 5, 0, 3, 1, 4 } };
  int mism = 0, calls = 0;
  result r;
  for (int round = 0; round < 3; round++)
    for (int j = 0; j < NF; j++) {
      int i = order[round][j];
      det(a, &F[i], &r); mism += !same(&r, &REF[i]); calls++;
      det(b, &F[NF - 1 - i], &r); mism += !same(&r, &REF[NF - 1 - i]); calls++;  // interleaved second engine
    }
  CHECK(mism == 0, "retained engines == fresh engine per call across sizes and orders (%d/%d differ)", mism, calls);
  // Capacity is not semantics: an engine opened at exactly the frame size gives the same bytes.
  CHECK(open_eng(F[1].w, F[1].h, model, &exact) == 0, "open at exact size");
  det(exact, &F[1], &r);
  CHECK(same(&r, &REF[1]), "engine opened at the packed frame's own size == reference");
  det(exact, &F[5], &r);
  CHECK(r.rc == FDE_E_SIZE, "frame above the engine's max refused with SIZE");
  det(exact, &F[1], &r);
  CHECK(same(&r, &REF[1]), "refusal leaves the engine usable");
  CHECK(fde_close(exact) == 0, "close");
  // Capacity is width and height, never row padding: rows are packed into staging, so a row-padded frame is accepted
  // at exactly the engine's maximum size, however wide the padding (regression: staging used to hold the padded
  // layout in max_w*3*max_h + 64 bytes and refused such a frame with SIZE).
  CHECK(open_eng(F[2].w, F[2].h, model, &exact) == 0, "open at the strided frame's size");
  det(exact, &F[2], &r);
  CHECK(same(&r, &REF[2]), "strided frame at the engine's own size == reference (rc %d)", r.rc);
  frame packed = { F[2].w, F[2].h, F[2].w * 3, NULL, (size_t)F[2].w * 3 * F[2].h }, wide = F[2];
  packed.px = malloc(packed.len);
  wide.stride = F[2].w * 3 + 4099;  // padding far beyond any slack
  wide.len = (size_t)wide.stride * (wide.h - 1) + (size_t)wide.w * 3;
  wide.px = malloc(wide.len);
  memset(wide.px, 0xa5, wide.len);
  for (int y = 0; y < F[2].h; y++) {
    memcpy(packed.px + (size_t)y * packed.stride, F[2].px + (size_t)y * F[2].stride, (size_t)F[2].w * 3);
    memcpy(wide.px + (size_t)y * wide.stride, F[2].px + (size_t)y * F[2].stride, (size_t)F[2].w * 3);
  }
  long before = fk_violations();
  det(exact, &packed, &r);
  CHECK(same(&r, &REF[2]), "packed copy of the strided frame == strided reference: padding bytes never matter");
  det(exact, &wide, &r);
  CHECK(same(&r, &REF[2]), "the same rows with 4099 bytes of padding, at the engine's own size == reference (rc %d)", r.rc);
  det(a, &wide, &r);
  CHECK(same(&r, &REF[2]), "wide padding on a larger retained engine == reference");
  CHECK(fde_detect(exact, wide.px, wide.len - 1, wide.w, wide.h, wide.stride, TH, (float[500]){ 0 }, 500, (int32_t[100]){ 0 }, 100) == FDE_E_SIZE,
        "a padded buffer one byte short is still refused");
  CHECK(fk_violations() == before, "padded frames cause no out-of-bounds copy or launch in the driver double");
  free(packed.px); free(wide.px);
  CHECK(fde_close(exact) == 0 && fde_close(a) == 0 && fde_close(b) == 0, "close");
  CHECK(fk_live_total() == 0, "no residue");
}

static void t_detect_args(void) {
  uint64_t id;
  CHECK(open_eng(MAXW, MAXH, model, &id) == 0, "open");
  result r;
  det(id, &F[1], &r);
  double ms0[FDE_NSTAGES], ms1[FDE_NSTAGES];
  CHECK(fde_last_timing(id, ms0, FDE_NSTAGES) == 0, "timing");
  long h2d = fk_calls("cuMemcpyHtoD_v2");
  float out[500];
  int32_t lab[100];
  const frame* f = &F[1];
  CHECK(fde_detect(id, f->px, f->len - 1, f->w, f->h, f->stride, TH, out, 500, lab, 100) == FDE_E_SIZE, "short buffer");
  CHECK(fde_detect(id, f->px, f->len, f->w, f->h, 3 * f->w - 1, TH, out, 500, lab, 100) == FDE_E_ARG, "stride < 3w");
  CHECK(fde_detect(id, f->px, f->len, 0, f->h, f->stride, TH, out, 500, lab, 100) == FDE_E_ARG, "zero width");
  CHECK(fde_detect(id, f->px, f->len, f->w, f->h, f->stride, 1.0f, out, 500, lab, 100) == FDE_E_ARG, "threshold 1.0");
  CHECK(fde_detect(id, f->px, f->len, f->w, f->h, f->stride, -0.5f, out, 500, lab, 100) == FDE_E_ARG, "negative threshold");
  CHECK(fde_detect(id, f->px, f->len, f->w, f->h, f->stride, NAN, out, 500, lab, 100) == FDE_E_ARG, "NaN threshold");
  CHECK(fde_detect(id, f->px, f->len, MAXW + 1, 1, 3 * (MAXW + 1), TH, out, 500, lab, 100) == FDE_E_SIZE, "wider than the engine");
  CHECK(fk_calls("cuMemcpyHtoD_v2") == h2d, "argument refusals reach no device copy");
  CHECK(fde_last_timing(id, ms1, FDE_NSTAGES) == 0 && !memcmp(ms0, ms1, sizeof ms0),
        "refused calls leave the last timings of the last successful call (observed behaviour)");
  // Output capacity smaller than the detection count: refused, nothing partial.
  int n = fde_detect(id, f->px, f->len, f->w, f->h, f->stride, TH, out, 5, lab, 1);
  CHECK(REF[1].rc > 1 ? n == FDE_E_SIZE : n >= 0, "capacity below n refused with SIZE (%d)", n);
  det(id, &F[1], &r);
  CHECK(same(&r, &REF[1]), "engine unchanged after refusals");
  CHECK(fde_close(id) == 0, "close");
}

static void t_timing_and_shim(void) {
  uint64_t id;
  CHECK(fdr_open((const uint8_t*)model, strlen(model) + 1, ptx, ptx_len, MAXW, MAXH, 1024, &id) == 0, "shim open");
  uint32_t bits[500];
  int32_t lab[100];
  uint32_t thb;
  memcpy(&thb, &TH, 4);
  const frame* f = &F[3];
  int n = fdr_detect(id, f->px, f->len, f->w, f->h, f->stride, thb, bits, 500, lab, 100);
  CHECK(n == REF[3].rc, "shim count == engine count");
  int eq = n >= 0;
  for (int j = 0; eq && j < n; j++) eq = !memcmp(&bits[j * 5], REF[3].b + 4 + j * 24, 20) && !memcmp(&lab[j], REF[3].b + 4 + j * 24 + 20, 4);
  CHECK(eq, "shim output bits == engine output");
  double ms[FDE_NSTAGES];
  uint64_t ns[FDE_NSTAGES];
  CHECK(fde_last_timing(id, ms, FDE_NSTAGES) == 0 && fdr_last_timing_ns(id, ns, FDE_NSTAGES) == 0, "timings");
  double sum = 0;
  int nonneg = 1, conv = 1;
  for (int i = 0; i < FDE_NSTAGES; i++) {
    nonneg &= ms[i] >= 0;
    conv &= ns[i] == (ms[i] > 0 ? (uint64_t)(ms[i] * 1e6 + 0.5) : 0);
    if (i < 4) sum += ms[i];
  }
  CHECK(nonneg && fabs(sum - ms[4]) <= 1e-6 * (1 + ms[4]), "stages are non-negative and sum to the total");
  CHECK(conv, "shim timings are the engine's milliseconds as rounded ns");
  CHECK(fdr_last_timing_ns(id, ns, FDE_NSTAGES - 1) == FDE_E_SIZE, "shim refuses a short timing buffer");
  CHECK(fdr_detect(id, f->px, f->len, f->w, f->h, f->stride, 0x7fc00000u, bits, 500, lab, 100) == FDE_E_ARG, "shim: NaN bits");
  CHECK(fdr_detect(id, f->px, f->len, f->w, f->h, f->stride, thb, bits, 500, lab, 0) == (REF[3].rc ? FDE_E_SIZE : 0), "shim: zero label capacity");
  CHECK(fdr_close(id) == 0 && fdr_close(id) == FDE_E_HANDLE, "shim close, double close");
  CHECK(fdr_detect(id, f->px, f->len, f->w, f->h, f->stride, thb, bits, 500, lab, 100) == FDE_E_HANDLE, "shim detect after close");
  CHECK(fdr_last_timing_ns(id, ns, FDE_NSTAGES) == FDE_E_HANDLE, "shim timing after close");
}

static int detect_points;
static void t_detect_faults(void) {
  uint64_t id, other;
  CHECK(open_eng(MAXW, MAXH, model, &id) == 0 && open_eng(MAXW, MAXH, model, &other) == 0, "open");
  result r;
  det(id, &F[4], &r);
  long steady = fk_live_total();
  char names[512] = "";
  for (long k = 1; k < 50; k++) {
    fk_arm_seq(k);
    det(id, &F[4], &r);
    const char* f = fk_fired();
    fk_arm_seq(0);
    if (!f) { CHECK(same(&r, &REF[4]), "detect succeeds once no fault fires"); break; }
    snprintf(names + strlen(names), sizeof names - strlen(names), "%s%s", detect_points ? "," : "", f);
    detect_points++;
    CHECK(r.rc < 0, "a failure of %s fails the call (rc %d)", f, r.rc);
    if (r.rc < 0) {
      char e[512];
      errtext(e, sizeof e);
      int cuda = !strncmp(f, "cu", 2);
      CHECK(r.rc == (cuda ? FDE_E_CUDA : FDE_E_RUNTIME), "detect failure at %s maps to %s (got %d)", f, cuda ? "CUDA" : "RUNTIME", r.rc);
      CHECK(e[0] != 0, "detect failure at %s sets the last error", f);
    }
    CHECK(fk_live_total() == steady, "detect failure at %s leaks nothing (live %ld, steady %ld)", f, fk_live_total(), steady);
    det(id, &F[4], &r);
    CHECK(same(&r, &REF[4]), "the engine is not poisoned by a failure at %s", f);
    det(other, &F[0], &r);
    CHECK(same(&r, &REF[0]), "another engine is unaffected by a failure at %s", f);
  }
  printf("detect failure points (%d): %s\n", detect_points, names);
  CHECK(detect_points == 21, "every status-returning step of detect was injected (%d points, want 21)", detect_points);
  CHECK(fde_close(id) == 0 && fde_close(other) == 0, "close");
  // A model whose output anchor count disagrees with the FPN grid: refused per call, outputs released.
  CHECK(open_eng(MAXW, MAXH, model_bad, &id) == 0, "open mismatched model");
  long live = fk_live_total();
  det(id, &F[0], &r);
  char e[512];
  errtext(e, sizeof e);
  CHECK(r.rc == FDE_E_RUNTIME && strstr(e, "anchor count"), "anchor-count mismatch refused (%d, \"%s\")", r.rc, e);
  CHECK(fk_live_total() == live, "refused run releases its outputs");
  CHECK(fde_close(id) == 0 && fk_live_total() == 0, "close, no residue");
  // Outputs whose declared shape or type is not an FCOS head are refused on that alone, per call, with no residue.
  static const char* const what[] = { "bbox_regression [1,A,5]", "bbox_ctrness with A-1 anchors", "cls_logits of rank 4",
                                      "bbox_ctrness [1,A,2]", "batch of 2", "2^20 classes",
                                      "bbox_regression with A-1 anchors", "cls_logits as float16", "bbox_ctrness as float64",
                                      "4097 classes" };
  for (int k = 1; k <= 10; k++) {
    char path[1100];
    snprintf(path, sizeof path, "%s/model-shape-fault-%d.fake", dir, k);
    FILE* mf = fopen(path, "w");
    if (!mf) { CHECK(0, "write %s", path); continue; }
    fprintf(mf, "fake-fcos-onnx v1\nclasses 2\nseed 3503\nshape_fault %d\n", k);
    fclose(mf);
    CHECK(open_eng(MAXW, MAXH, path, &id) == 0, "open model with %s", what[k - 1]);
    live = fk_live_total();
    long viol = fk_violations();
    det(id, &F[0], &r);
    errtext(e, sizeof e);
    CHECK(r.rc == FDE_E_RUNTIME && e[0], "%s refused with RUNTIME (%d, \"%s\")", what[k - 1], r.rc, e);
    CHECK(fk_live_total() == live && fk_violations() == viol, "%s: outputs released, nothing read out of bounds", what[k - 1]);
    CHECK(fde_close(id) == 0 && fk_live_total() == 0, "close, no residue");
  }
}

static void t_steady_state(void) {
  uint64_t id;
  CHECK(open_eng(MAXW, MAXH, model, &id) == 0, "open");
  result r;
  for (int i = 0; i < 2 * NF; i++) det(id, &F[i % NF], &r);  // warm-up: scratch reaches its largest size
  long live = fk_live_total();
#if defined(__GLIBC__) && !SANITIZED
  size_t heap0 = mallinfo2().uordblks;
#endif
  int mism = 0;
  const int N = 300;
  for (int i = 0; i < N; i++) { det(id, &F[i % NF], &r); mism += !same(&r, &REF[i % NF]); }
  CHECK(mism == 0, "%d retained calls == reference (%d differ)", N, mism);
  CHECK(fk_live_total() == live, "no per-call growth of runtime/driver objects over %d calls (%ld -> %ld)", N, live, fk_live_total());
#if defined(__GLIBC__) && !SANITIZED
  long dheap = (long)mallinfo2().uordblks - (long)heap0;
  printf("steady-state heap delta over %d calls: %ld bytes\n", N, dheap);
  CHECK(dheap == 0, "no per-call heap growth after warm-up (%ld bytes)", dheap);
#else
  printf("SKIP heap delta: sanitizer or non-glibc allocator\n");
#endif
  CHECK(fde_close(id) == 0 && fk_live_total() == 0, "close, no residue");
}

typedef struct { uint64_t id; int start, iters, bad, churn; } worker;
static void* run_worker(void* p) {
  worker* w = p;
  result r;
  for (int i = 0; i < w->iters; i++) {
    if (w->churn) {  // open/close on the spare slots while others detect
      uint64_t a, b;
      int ra = open_eng(64, 64, model, &a), rb = open_eng(64, 64, model, &b);
      if (ra == 0) w->bad += fde_close(a) != 0;
      if (rb == 0) w->bad += fde_close(b) != 0;
      w->bad += ra != 0 && ra != FDE_E_LIMIT;
      w->bad += rb != 0 && rb != FDE_E_LIMIT;
      continue;
    }
    int k = (w->start + i) % NF;
    det(w->id, &F[k], &r);
    w->bad += !same(&r, &REF[k]);
  }
  return NULL;
}
static void t_threads(void) {
  uint64_t e1, e2;
  CHECK(open_eng(MAXW, MAXH, model, &e1) == 0 && open_eng(MAXW, MAXH, model, &e2) == 0, "open");
  worker w[4] = { { e1, 0, 60, 0, 0 }, { e1, 3, 60, 0, 0 }, { e2, 1, 60, 0, 0 }, { 0, 0, 40, 0, 1 } };
  pthread_t t[4];
  for (int i = 0; i < 4; i++) pthread_create(&t[i], NULL, run_worker, &w[i]);
  for (int i = 0; i < 4; i++) pthread_join(t[i], NULL);
  CHECK(w[0].bad + w[1].bad + w[2].bad == 0, "3 threads on 2 retained engines == reference (%d differ)", w[0].bad + w[1].bad + w[2].bad);
  CHECK(w[3].bad == 0, "concurrent open/close on spare slots: only success or LIMIT");
  CHECK(fde_close(e1) == 0 && fde_close(e2) == 0 && fk_live_total() == 0, "close, no residue");
}

static void write_bins(void) {  // inputs and C outputs for the Rattle lifecycle driver
  char p[1200];
  const frame* f = &F[1];  // 200x120 packed
  snprintf(p, sizeof p, "%s/frames-200x120-n6.u8", dir);
  FILE* fr = fopen(p, "wb");
  uint64_t id;
  CHECK(fr && open_eng(MAXW, MAXH, model, &id) == 0, "write frames, open");
  snprintf(p, sizeof p, "%s/c_retained.bin", dir);
  FILE* fo = fopen(p, "wb");
  snprintf(p, sizeof p, "%s/c_fresh.bin", dir);
  FILE* ff = fopen(p, "wb");
  for (int i = 0; i < NF; i++) {
    frame g;
    make_frame(&g, f->w, f->h, f->w * 3, 1000 + i);
    fwrite(g.px, 1, g.len, fr);
    result r, q;
    det(id, &g, &r);
    uint64_t fresh;
    CHECK(open_eng(MAXW, MAXH, model, &fresh) == 0, "fresh open");
    det(fresh, &g, &q);
    fde_close(fresh);
    CHECK(r.rc >= 0 && same(&r, &q), "bin frame %d: retained == fresh", i);
    fwrite(r.b, 1, r.n, fo);
    fwrite(q.b, 1, q.n, ff);
    free(g.px);
  }
  fclose(fr); fclose(fo); fclose(ff);
  fde_close(id);
}

static void t_checked_statuses(void) {
  setenv("FDE_PROFILE_PREFIX", "unused", 1);
  uint64_t id;
  long prof = fk_calls("EnableProfiling");
  CHECK(open_eng(64, 64, model, &id) == 0 && fk_calls("EnableProfiling") == prof + 1, "FDE_PROFILE_PREFIX enables profiling");
  fde_close(id);
  unsetenv("FDE_PROFILE_PREFIX");
  CHECK(fk_live_total() == 0, "profiling open/close leaves no residue");
  // Regression: both statuses used to be dropped (open succeeded and the OrtStatus leaked).
  static const char* const calls[] = { "SetIntraOpNumThreads", "EnableProfiling" };
  setenv("FDE_PROFILE_PREFIX", "unused", 1);
  for (int i = 0; i < 2; i++) {
    id = 777;
    fk_arm_name(calls[i], 1);
    int rc = open_eng(64, 64, model, &id);
    const char* f = fk_fired();
    fk_arm_name(NULL, 0);
    char e[512];
    errtext(e, sizeof e);
    CHECK(f && rc == FDE_E_RUNTIME && id == 0, "open fails with RUNTIME when %s fails (rc %d)", calls[i], rc);
    CHECK(strstr(e, calls[i]) != NULL, "last error names %s (\"%s\")", calls[i], e);
    CHECK(fk_live(FK_STATUS) == 0 && fk_live_total() == 0, "failed %s leaks no status and no resource (live %ld)", calls[i], fk_live_total());
  }
  unsetenv("FDE_PROFILE_PREFIX");
  CHECK(fk_reap_statuses() == 0, "no status was ever dropped by the engine");
  CHECK(fk_unchecked_names()[0] && !strstr(fk_unchecked_names(), "Get") && !strstr(fk_unchecked_names(), "Set"),
        "only release calls remain unchecked by the engine");
}

static uint8_t* slurp(const char* p, size_t* n) {
  FILE* f = fopen(p, "rb");
  if (!f) { perror(p); exit(2); }
  fseek(f, 0, SEEK_END);
  *n = (size_t)ftell(f);
  rewind(f);
  uint8_t* b = malloc(*n + 1);
  if (fread(b, 1, *n, f) != *n) exit(2);
  fclose(f);
  b[(*n)++] = 0;
  return b;
}

int main(int argc, char** argv) {
  if (argc < 3) { fprintf(stderr, "usage: lifecycle_test SCRATCH_DIR KERNELS.ptx [--threads]\n"); return 2; }
  dir = argv[1];
  ptx = slurp(argv[2], &ptx_len);
  int threads = argc > 3 && !strcmp(argv[3], "--threads");
  snprintf(model, sizeof model, "%s/model.fake", dir);
  snprintf(model_bad, sizeof model_bad, "%s/model-anchor-mismatch.fake", dir);
  FILE* m = fopen(model, "w");
  FILE* mb = fopen(model_bad, "w");
  if (!m || !mb) { perror("model"); return 2; }
  fputs("fake-fcos-onnx v1\nclasses 2\nseed 3503\n", m);
  fputs("fake-fcos-onnx v1\nclasses 2\nseed 3503\nanchor_delta 1\n", mb);
  fclose(m); fclose(mb);
  make_frame(&F[0], 64, 64, 64 * 3, 7);
  make_frame(&F[1], 200, 120, 200 * 3, 8);
  make_frame(&F[2], 333, 177, 333 * 3 + 13, 9);  // padded stride
  make_frame(&F[3], 160, 96, 160 * 3, 10);
  make_frame(&F[4], 97, 41, 97 * 3 + 1, 11);
  make_frame(&F[5], 640, 360, 640 * 3, 12);

  t_initial();
  t_open_args();
  reference();
  t_open_config();
  t_ids_and_slots();
  t_open_faults();
  t_retained();
  t_detect_args();
  t_timing_and_shim();
  t_detect_faults();
  t_steady_state();
  if (threads) t_threads(); else printf("SKIP threads: pass --threads\n");
  write_bins();
  CHECK(fk_live_total() == 0, "end: every engine closed, no driver/runtime object live (%ld)", fk_live_total());
  CHECK(fk_violations() == 0, "the fake saw no contract violation (%ld; last: %s)", fk_violations(), fk_last_violation());
  t_checked_statuses();
  int dets = 0;
  for (int i = 0; i < NF; i++) dets += REF[i].rc;
  printf("{\"checks\":%d,\"failures\":%d,\"open_failure_points\":%d,\"detect_failure_points\":%d,\"reference_detections\":%d,"
         "\"threads\":%s,\"sanitized\":%s,\"findings\":[%s]}\n",
         total, fails, open_points, detect_points, dets, threads ? "true" : "false", SANITIZED ? "true" : "false", findings);
  return fails ? 1 : 0;
}
