// TEST DOUBLE: a CPU-only stand-in for the CUDA driver API and the ONNX Runtime C API, exactly the surface that
// c/fcos_engine.c calls, so the real engine (handle registry, open/close/destroy paths, staging, error mapping,
// postprocess) runs without a GPU, a driver or ONNX Runtime. It is not a model of either library's performance.
// SPDX-License-Identifier: Apache-2.0 OR MIT
//
// What it does:
// - Tracks every resource it hands out (contexts, modules, device/pinned memory, ORT objects, OrtStatus) as live
//   counts, and validates every handle and pointer it is given (double release, foreign pointers, out-of-bounds
//   copies and launches count as violations).
// - Device memory is host memory; cuLaunchKernel runs a CPU port of kernels/preprocess.cu (same IEEE operations;
//   build with -ffp-contract=off); the current context is per thread, as in CUDA.
// - "Run" computes a seeded synthetic FCOS head (per-cell channel means -> affine maps plus hashed offsets) over the
//   real normalised input, with output shapes [1,A,C], [1,A,4], [1,A,1] for P3..P7 of a ResNet-FPN.
// - The "model" is a small text file: "fake-fcos-onnx v1" then "classes N", "seed S", optional "anchor_delta D",
//   optional "shape_fault K" (K = 1..7: outputs whose declared shape is not an FCOS head, see Run).
// - Fault injection: any checked call can be made to fail (by global sequence number or by name).
#include "fake_gpu.h"

#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "onnxruntime_c_api.h"
#ifndef FCOS_ORT_TEST_DOUBLE
#error "fake_gpu.c must be compiled with -I tests/fake, never against the real ONNX Runtime headers"
#endif

typedef int CUresult;
typedef int CUdevice;
typedef struct CUctx_st* CUcontext;
typedef struct CUmod_st* CUmodule;
typedef struct CUfunc_st* CUfunction;
typedef unsigned long long CUdeviceptr;

#define CU_FAIL 999  // the error code injected failures return (CUDA_ERROR_UNKNOWN)
#define MAGIC 0x46414b45u

static pthread_mutex_t FK = PTHREAD_MUTEX_INITIALIZER;
static long live[FK_NKINDS];
static long violations;
static char last_violation[256];
static const char* const kind_names[FK_NKINDS] = { "ctx", "module", "device_mem", "pinned_mem", "env", "session_options",
                                                   "cuda_options", "session", "memory_info", "value", "type_shape",
                                                   "status" };
static const char* const injectable =
    " cuInit cuDeviceGet cuDevicePrimaryCtxRetain cuCtxSetCurrent cuModuleLoadDataEx cuModuleGetFunction"
    " cuMemAlloc_v2 cuMemHostAlloc cuMemcpyHtoD_v2 cuLaunchKernel cuCtxSynchronize CreateEnv CreateSessionOptions"
    " SetSessionGraphOptimizationLevel CreateCUDAProviderOptions UpdateCUDAProviderOptions"
    " SessionOptionsAppendExecutionProvider_CUDA_V2 CreateSession CreateMemoryInfo CreateCpuMemoryInfo"
    " CreateTensorWithDataAsOrtValue Run SetIntraOpNumThreads EnableProfiling GetTensorMutableData"
    " GetTensorTypeAndShape GetTensorElementType GetDimensionsCount GetDimensions ";
static const char* const unchecked = " cuMemFree_v2 cuMemFreeHost cuModuleUnload cuDevicePrimaryCtxRelease_v2 ";

// ---- call accounting and fault injection ----------------------------------------------------------------------
#define MAXNAMES 64
static struct { const char* name; long calls; } calltab[MAXNAMES];
static long arm_seq_left;             // > 0: counts down over injectable calls
static const char* arm_name;          // by-name arming
static long arm_name_left;
static const char* fired;
static int env_parsed;
static char env_name[64];

static long* calls_slot(const char* name) {
  for (int i = 0; i < MAXNAMES; i++) {
    if (!calltab[i].name) { calltab[i].name = name; return &calltab[i].calls; }
    if (!strcmp(calltab[i].name, name)) return &calltab[i].calls;
  }
  return NULL;
}
static int listed(const char* list, const char* name) {
  char key[80];
  snprintf(key, sizeof key, " %s ", name);
  return strstr(list, key) != NULL;
}
static void violate_locked(const char* what) {
  violations++;
  snprintf(last_violation, sizeof last_violation, "%s", what);
}
static void violate(const char* what) {
  pthread_mutex_lock(&FK);
  violate_locked(what);
  pthread_mutex_unlock(&FK);
}
// Called at the top of every fake entry point; returns 1 if this call must fail.
static int enter(const char* name) {
  pthread_mutex_lock(&FK);
  if (!env_parsed) {
    env_parsed = 1;
    const char* e = getenv("FK_FAIL");
    const char* colon = e ? strchr(e, ':') : NULL;
    if (colon && (size_t)(colon - e) < sizeof env_name) {
      memcpy(env_name, e, (size_t)(colon - e));
      env_name[colon - e] = 0;
      arm_name = env_name;
      arm_name_left = atol(colon + 1);
    }
  }
  long* c = calls_slot(name);
  if (c) (*c)++;
  int fail = 0;
  if (arm_seq_left > 0 && listed(injectable, name) && --arm_seq_left == 0) fail = 1;
  if (arm_name && arm_name_left > 0 && !strcmp(arm_name, name) && --arm_name_left == 0) fail = 1;
  if (fail && !fired) fired = name;
  pthread_mutex_unlock(&FK);
  return fail;
}
static void count(int kind, int delta) {
  pthread_mutex_lock(&FK);
  live[kind] += delta;
  if (live[kind] < 0) violate_locked("live count below zero");
  pthread_mutex_unlock(&FK);
}

const char* fk_kind_name(int kind) { return kind >= 0 && kind < FK_NKINDS ? kind_names[kind] : "?"; }
long fk_live(int kind) {
  pthread_mutex_lock(&FK);
  long v = kind >= 0 && kind < FK_NKINDS ? live[kind] : 0;
  pthread_mutex_unlock(&FK);
  return v;
}
long fk_live_total(void) {
  long t = 0;
  for (int k = 0; k < FK_NKINDS; k++) t += fk_live(k);
  return t;
}
void fk_arm_seq(long k) {
  pthread_mutex_lock(&FK);
  arm_seq_left = k > 0 ? k : 0;
  fired = NULL;
  pthread_mutex_unlock(&FK);
}
void fk_arm_name(const char* name, long nth) {
  pthread_mutex_lock(&FK);
  arm_name = name;
  arm_name_left = name ? nth : 0;
  fired = NULL;
  pthread_mutex_unlock(&FK);
}
const char* fk_fired(void) {
  pthread_mutex_lock(&FK);
  const char* f = fired;
  pthread_mutex_unlock(&FK);
  return f;
}
const char* fk_injectable_names(void) { return injectable; }
const char* fk_unchecked_names(void) { return unchecked; }
long fk_calls(const char* name) {
  pthread_mutex_lock(&FK);
  long v = 0;
  for (int i = 0; i < MAXNAMES && calltab[i].name; i++)
    if (!strcmp(calltab[i].name, name)) v = calltab[i].calls;
  pthread_mutex_unlock(&FK);
  return v;
}
long fk_violations(void) {
  pthread_mutex_lock(&FK);
  long v = violations;
  pthread_mutex_unlock(&FK);
  return v;
}
const char* fk_last_violation(void) { return last_violation; }

// ---- memory registry (device and pinned) --------------------------------------------------------------------
#define MAXMEM 256
static struct { void* p; size_t n; int kind; } mem[MAXMEM];
static int mem_add(void* p, size_t n, int kind) {
  pthread_mutex_lock(&FK);
  for (int i = 0; i < MAXMEM; i++)
    if (!mem[i].p) { mem[i].p = p; mem[i].n = n; mem[i].kind = kind; live[kind]++; pthread_mutex_unlock(&FK); return 0; }
  pthread_mutex_unlock(&FK);
  return -1;
}
static int mem_del(void* p, int kind) {
  pthread_mutex_lock(&FK);
  for (int i = 0; i < MAXMEM; i++)
    if (mem[i].p == p && mem[i].kind == kind) { mem[i].p = NULL; live[kind]--; pthread_mutex_unlock(&FK); return 0; }
  violate_locked(kind == FK_DMEM ? "free of an unknown device pointer" : "free of an unknown pinned pointer");
  pthread_mutex_unlock(&FK);
  return -1;
}
// Bytes available from p to the end of its allocation of the given kind, or 0 if p is not inside one.
static size_t mem_room(const void* p, int kind) {
  pthread_mutex_lock(&FK);
  size_t r = 0;
  for (int i = 0; i < MAXMEM; i++)
    if (mem[i].p && mem[i].kind == kind && (const char*)p >= (const char*)mem[i].p &&
        (const char*)p < (const char*)mem[i].p + mem[i].n) { r = (size_t)((const char*)mem[i].p + mem[i].n - (const char*)p); break; }
  pthread_mutex_unlock(&FK);
  return r;
}

// ---- CUDA driver API --------------------------------------------------------------------------------------------
struct CUctx_st { unsigned magic; int refs; };
struct CUfunc_st { unsigned magic; CUmodule mod; };
struct CUmod_st { unsigned magic; struct CUfunc_st fn; };
static struct CUctx_st primary = { MAGIC, 0 };
static int inited;
static __thread CUcontext current;

CUresult cuInit(unsigned flags) {
  if (enter("cuInit")) return CU_FAIL;
  if (flags) { violate("cuInit flags != 0"); return 1; }
  inited = 1;
  return 0;
}
CUresult cuDeviceGet(CUdevice* d, int ordinal) {
  if (enter("cuDeviceGet")) return CU_FAIL;
  if (!inited) return 3;  // CUDA_ERROR_NOT_INITIALIZED
  if (ordinal != 0) return 101;  // CUDA_ERROR_INVALID_DEVICE
  *d = 0;
  return 0;
}
CUresult cuDevicePrimaryCtxRetain(CUcontext* c, CUdevice d) {
  if (enter("cuDevicePrimaryCtxRetain")) return CU_FAIL;
  if (d != 0) return 101;
  pthread_mutex_lock(&FK);
  primary.refs++;
  live[FK_CTX]++;
  pthread_mutex_unlock(&FK);
  *c = &primary;
  return 0;
}
CUresult cuDevicePrimaryCtxRelease_v2(CUdevice d) {
  if (enter("cuDevicePrimaryCtxRelease_v2")) return CU_FAIL;
  if (d != 0) return 101;
  pthread_mutex_lock(&FK);
  if (primary.refs <= 0) violate_locked("primary context released more often than retained");
  else { primary.refs--; live[FK_CTX]--; }
  pthread_mutex_unlock(&FK);
  return 0;
}
CUresult cuCtxSetCurrent(CUcontext c) {
  if (enter("cuCtxSetCurrent")) return CU_FAIL;
  if (c && c->magic != MAGIC) { violate("cuCtxSetCurrent: not a context"); return 201; }
  current = c;
  return 0;
}
CUresult cuCtxSynchronize(void) {
  if (enter("cuCtxSynchronize")) return CU_FAIL;
  if (!current) { violate("cuCtxSynchronize without a current context"); return 201; }
  return 0;
}
CUresult cuMemAlloc_v2(CUdeviceptr* p, size_t n) {
  if (enter("cuMemAlloc_v2")) return CU_FAIL;
  if (!current) { violate("cuMemAlloc without a current context"); return 201; }
  void* q = n ? malloc(n) : NULL;
  if (!q || mem_add(q, n, FK_DMEM)) { free(q); return 2; }  // CUDA_ERROR_OUT_OF_MEMORY
  memset(q, 0xA5, n);  // poison: device memory is uninitialised
  *p = (CUdeviceptr)(uintptr_t)q;
  return 0;
}
CUresult cuMemFree_v2(CUdeviceptr p) {
  if (enter("cuMemFree_v2")) return CU_FAIL;
  void* q = (void*)(uintptr_t)p;
  if (mem_del(q, FK_DMEM) == 0) free(q);
  return 0;
}
CUresult cuMemHostAlloc(void** p, size_t n, unsigned flags) {
  if (enter("cuMemHostAlloc")) return CU_FAIL;
  (void)flags;
  if (!current) { violate("cuMemHostAlloc without a current context"); return 201; }
  void* q = n ? malloc(n) : NULL;
  if (!q || mem_add(q, n, FK_HOST)) { free(q); return 2; }
  *p = q;
  return 0;
}
CUresult cuMemFreeHost(void* p) {
  if (enter("cuMemFreeHost")) return CU_FAIL;
  if (mem_del(p, FK_HOST) == 0) free(p);
  return 0;
}
CUresult cuMemcpyHtoD_v2(CUdeviceptr dst, const void* src, size_t n) {
  if (enter("cuMemcpyHtoD_v2")) return CU_FAIL;
  void* d = (void*)(uintptr_t)dst;
  if (!current) { violate("H2D without a current context"); return 201; }
  if (mem_room(d, FK_DMEM) < n) { violate("H2D destination out of bounds"); return 1; }
  if (mem_room(src, FK_HOST) < n) { violate("H2D source is not inside pinned staging"); return 1; }
  memcpy(d, src, n);
  return 0;
}
CUresult cuModuleLoadDataEx(CUmodule* m, const void* image, unsigned nopt, void* opts, void** vals) {
  if (enter("cuModuleLoadDataEx")) return CU_FAIL;
  (void)opts; (void)vals;
  if (!current) { violate("module load without a current context"); return 201; }
  if (nopt) { violate("unexpected JIT options"); return 1; }
  const char* text = image;
  if (!text || !strstr(text, ".version") || !strstr(text, ".target")) return 218;  // CUDA_ERROR_INVALID_PTX
  struct CUmod_st* mod = calloc(1, sizeof *mod);
  if (!mod) return 2;
  mod->magic = MAGIC;
  // Keep only whether the expected entry is present: cuModuleGetFunction resolves names against it.
  mod->fn.magic = strstr(text, ".entry hwc_bgr_u8_to_chw_rgb_tvnorm_f32(") ? MAGIC : 0;
  mod->fn.mod = mod;
  count(FK_MOD, +1);
  *m = mod;
  return 0;
}
CUresult cuModuleUnload(CUmodule m) {
  if (enter("cuModuleUnload")) return CU_FAIL;
  if (!m || m->magic != MAGIC) { violate("unload of a non-module"); return 400; }
  m->magic = 0;
  free(m);
  count(FK_MOD, -1);
  return 0;
}
CUresult cuModuleGetFunction(CUfunction* f, CUmodule m, const char* name) {
  if (enter("cuModuleGetFunction")) return CU_FAIL;
  if (!m || m->magic != MAGIC) { violate("function lookup in a non-module"); return 400; }
  if (strcmp(name, "hwc_bgr_u8_to_chw_rgb_tvnorm_f32") || m->fn.magic != MAGIC) return 500;  // CUDA_ERROR_NOT_FOUND
  *f = &m->fn;
  return 0;
}
// CPU port of kernels/preprocess.cu, element for element (IEEE binary32, no contraction).
CUresult cuLaunchKernel(CUfunction f, unsigned gx, unsigned gy, unsigned gz, unsigned bx, unsigned by, unsigned bz,
                        unsigned shared, void* stream, void** args, void** extra) {
  if (enter("cuLaunchKernel")) return CU_FAIL;
  if (!current) { violate("launch without a current context"); return 201; }
  if (!f || f->magic != MAGIC || !f->mod || f->mod->magic != MAGIC) { violate("launch of a non-function"); return 400; }
  if (extra || shared || stream || gz != 1 || bz != 1) { violate("unexpected launch configuration"); return 1; }
  const unsigned char* src = (const unsigned char*)(uintptr_t)*(CUdeviceptr*)args[0];
  unsigned w = *(unsigned*)args[1], h = *(unsigned*)args[2], stride = *(unsigned*)args[3];
  unsigned pw = *(unsigned*)args[4], ph = *(unsigned*)args[5];
  float m0 = *(float*)args[6], m1 = *(float*)args[7], m2 = *(float*)args[8];
  float s0 = *(float*)args[9], s1 = *(float*)args[10], s2 = *(float*)args[11];
  float* dst = (float*)(uintptr_t)*(CUdeviceptr*)args[12];
  if ((unsigned long long)gx * bx < pw || (unsigned long long)gy * by < ph) { violate("grid does not cover the padded frame"); return 1; }
  if (pw < w || ph < h || pw % 32 || ph % 32) { violate("padded size is not w,h rounded up to 32"); return 1; }
  if (mem_room(src, FK_DMEM) < (size_t)stride * (h - 1) + (size_t)w * 3) { violate("kernel source out of bounds"); return 1; }
  if (mem_room(dst, FK_DMEM) < (size_t)3 * pw * ph * sizeof(float)) { violate("kernel destination out of bounds"); return 1; }
  size_t plane = (size_t)pw * ph;
  for (unsigned y = 0; y < ph; y++)
    for (unsigned x = 0; x < pw; x++) {
      size_t o = (size_t)y * pw + x;
      if (x >= w || y >= h) { dst[o] = 0.f; dst[plane + o] = 0.f; dst[2 * plane + o] = 0.f; continue; }
      const unsigned char* p = src + (size_t)y * stride + (size_t)x * 3u;
      dst[o] = (((float)p[2] / 255.f) - m0) / s0;
      dst[plane + o] = (((float)p[1] / 255.f) - m1) / s1;
      dst[2 * plane + o] = (((float)p[0] / 255.f) - m2) / s2;
    }
  return 0;
}

// ---- ONNX Runtime C API -----------------------------------------------------------------------------------------
typedef struct { unsigned magic; int kind; } hdr;
struct OrtStatus { hdr h; char msg[256]; };
struct OrtEnv { hdr h; };
struct OrtSessionOptions { hdr h; int cuda_ep; int graph_opt; };
struct OrtCUDAProviderOptionsV2 { hdr h; };
struct OrtSession { hdr h; int classes, anchor_delta, shape_fault; uint64_t seed; };
struct OrtMemoryInfo { hdr h; int cuda; };
struct OrtValue { hdr h; int owns; float* data; size_t bytes; int64_t dims[4]; int nd; const OrtMemoryInfo* mi; ONNXTensorElementDataType type; };
struct OrtTensorTypeAndShapeInfo { hdr h; int64_t dims[4]; int nd; ONNXTensorElementDataType type; };

#define CUDA_OPTS 8
static char opt_key[CUDA_OPTS][40], opt_val[CUDA_OPTS][64];

static void* obj_new(size_t n, int kind) {
  hdr* h = calloc(1, n);
  if (!h) return NULL;
  h->magic = MAGIC;
  h->kind = kind;
  count(kind, +1);
  return h;
}
static int obj_ok(const void* p, int kind) { return p && ((const hdr*)p)->magic == MAGIC && ((const hdr*)p)->kind == kind; }
static void obj_free(void* p, int kind, const char* what) {
  if (!p) return;  // ORT's Release* accept NULL
  if (!obj_ok(p, kind)) { violate(what); return; }
  ((hdr*)p)->magic = 0;
  count(kind, -1);
  free(p);
}
#define MAXSTATUS 64
static OrtStatus* statuses[MAXSTATUS];  // live statuses, so a test can reap the ones the engine drops
static OrtStatus* status(const char* fmt, const char* arg) {
  OrtStatus* s = obj_new(sizeof *s, FK_STATUS);
  if (!s) return NULL;
  snprintf(s->msg, sizeof s->msg, fmt, arg);
  pthread_mutex_lock(&FK);
  for (int i = 0; i < MAXSTATUS; i++)
    if (!statuses[i]) { statuses[i] = s; break; }
  pthread_mutex_unlock(&FK);
  return s;
}
static void status_forget(OrtStatus* s) {
  pthread_mutex_lock(&FK);
  for (int i = 0; i < MAXSTATUS; i++)
    if (statuses[i] == s) statuses[i] = NULL;
  pthread_mutex_unlock(&FK);
}
long fk_reap_statuses(void) {
  long n = 0;
  for (int i = 0; i < MAXSTATUS; i++) {
    pthread_mutex_lock(&FK);
    OrtStatus* s = statuses[i];
    statuses[i] = NULL;
    pthread_mutex_unlock(&FK);
    if (s) { obj_free(s, FK_STATUS, "reap of a non-status"); n++; }
  }
  return n;
}
#define INJECT(name) do { if (enter(name)) return status("fake: injected failure in %s", name); } while (0)

static const char* GetErrorMessage(const OrtStatus* s) { return obj_ok(s, FK_STATUS) ? s->msg : "(not a status)"; }
static void ReleaseStatus(OrtStatus* s) {
  if (obj_ok(s, FK_STATUS)) status_forget(s);
  obj_free(s, FK_STATUS, "ReleaseStatus: not a status");
}
static OrtStatus* CreateEnv(OrtLoggingLevel l, const char* id, OrtEnv** out) {
  INJECT("CreateEnv");
  (void)l; (void)id;
  if (!(*out = obj_new(sizeof **out, FK_ENV))) return status("fake: %s", "out of memory");
  return NULL;
}
static void ReleaseEnv(OrtEnv* e) { obj_free(e, FK_ENV, "ReleaseEnv: not an env"); }
static OrtStatus* CreateSessionOptions(OrtSessionOptions** out) {
  INJECT("CreateSessionOptions");
  if (!(*out = obj_new(sizeof **out, FK_SO))) return status("fake: %s", "out of memory");
  return NULL;
}
static void ReleaseSessionOptions(OrtSessionOptions* s) { obj_free(s, FK_SO, "ReleaseSessionOptions: not options"); }
static OrtStatus* SetSessionGraphOptimizationLevel(OrtSessionOptions* s, GraphOptimizationLevel l) {
  INJECT("SetSessionGraphOptimizationLevel");
  if (!obj_ok(s, FK_SO)) { violate("graph level on non-options"); return status("fake: %s", "bad options"); }
  s->graph_opt = (int)l;
  return NULL;
}
static OrtStatus* SetIntraOpNumThreads(OrtSessionOptions* s, int n) {
  INJECT("SetIntraOpNumThreads");
  if (!obj_ok(s, FK_SO) || n < 0) violate("SetIntraOpNumThreads arguments");
  return NULL;
}
static OrtStatus* EnableProfiling(OrtSessionOptions* s, const ORTCHAR_T* prefix) {
  INJECT("EnableProfiling");
  if (!obj_ok(s, FK_SO) || !prefix) violate("EnableProfiling arguments");
  return NULL;
}
static OrtStatus* CreateCUDAProviderOptions(OrtCUDAProviderOptionsV2** out) {
  INJECT("CreateCUDAProviderOptions");
  if (!(*out = obj_new(sizeof **out, FK_CUOPT))) return status("fake: %s", "out of memory");
  return NULL;
}
static OrtStatus* UpdateCUDAProviderOptions(OrtCUDAProviderOptionsV2* o, const char* const* k, const char* const* v,
                                            size_t n) {
  INJECT("UpdateCUDAProviderOptions");
  if (!obj_ok(o, FK_CUOPT)) { violate("update of non-CUDA options"); return status("fake: %s", "bad options"); }
  pthread_mutex_lock(&FK);
  for (size_t i = 0; i < n && i < CUDA_OPTS; i++) {
    snprintf(opt_key[i], sizeof opt_key[i], "%s", k[i]);
    snprintf(opt_val[i], sizeof opt_val[i], "%s", v[i]);
  }
  for (size_t i = n; i < CUDA_OPTS; i++) opt_key[i][0] = 0;
  pthread_mutex_unlock(&FK);
  return NULL;
}
const char* fk_cuda_option(const char* key) {
  for (int i = 0; i < CUDA_OPTS; i++)
    if (opt_key[i][0] && !strcmp(opt_key[i], key)) return opt_val[i];
  return NULL;
}
static void ReleaseCUDAProviderOptions(OrtCUDAProviderOptionsV2* o) { obj_free(o, FK_CUOPT, "release of non-CUDA options"); }
static OrtStatus* AppendCuda(OrtSessionOptions* s, const OrtCUDAProviderOptionsV2* o) {
  INJECT("SessionOptionsAppendExecutionProvider_CUDA_V2");
  if (!obj_ok(s, FK_SO) || !obj_ok(o, FK_CUOPT)) { violate("append CUDA EP arguments"); return status("fake: %s", "bad"); }
  s->cuda_ep = 1;
  return NULL;
}
static OrtStatus* CreateSession(const OrtEnv* env, const ORTCHAR_T* path, const OrtSessionOptions* so, OrtSession** out) {
  INJECT("CreateSession");
  if (!obj_ok(env, FK_ENV) || !obj_ok(so, FK_SO)) { violate("CreateSession arguments"); return status("fake: %s", "bad"); }
  if (!so->cuda_ep) violate("session created without the CUDA execution provider");
  FILE* f = fopen(path, "r");
  if (!f) return status("Load model from %s failed: no such file", path);
  char line[128];
  int classes = 0, delta = 0, shape_fault = 0;
  unsigned long long seed = 0;
  int ok = fgets(line, sizeof line, f) && !strncmp(line, "fake-fcos-onnx v1", 17);
  while (ok && fgets(line, sizeof line, f)) {
    if (sscanf(line, "classes %d", &classes) == 1 || sscanf(line, "seed %llu", &seed) == 1 ||
        sscanf(line, "anchor_delta %d", &delta) == 1 || sscanf(line, "shape_fault %d", &shape_fault) == 1) continue;
  }
  fclose(f);
  if (!ok || classes < 1 || classes > 64) return status("fake: %s is not a fake FCOS model", path);
  OrtSession* s = obj_new(sizeof *s, FK_SESS);
  if (!s) return status("fake: %s", "out of memory");
  s->classes = classes; s->seed = seed; s->anchor_delta = delta; s->shape_fault = shape_fault;
  *out = s;
  return NULL;
}
static void ReleaseSession(OrtSession* s) { obj_free(s, FK_SESS, "release of a non-session"); }
static OrtStatus* CreateMemoryInfo(const char* name, OrtAllocatorType t, int id, OrtMemType mt, OrtMemoryInfo** out) {
  INJECT("CreateMemoryInfo");
  (void)t; (void)mt;
  if (strcmp(name, "Cuda") || id != 0) violate("CreateMemoryInfo: expected Cuda device 0");
  OrtMemoryInfo* m = obj_new(sizeof *m, FK_MI);
  if (!m) return status("fake: %s", "out of memory");
  m->cuda = 1;
  *out = m;
  return NULL;
}
static OrtStatus* CreateCpuMemoryInfo(OrtAllocatorType t, OrtMemType mt, OrtMemoryInfo** out) {
  INJECT("CreateCpuMemoryInfo");
  (void)t; (void)mt;
  if (!(*out = obj_new(sizeof **out, FK_MI))) return status("fake: %s", "out of memory");
  return NULL;
}
static void ReleaseMemoryInfo(OrtMemoryInfo* m) { obj_free(m, FK_MI, "release of non-memory-info"); }
static OrtStatus* CreateTensorWithDataAsOrtValue(const OrtMemoryInfo* mi, void* data, size_t len, const int64_t* shape,
                                                 size_t nd, ONNXTensorElementDataType t, OrtValue** out) {
  INJECT("CreateTensorWithDataAsOrtValue");
  if (!obj_ok(mi, FK_MI) || nd != 4 || t != ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT) { violate("tensor arguments"); return status("fake: %s", "bad"); }
  size_t elems = 1;
  for (size_t i = 0; i < nd; i++) elems *= (size_t)shape[i];
  if (elems * 4 != len) { violate("tensor length != shape"); return status("fake: %s", "bad length"); }
  if (mi->cuda && mem_room(data, FK_DMEM) < len) { violate("device tensor outside device memory"); return status("fake: %s", "bad"); }
  OrtValue* v = obj_new(sizeof *v, FK_VAL);
  if (!v) return status("fake: %s", "out of memory");
  v->data = data; v->bytes = len; v->nd = 4; v->mi = mi;
  memcpy(v->dims, shape, 4 * sizeof *shape);
  *out = v;
  return NULL;
}
static void ReleaseValue(OrtValue* v) {
  if (v && obj_ok(v, FK_VAL) && v->owns) free(v->data);
  obj_free(v, FK_VAL, "release of a non-value");
}
static OrtStatus* GetTensorMutableData(OrtValue* v, void** out) {
  INJECT("GetTensorMutableData");
  if (!obj_ok(v, FK_VAL)) { violate("data of a non-value"); return status("fake: %s", "bad"); }
  *out = v->data;
  return NULL;
}
static OrtStatus* GetTensorTypeAndShape(const OrtValue* v, OrtTensorTypeAndShapeInfo** out) {
  INJECT("GetTensorTypeAndShape");
  if (!obj_ok(v, FK_VAL)) { violate("shape of a non-value"); return status("fake: %s", "bad"); }
  OrtTensorTypeAndShapeInfo* t = obj_new(sizeof *t, FK_TI);
  if (!t) return status("fake: %s", "out of memory");
  memcpy(t->dims, v->dims, sizeof t->dims);
  t->nd = v->nd;
  t->type = v->type;
  *out = t;
  return NULL;
}
static OrtStatus* GetTensorElementType(const OrtTensorTypeAndShapeInfo* t, ONNXTensorElementDataType* type) {
  INJECT("GetTensorElementType");
  if (!obj_ok(t, FK_TI)) { violate("type of a non-shape"); return status("fake: %s", "bad"); }
  *type = t->type;
  return NULL;
}
static OrtStatus* GetDimensionsCount(const OrtTensorTypeAndShapeInfo* t, size_t* n) {
  INJECT("GetDimensionsCount");
  if (!obj_ok(t, FK_TI)) { violate("rank of a non-shape"); return status("fake: %s", "bad"); }
  *n = (size_t)t->nd;
  return NULL;
}
static OrtStatus* GetDimensions(const OrtTensorTypeAndShapeInfo* t, int64_t* d, size_t n) {
  INJECT("GetDimensions");
  if (!obj_ok(t, FK_TI)) { violate("dims of a non-shape"); return status("fake: %s", "bad"); }
  for (size_t i = 0; i < n && i < (size_t)t->nd; i++) d[i] = t->dims[i];
  return NULL;
}
static void ReleaseTensorTypeAndShapeInfo(OrtTensorTypeAndShapeInfo* t) { obj_free(t, FK_TI, "release of a non-shape"); }

static uint64_t mix(uint64_t x) {
  x += 0x9e3779b97f4a7c15ull;
  x = (x ^ (x >> 30)) * 0xbf58476d1ce4e5b9ull;
  x = (x ^ (x >> 27)) * 0x94d049bb133111ebull;
  return x ^ (x >> 31);
}
static float u01(uint64_t seed, uint64_t a, uint64_t b, uint64_t c) {
  return (float)(mix(seed ^ mix(a ^ mix(b ^ mix(c)))) >> 40) * (1.0f / 16777216.0f);
}
static OrtValue* out_value(size_t A, size_t last, int* oom) {
  OrtValue* v = obj_new(sizeof *v, FK_VAL);
  float* d = malloc(A * last * sizeof(float));
  if (!v || !d) { free(d); if (v) obj_free(v, FK_VAL, "oom"); *oom = 1; return NULL; }
  v->type = ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT;
  v->owns = 1; v->data = d; v->bytes = A * last * 4; v->nd = 3;
  v->dims[0] = 1; v->dims[1] = (int64_t)A; v->dims[2] = (int64_t)last;
  return v;
}
static OrtStatus* Run(OrtSession* s, const OrtRunOptions* ro, const char* const* in_names, const OrtValue* const* in,
                      size_t nin, const char* const* out_names, size_t nout, OrtValue** outs) {
  INJECT("Run");
  (void)ro;
  if (!obj_ok(s, FK_SESS) || nin != 1 || nout != 3 || !obj_ok(in[0], FK_VAL)) { violate("Run arguments"); return status("fake: %s", "bad"); }
  if (strcmp(in_names[0], "images") || strcmp(out_names[0], "cls_logits") || strcmp(out_names[1], "bbox_regression") ||
      strcmp(out_names[2], "bbox_ctrness")) { violate("Run tensor names"); return status("fake: %s", "unknown tensor name"); }
  const OrtValue* x = in[0];
  if (!x->mi || !x->mi->cuda) violate("Run input is not device-bound");
  if (x->dims[0] != 1 || x->dims[1] != 3 || x->dims[2] % 32 || x->dims[3] % 32) { violate("Run input shape"); return status("fake: %s", "bad shape"); }
  int ph = (int)x->dims[2], pw = (int)x->dims[3], C = s->classes;
  int gh[5], gw[5];
  size_t A = 0;
  for (int l = 0; l < 5; l++) {  // P3..P5 = /8, /16, /32; P6, P7: stride-2 convs, rounding up
    gh[l] = l < 3 ? ph >> (3 + l) : (gh[l - 1] + 1) / 2;
    gw[l] = l < 3 ? pw >> (3 + l) : (gw[l - 1] + 1) / 2;
    A += (size_t)gh[l] * gw[l];
  }
  size_t Aout = (size_t)((long)A + s->anchor_delta);
  int oom = 0;
  OrtValue* o0 = out_value(Aout, (size_t)C, &oom);
  OrtValue* o1 = out_value(Aout, 4, &oom);
  OrtValue* o2 = out_value(Aout, 1, &oom);
  if (oom) { ReleaseValue(o0); ReleaseValue(o1); ReleaseValue(o2); return status("fake: %s", "out of memory"); }
  const float* img = x->data;
  size_t plane = (size_t)pw * ph, a = 0;
  for (int l = 0; l < 5; l++) {
    int st = 8 << l;
    for (int gy = 0; gy < gh[l]; gy++)
      for (int gx = 0; gx < gw[l]; gx++, a++) {
        float m[3] = { 0, 0, 0 };
        int y0 = gy * st, x0 = gx * st, cnt = 0;
        for (int y = y0; y < y0 + st && y < ph; y++)
          for (int xx = x0; xx < x0 + st && xx < pw; xx++, cnt++)
            for (int c = 0; c < 3; c++) m[c] += img[c * plane + (size_t)y * pw + xx];
        for (int c = 0; c < 3; c++) m[c] = cnt ? m[c] / (float)cnt : 0.f;
        if (a >= Aout) continue;
        for (int c = 0; c < C; c++)
          o0->data[a * C + c] = (u01(s->seed, l, c, 1) * 4.f - 2.f) * m[c % 3] - 2.5f + 3.f * u01(s->seed, a, c, 2);
        for (int k = 0; k < 4; k++) o1->data[a * 4 + k] = 0.25f + 1.5f * u01(s->seed, a, k, 3) + 0.1f * m[k % 3];
        o2->data[a] = 1.5f * m[1] + 2.f * u01(s->seed, a, 0, 4) - 0.5f;
      }
  }
  for (; a < Aout; a++) {  // anchor_delta > 0: rows the engine must reject
    for (int c = 0; c < C; c++) o0->data[a * C + c] = 0.f;
    for (int k = 0; k < 4; k++) o1->data[a * 4 + k] = 1.f;
    o2->data[a] = 0.f;
  }
  // shape_fault: outputs whose declared shape or element type is not an FCOS head. The buffers keep their real size; the engine
  // must refuse on the declaration alone, before it reads any element.
  switch (s->shape_fault) {
    case 1: o1->dims[2] = 5; break;                  // bbox_regression [1, A, 5]
    case 2: o2->dims[1] = (int64_t)Aout - 1; break;  // bbox_ctrness with one anchor fewer
    case 3: o0->nd = 4; o0->dims[3] = 1; break;      // cls_logits of rank 4
    case 4: o2->dims[2] = 2; break;                  // bbox_ctrness [1, A, 2]
    case 5: o0->dims[0] = 2; break;                  // batch of 2
    case 6: o0->dims[2] = 1 << 20; break;            // absurd class count
    case 7: o1->dims[1] = (int64_t)Aout - 1; break;  // bbox_regression with one anchor fewer
    case 8: o0->type = ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT16; break;  // half the bytes per element
    case 9: o2->type = ONNX_TENSOR_ELEMENT_DATA_TYPE_DOUBLE; break;
    case 10: o0->dims[2] = 4097; break;              // one class over the limit
    default: break;
  }
  outs[0] = o0; outs[1] = o1; outs[2] = o2;
  return NULL;
}

static const OrtApi api = {
  .GetErrorMessage = GetErrorMessage, .ReleaseStatus = ReleaseStatus, .CreateEnv = CreateEnv, .ReleaseEnv = ReleaseEnv,
  .CreateSessionOptions = CreateSessionOptions, .ReleaseSessionOptions = ReleaseSessionOptions,
  .SetSessionGraphOptimizationLevel = SetSessionGraphOptimizationLevel, .SetIntraOpNumThreads = SetIntraOpNumThreads,
  .EnableProfiling = EnableProfiling, .CreateCUDAProviderOptions = CreateCUDAProviderOptions,
  .UpdateCUDAProviderOptions = UpdateCUDAProviderOptions, .ReleaseCUDAProviderOptions = ReleaseCUDAProviderOptions,
  .SessionOptionsAppendExecutionProvider_CUDA_V2 = AppendCuda, .CreateSession = CreateSession,
  .ReleaseSession = ReleaseSession, .CreateMemoryInfo = CreateMemoryInfo, .CreateCpuMemoryInfo = CreateCpuMemoryInfo,
  .ReleaseMemoryInfo = ReleaseMemoryInfo, .CreateTensorWithDataAsOrtValue = CreateTensorWithDataAsOrtValue, .Run = Run,
  .ReleaseValue = ReleaseValue, .GetTensorMutableData = GetTensorMutableData,
  .GetTensorTypeAndShape = GetTensorTypeAndShape, .GetDimensionsCount = GetDimensionsCount,
  .GetTensorElementType = GetTensorElementType, .GetDimensions = GetDimensions,
  .ReleaseTensorTypeAndShapeInfo = ReleaseTensorTypeAndShapeInfo,
};
static const OrtApi* GetApi(uint32_t v) { return v == ORT_API_VERSION ? &api : NULL; }
static const char* GetVersionString(void) { return "fake-1.31.0"; }
static const OrtApiBase base = { GetApi, GetVersionString };
const OrtApiBase* OrtGetApiBase(void) { return &base; }
