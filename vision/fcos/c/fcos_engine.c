// fcos_engine.c: native FCOS detector engine (ONNX Runtime C API + CUDA EP, fp32) with a handle-based C API.
// SPDX-License-Identifier: Apache-2.0 OR MIT
//
// Pipeline per call: host BGR u8 (any row stride) -> pinned staging (rows packed) -> device -> PTX kernel
// hwc_bgr_u8_to_chw_rgb_tvnorm_f32 (torchvision-exact /255, normalize, zero pad to /32) -> ORT Run (backbone+FPN+head,
// device input via IoBinding, outputs to host) -> fcos_postprocess (C). No pointer crosses the API: an engine is a
// u64 id; frames and results are (pointer, length) pairs checked against the declared shape.
// Precision is whatever the ONNX file holds (fp32 here); TF32 conv follows the ORT CUDA EP option `use_tf32`
// (set from FDE_TF32, default 1 to match torch's cudnn.allow_tf32 default).
#include "fcos_engine.h"

#include <dlfcn.h>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#include "fcos_post.h"
#include <onnxruntime_c_api.h>
// The test double tests/fake/onnxruntime_c_api.h has another ABI than ONNX Runtime. Whichever header the include
// path really gives this file, a production object is never built from the double, nor a test from the real one.
#if defined(FCOS_ORT_TEST_DOUBLE) && !defined(FCOS_CPU_TEST_BUILD)
#error "REFUSED: tests/fake test double used as ORT_INCLUDE"
#endif
#if !defined(FCOS_ORT_TEST_DOUBLE) && defined(FCOS_CPU_TEST_BUILD)
#error "REFUSED: a CPU test build needs tests/fake"
#endif

typedef int CUresult;
typedef int CUdevice;
typedef struct CUctx_st* CUcontext;
typedef struct CUmod_st* CUmodule;
typedef struct CUfunc_st* CUfunction;
typedef unsigned long long CUdeviceptr;
CUresult cuInit(unsigned);
CUresult cuDeviceGet(CUdevice*, int);
CUresult cuDevicePrimaryCtxRetain(CUcontext*, CUdevice);
CUresult cuDevicePrimaryCtxRelease_v2(CUdevice);
CUresult cuCtxSetCurrent(CUcontext);
CUresult cuCtxSynchronize(void);
CUresult cuMemAlloc_v2(CUdeviceptr*, size_t);
CUresult cuMemFree_v2(CUdeviceptr);
CUresult cuMemHostAlloc(void**, size_t, unsigned);
CUresult cuMemFreeHost(void*);
CUresult cuMemcpyHtoD_v2(CUdeviceptr, const void*, size_t);
CUresult cuModuleLoadDataEx(CUmodule*, const void*, unsigned, void*, void**);
CUresult cuModuleUnload(CUmodule);
CUresult cuModuleGetFunction(CUfunction*, CUmodule, const char*);
CUresult cuLaunchKernel(CUfunction, unsigned, unsigned, unsigned, unsigned, unsigned, unsigned, unsigned, void*, void**,
                        void**);

static const OrtApi* O;

#define FDE_MAX_CLASSES 4096  // bound on the class dimension read from the model's output shape (README.md)

typedef struct {
  uint64_t id;
  OrtEnv* env;
  OrtSession* sess;
  OrtMemoryInfo *mi_cuda, *mi_cpu;
  CUdevice dev;
  CUcontext ctx;
  CUmodule mod;
  CUfunction k_norm;
  int max_w, max_h, pad_wmax, pad_hmax, num_classes;
  CUdeviceptr d_src, d_in;
  void* h_stage;
  size_t src_cap;
  void* scratch;
  size_t scratch_cap;
  float anchor_sizes[5];
  double last_ms[FDE_NSTAGES];
} engine;

static pthread_mutex_t M = PTHREAD_MUTEX_INITIALIZER;
static engine* E[FDE_MAX_ENGINES];
static uint64_t next_id = 1;
static char last_err[512];

static double now_ms(void) {
  struct timespec t;
  clock_gettime(CLOCK_MONOTONIC, &t);
  return t.tv_sec * 1e3 + t.tv_nsec / 1e6;
}
static int ort(OrtStatus* s) {
  if (!s) return 0;
  snprintf(last_err, sizeof last_err, "ort: %s", O->GetErrorMessage(s));
  O->ReleaseStatus(s);
  return FDE_E_RUNTIME;
}
static int cu(CUresult r, const char* what) {
  if (r == 0) return 0;
  snprintf(last_err, sizeof last_err, "cuda %s: %d", what, r);
  return FDE_E_CUDA;
}
static engine* find(uint64_t id) {
  if (!id) return NULL;
  for (int i = 0; i < FDE_MAX_ENGINES; i++)
    if (E[i] && E[i]->id == id) return E[i];
  return NULL;
}

static void destroy(engine* e) {
  if (!e) return;
  if (e->ctx) cuCtxSetCurrent(e->ctx);
  if (e->sess) O->ReleaseSession(e->sess);
  if (e->mi_cuda) O->ReleaseMemoryInfo(e->mi_cuda);
  if (e->mi_cpu) O->ReleaseMemoryInfo(e->mi_cpu);
  if (e->env) O->ReleaseEnv(e->env);
  if (e->d_src) cuMemFree_v2(e->d_src);
  if (e->d_in) cuMemFree_v2(e->d_in);
  if (e->h_stage) cuMemFreeHost(e->h_stage);
  if (e->mod) cuModuleUnload(e->mod);
  if (e->ctx) cuDevicePrimaryCtxRelease_v2(e->dev);
  free(e->scratch);
  free(e);
}

int fde_open(const uint8_t* model_path, size_t model_len, const uint8_t* ptx, size_t ptx_len, int32_t max_w, int32_t max_h,
             int32_t gpu_mem_mb, uint64_t* out) {
  *out = 0;
  if (!model_len || model_path[model_len - 1] != 0 || memchr(model_path, 0, model_len - 1)) return FDE_E_ARG;
  if (ptx_len < 2 || ptx[ptx_len - 1] != 0 || memchr(ptx, 0, ptx_len - 1)) return FDE_E_ARG;
  if (max_w < 32 || max_h < 32 || max_w > 8192 || max_h > 8192 || gpu_mem_mb < 256) return FDE_E_ARG;
  pthread_mutex_lock(&M);
  int rc = 0, slot = -1;
  for (int i = 0; i < FDE_MAX_ENGINES; i++)
    if (!E[i]) { slot = i; break; }
  engine* e = NULL;
  if (slot < 0) { rc = FDE_E_LIMIT; goto done; }
  if (!O) O = OrtGetApiBase()->GetApi(ORT_API_VERSION);
  if (!O) { snprintf(last_err, sizeof last_err, "ORT API %d unavailable", ORT_API_VERSION); rc = FDE_E_RUNTIME; goto done; }
  e = calloc(1, sizeof *e);
  if (!e) { rc = FDE_E_LIMIT; goto done; }
  if ((rc = cu(cuInit(0), "init"))) goto done;
  if ((rc = cu(cuDeviceGet(&e->dev, 0), "device"))) goto done;
  if ((rc = cu(cuDevicePrimaryCtxRetain(&e->ctx, e->dev), "ctx"))) goto done;
  if ((rc = cu(cuCtxSetCurrent(e->ctx), "ctx current"))) goto done;
  if ((rc = cu(cuModuleLoadDataEx(&e->mod, ptx, 0, NULL, NULL), "ptx"))) goto done;
  if ((rc = cu(cuModuleGetFunction(&e->k_norm, e->mod, "hwc_bgr_u8_to_chw_rgb_tvnorm_f32"), "kernel"))) goto done;
  e->max_w = max_w; e->max_h = max_h;
  e->pad_wmax = (max_w + 31) / 32 * 32; e->pad_hmax = (max_h + 31) / 32 * 32;
  e->src_cap = (size_t)max_w * 3 * max_h;  // packed rows: staging never holds row padding
  if ((rc = cu(cuMemAlloc_v2(&e->d_src, e->src_cap), "alloc src"))) goto done;
  if ((rc = cu(cuMemAlloc_v2(&e->d_in, (size_t)3 * e->pad_wmax * e->pad_hmax * 4), "alloc in"))) goto done;
  if ((rc = cu(cuMemHostAlloc(&e->h_stage, e->src_cap, 0), "pinned"))) goto done;
  if ((rc = ort(O->CreateEnv(ORT_LOGGING_LEVEL_WARNING, "fde", &e->env)))) goto done;
  OrtSessionOptions* so = NULL;
  if ((rc = ort(O->CreateSessionOptions(&so)))) goto done;
  {
    const char* g = getenv("FDE_GRAPH_OPT");
    GraphOptimizationLevel lvl = !g ? ORT_ENABLE_ALL : g[0] == '0' ? ORT_DISABLE_ALL : g[0] == '1' ? ORT_ENABLE_BASIC
                                 : g[0] == '2' ? ORT_ENABLE_EXTENDED : ORT_ENABLE_ALL;
    if ((rc = ort(O->SetSessionGraphOptimizationLevel(so, lvl)))) { O->ReleaseSessionOptions(so); goto done; }
  }
  if ((rc = ort(O->SetIntraOpNumThreads(so, 2)))) { O->ReleaseSessionOptions(so); goto done; }
  OrtCUDAProviderOptionsV2* co = NULL;
  if ((rc = ort(O->CreateCUDAProviderOptions(&co)))) { O->ReleaseSessionOptions(so); goto done; }
  char mem[32];
  snprintf(mem, sizeof mem, "%lld", (long long)gpu_mem_mb << 20);
  const char* tf32 = getenv("FDE_TF32") ? getenv("FDE_TF32") : "1";
  const char* algo = getenv("FDE_CONV_ALGO") ? getenv("FDE_CONV_ALGO") : "HEURISTIC";
  const char* keys[] = { "device_id", "gpu_mem_limit", "arena_extend_strategy", "cudnn_conv_algo_search", "use_tf32",
                         "do_copy_in_default_stream" };
  const char* vals[] = { "0", mem, "kSameAsRequested", algo, tf32, "1" };
  rc = ort(O->UpdateCUDAProviderOptions(co, keys, vals, 6));
  if (!rc) rc = ort(O->SessionOptionsAppendExecutionProvider_CUDA_V2(so, co));
  O->ReleaseCUDAProviderOptions(co);
  if (!rc && getenv("FDE_PROFILE_PREFIX")) rc = ort(O->EnableProfiling(so, getenv("FDE_PROFILE_PREFIX")));
  if (!rc) rc = ort(O->CreateSession(e->env, (const char*)model_path, so, &e->sess));
  O->ReleaseSessionOptions(so);
  if (rc) goto done;
  if ((rc = ort(O->CreateMemoryInfo("Cuda", OrtArenaAllocator, 0, OrtMemTypeDefault, &e->mi_cuda)))) goto done;
  if ((rc = ort(O->CreateCpuMemoryInfo(OrtArenaAllocator, OrtMemTypeDefault, &e->mi_cpu)))) goto done;
  for (int i = 0; i < 5; i++) e->anchor_sizes[i] = (float)(8 << i);
  e->num_classes = 0;  // learned from the first run's output shape
  e->id = next_id++;
  E[slot] = e;
  *out = e->id;
  e = NULL;
done:
  if (e) destroy(e);
  pthread_mutex_unlock(&M);
  return rc;
}

int fde_close(uint64_t id) {
  pthread_mutex_lock(&M);
  int rc = FDE_E_HANDLE;
  for (int i = 0; i < FDE_MAX_ENGINES; i++)
    if (E[i] && E[i]->id == id) { destroy(E[i]); E[i] = NULL; rc = 0; break; }
  pthread_mutex_unlock(&M);
  return rc;
}

// Data pointer and shape of one output, which must be float32 [1, anchors, last]. Every status is checked: on failure
// nothing is left allocated and *data is not to be used.
static int out_tensor(OrtValue* v, const char* name, float** data, int64_t* anchors, int64_t* last) {
  OrtTensorTypeAndShapeInfo* ti = NULL;
  size_t rank = 0;
  int64_t dims[3] = { 0, 0, 0 };
  ONNXTensorElementDataType type = ONNX_TENSOR_ELEMENT_DATA_TYPE_UNDEFINED;
  int rc = ort(O->GetTensorMutableData(v, (void**)data));
  if (!rc) rc = ort(O->GetTensorTypeAndShape(v, &ti));
  if (!rc) rc = ort(O->GetTensorElementType(ti, &type));
  if (!rc && type != ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT) {
    snprintf(last_err, sizeof last_err, "output %s has element type %d, want float32", name, (int)type);
    rc = FDE_E_RUNTIME;
  }
  if (!rc) rc = ort(O->GetDimensionsCount(ti, &rank));
  if (!rc && rank != 3) {
    snprintf(last_err, sizeof last_err, "output %s has rank %zu, want 3", name, rank);
    rc = FDE_E_RUNTIME;
  }
  if (!rc) rc = ort(O->GetDimensions(ti, dims, 3));
  if (ti) O->ReleaseTensorTypeAndShapeInfo(ti);
  if (!rc && (dims[0] != 1 || dims[1] < 1 || dims[2] < 1)) {
    snprintf(last_err, sizeof last_err, "output %s has shape [%lld, %lld, %lld]", name, (long long)dims[0],
             (long long)dims[1], (long long)dims[2]);
    rc = FDE_E_RUNTIME;
  }
  *anchors = dims[1];
  *last = dims[2];
  return rc;
}

// out: n * 5 floats (x1, y1, x2, y2, score); labels into out_labels (n). Returns n >= 0 or < 0 error.
// A frame is refused by its width and height only: rows are packed on the way to staging, so any row stride that
// the caller's buffer really holds is accepted, including at the engine's maximum size.
int fde_detect(uint64_t id, const uint8_t* frame, size_t frame_len, int32_t w, int32_t h, int32_t stride,
               float score_thresh, float* out, size_t out_len, int32_t* out_labels, size_t labels_len) {
  if (w < 1 || h < 1 || stride < 3 * (int64_t)w) return FDE_E_ARG;
  uint64_t need = (uint64_t)stride * (h - 1) + (uint64_t)w * 3;
  if (need > frame_len) return FDE_E_SIZE;
  if (!(score_thresh >= 0.f && score_thresh < 1.f)) return FDE_E_ARG;
  pthread_mutex_lock(&M);
  engine* e = find(id);
  int rc = 0;
  if (!e) { rc = FDE_E_HANDLE; goto out; }
  if (w > e->max_w || h > e->max_h) { rc = FDE_E_SIZE; goto out; }
  double t0 = now_ms();
  if ((rc = cu(cuCtxSetCurrent(e->ctx), "ctx current"))) goto out;
  size_t row = (size_t)w * 3, packed = row * (size_t)h;  // <= src_cap because w <= max_w and h <= max_h
  if ((size_t)stride == row) memcpy(e->h_stage, frame, packed);
  else
    for (int y = 0; y < h; y++) memcpy((uint8_t*)e->h_stage + (size_t)y * row, frame + (size_t)y * (size_t)stride, row);
  double t1 = now_ms();
  if ((rc = cu(cuMemcpyHtoD_v2(e->d_src, e->h_stage, packed), "h2d"))) goto out;
  unsigned pw = (unsigned)((w + 31) / 32 * 32), ph = (unsigned)((h + 31) / 32 * 32);
  unsigned uw = w, uh = h, us = (unsigned)row;
  // ImageNet mean/std as torch.as_tensor(list, float32): float literals round the same way
  float m0 = 0.485f, m1 = 0.456f, m2 = 0.406f, s0 = 0.229f, s1 = 0.224f, s2 = 0.225f;
  void* args[] = { &e->d_src, &uw, &uh, &us, &pw, &ph, &m0, &m1, &m2, &s0, &s1, &s2, &e->d_in };
  if ((rc = cu(cuLaunchKernel(e->k_norm, (pw + 31) / 32, (ph + 7) / 8, 1, 32, 8, 1, 0, NULL, args, NULL), "launch"))) goto out;
  if ((rc = cu(cuCtxSynchronize(), "sync pre"))) goto out;
  double t2 = now_ms();
  int64_t shape[4] = { 1, 3, ph, pw };
  OrtValue* in = NULL;
  OrtValue* outs[3] = { 0 };
  const char* in_names[] = { "images" };
  const char* out_names[] = { "cls_logits", "bbox_regression", "bbox_ctrness" };
  if ((rc = ort(O->CreateTensorWithDataAsOrtValue(e->mi_cuda, (void*)e->d_in, (size_t)3 * pw * ph * 4, shape, 4,
                                                  ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT, &in)))) goto out;
  rc = ort(O->Run(e->sess, NULL, in_names, (const OrtValue* const*)&in, 1, out_names, 3, outs));
  O->ReleaseValue(in);
  if (rc) goto out;
  double t3 = now_ms();
  float *cls = NULL, *reg = NULL, *ctr = NULL;
  int64_t n_cls = 0, n_reg = 0, n_ctr = 0, c_cls = 0, c_reg = 0, c_ctr = 0;
  rc = out_tensor(outs[0], out_names[0], &cls, &n_cls, &c_cls);
  if (!rc) rc = out_tensor(outs[1], out_names[1], &reg, &n_reg, &c_reg);
  if (!rc) rc = out_tensor(outs[2], out_names[2], &ctr, &n_ctr, &c_ctr);
  if (!rc && (c_cls > FDE_MAX_CLASSES || c_reg != 4 || c_ctr != 1 || n_reg != n_cls || n_ctr != n_cls)) {
    snprintf(last_err, sizeof last_err, "model outputs [%lld, %lld] [%lld, %lld] [%lld, %lld] are not FCOS heads",
             (long long)n_cls, (long long)c_cls, (long long)n_reg, (long long)c_reg, (long long)n_ctr, (long long)c_ctr);
    rc = FDE_E_RUNTIME;
  }
  if (rc) {
    for (int i = 0; i < 3; i++) O->ReleaseValue(outs[i]);
    goto out;
  }
  int C = (int)c_cls;
  fcos_levels lv = { .n = 5, .pad_h = (int)ph, .pad_w = (int)pw };
  int gh = ph, gw = pw;
  for (int l = 0; l < 5; l++) {
    // ResNet-FPN P3..P7 grid sizes: P3 = /8 (conv strides round up), then each extra level halves rounding up
    if (l == 0) { gh = (ph + 7) / 8; gw = (pw + 7) / 8; } else { gh = (gh + 1) / 2; gw = (gw + 1) / 2; }
    lv.h[l] = gh; lv.w[l] = gw; lv.anchor_size[l] = e->anchor_sizes[l];
  }
  size_t total = 0;
  for (int l = 0; l < 5; l++) total += (size_t)lv.h[l] * lv.w[l];
  if ((int64_t)total != n_cls) {
    snprintf(last_err, sizeof last_err, "anchor count %zu != model output %lld", total, (long long)n_cls);
    rc = FDE_E_RUNTIME;
  } else {
    size_t sb = fcos_post_scratch_bytes(&lv, C);
    if (sb > e->scratch_cap) { free(e->scratch); e->scratch = malloc(sb); e->scratch_cap = e->scratch ? sb : 0; }
    fcos_params p = { .score_thresh = score_thresh, .nms_thresh = 0.45f, .topk = 1000, .max_det = 100, .image_h = h, .image_w = w };
    fcos_det dets[100];
    int n = e->scratch ? fcos_postprocess(cls, reg, ctr, &lv, C, &p, e->scratch, e->scratch_cap, dets, 100) : FDE_E_LIMIT;
    if (n < 0) rc = FDE_E_RUNTIME;
    else if ((size_t)n * 5 > out_len || (size_t)n > labels_len) rc = FDE_E_SIZE;
    else {
      for (int i = 0; i < n; i++) {
        out[i * 5] = dets[i].x1; out[i * 5 + 1] = dets[i].y1; out[i * 5 + 2] = dets[i].x2; out[i * 5 + 3] = dets[i].y2;
        out[i * 5 + 4] = dets[i].score; out_labels[i] = dets[i].label;
      }
      rc = n;
    }
  }
  for (int i = 0; i < 3; i++) O->ReleaseValue(outs[i]);
  double t4 = now_ms();
  e->last_ms[0] = t1 - t0; e->last_ms[1] = t2 - t1; e->last_ms[2] = t3 - t2; e->last_ms[3] = t4 - t3; e->last_ms[4] = t4 - t0;
out:
  pthread_mutex_unlock(&M);
  return rc;
}

int fde_last_timing(uint64_t id, double* ms, size_t n) {
  pthread_mutex_lock(&M);
  engine* e = find(id);
  int rc = e ? 0 : FDE_E_HANDLE;
  if (e) for (size_t i = 0; i < n && i < FDE_NSTAGES; i++) ms[i] = e->last_ms[i];
  pthread_mutex_unlock(&M);
  return rc;
}

size_t fde_last_error(uint8_t* out, size_t len) {
  pthread_mutex_lock(&M);
  size_t n = strnlen(last_err, sizeof last_err);
  if (n > len) n = len;
  memcpy(out, last_err, n);
  pthread_mutex_unlock(&M);
  return n;
}
