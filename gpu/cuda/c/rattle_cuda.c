// rattle_cuda.c: a narrow CUDA Driver API adapter for Rattle (and any C caller).
// SPDX-License-Identifier: Apache-2.0 OR MIT
//
// Contract (what docs/TRUST.md lists as this package's foreign assumptions):
// - No CUDA pointer or context crosses the boundary. A device, buffer or module is a HANDLE
//   ID (u64, never 0, never reused within a process) issued here. Every function looks the id
//   up in a registry under one mutex and returns RCU_E_HANDLE for an id that is not live.
// - Host memory is passed as (pointer, length) pairs; every read or write is bounds-checked
//   against both the host length and the device buffer size before the driver is called.
// - Every function that touches the device makes the device's primary context current on the
//   calling thread and synchronizes the stream before it returns, so a caller never observes
//   asynchronous state, and device buffers outlive no call that uses them.
// - Shapes: width, height, stride are u32; all products are computed in u64 and checked
//   against buffer sizes and RCU_MAX_BUFFER before any launch.
// - libcuda.so.1 is loaded with dlopen at rcu_open, so an image built here runs (and reports
//   RCU_E_NO_DRIVER) on a host with no NVIDIA driver.
#include <dlfcn.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

#include "rattle_cuda.h"

// ---- the few driver types and entry points we use (CUDA 12/13 driver ABI) ----
typedef int CUresult;
typedef int CUdevice;
typedef struct CUctx_st* CUcontext;
typedef struct CUmod_st* CUmodule;
typedef struct CUfunc_st* CUfunction;
typedef struct CUstream_st* CUstream;
typedef unsigned long long CUdeviceptr;
#define CUDA_SUCCESS 0
#define CUDA_ERROR_NO_DEVICE 100

static struct {
  void* lib;
  CUresult (*cuInit)(unsigned);
  CUresult (*cuDriverGetVersion)(int*);
  CUresult (*cuDeviceGetCount)(int*);
  CUresult (*cuDeviceGet)(CUdevice*, int);
  CUresult (*cuDeviceGetName)(char*, int, CUdevice);
  CUresult (*cuDeviceTotalMem)(size_t*, CUdevice);
  CUresult (*cuDeviceGetAttribute)(int*, int, CUdevice);
  CUresult (*cuDevicePrimaryCtxRetain)(CUcontext*, CUdevice);
  CUresult (*cuDevicePrimaryCtxRelease)(CUdevice);
  CUresult (*cuCtxSetCurrent)(CUcontext);
  CUresult (*cuCtxSynchronize)(void);
  CUresult (*cuMemAlloc)(CUdeviceptr*, size_t);
  CUresult (*cuMemFree)(CUdeviceptr);
  CUresult (*cuMemcpyHtoD)(CUdeviceptr, const void*, size_t);
  CUresult (*cuMemcpyDtoH)(void*, CUdeviceptr, size_t);
  CUresult (*cuModuleLoadDataEx)(CUmodule*, const void*, unsigned, void*, void**);
  CUresult (*cuModuleUnload)(CUmodule);
  CUresult (*cuModuleGetFunction)(CUfunction*, CUmodule, const char*);
  CUresult (*cuLaunchKernel)(CUfunction, unsigned, unsigned, unsigned, unsigned, unsigned, unsigned,
                             unsigned, CUstream, void**, void**);
} D;

enum kind { K_FREE = 0, K_DEVICE, K_BUFFER, K_MODULE };
typedef struct {
  uint64_t id;
  int kind;
  uint64_t device;  // owning device id (buffers, modules)
  CUdevice dev;     // K_DEVICE
  CUcontext ctx;    // K_DEVICE
  CUdeviceptr ptr;  // K_BUFFER
  uint64_t bytes;   // K_BUFFER
  CUmodule mod;     // K_MODULE
  CUfunction f_u8, f_f32;
} slot;

static pthread_mutex_t M = PTHREAD_MUTEX_INITIALIZER;
static slot S[RCU_MAX_HANDLES];
static uint64_t next_id = 1;
static int last_cu = 0;  // last raw CUresult, for diagnostics only
static char jit_log[4096];  // JIT error log of the last module load (under M)

static slot* find(uint64_t id, int kind) {
  if (id == 0) return NULL;
  for (int i = 0; i < RCU_MAX_HANDLES; i++)
    if (S[i].kind == kind && S[i].id == id) return &S[i];
  return NULL;
}
static slot* fresh(int kind) {
  for (int i = 0; i < RCU_MAX_HANDLES; i++)
    if (S[i].kind == K_FREE) { memset(&S[i], 0, sizeof S[i]); S[i].kind = kind; S[i].id = next_id++; return &S[i]; }
  return NULL;
}
static int cu(CUresult r) { last_cu = r; return r == CUDA_SUCCESS ? RCU_OK : RCU_E_CUDA; }
static int current(uint64_t device) {
  slot* d = find(device, K_DEVICE);
  if (!d) return RCU_E_HANDLE;
  return cu(D.cuCtxSetCurrent(d->ctx));
}

static int load_driver(void) {
  if (D.lib) return RCU_OK;
  void* l = dlopen("libcuda.so.1", RTLD_NOW | RTLD_LOCAL);
  if (!l) return RCU_E_NO_DRIVER;
#define SYM(n, v) do { *(void**)&D.n = dlsym(l, v); if (!D.n) { dlclose(l); memset(&D, 0, sizeof D); return RCU_E_NO_DRIVER; } } while (0)
  SYM(cuInit, "cuInit"); SYM(cuDriverGetVersion, "cuDriverGetVersion");
  SYM(cuDeviceGetCount, "cuDeviceGetCount"); SYM(cuDeviceGet, "cuDeviceGet");
  SYM(cuDeviceGetName, "cuDeviceGetName"); SYM(cuDeviceTotalMem, "cuDeviceTotalMem_v2");
  SYM(cuDeviceGetAttribute, "cuDeviceGetAttribute");
  SYM(cuDevicePrimaryCtxRetain, "cuDevicePrimaryCtxRetain");
  SYM(cuDevicePrimaryCtxRelease, "cuDevicePrimaryCtxRelease_v2");
  SYM(cuCtxSetCurrent, "cuCtxSetCurrent"); SYM(cuCtxSynchronize, "cuCtxSynchronize");
  SYM(cuMemAlloc, "cuMemAlloc_v2"); SYM(cuMemFree, "cuMemFree_v2");
  SYM(cuMemcpyHtoD, "cuMemcpyHtoD_v2"); SYM(cuMemcpyDtoH, "cuMemcpyDtoH_v2");
  SYM(cuModuleLoadDataEx, "cuModuleLoadDataEx"); SYM(cuModuleUnload, "cuModuleUnload");
  SYM(cuModuleGetFunction, "cuModuleGetFunction"); SYM(cuLaunchKernel, "cuLaunchKernel");
#undef SYM
  D.lib = l;
  return RCU_OK;
}

int rcu_open(int32_t ordinal, uint64_t* device) {
  *device = 0;
  pthread_mutex_lock(&M);
  int rc = load_driver();
  if (rc) goto done;
  CUresult r = D.cuInit(0);
  if (r == CUDA_ERROR_NO_DEVICE) { last_cu = r; rc = RCU_E_NO_DEVICE; goto done; }
  if ((rc = cu(r))) goto done;
  int n = 0;
  if ((rc = cu(D.cuDeviceGetCount(&n)))) goto done;
  if (ordinal < 0 || ordinal >= n) { rc = RCU_E_NO_DEVICE; goto done; }
  slot* s = fresh(K_DEVICE);
  if (!s) { rc = RCU_E_LIMIT; goto done; }
  if ((rc = cu(D.cuDeviceGet(&s->dev, ordinal))) || (rc = cu(D.cuDevicePrimaryCtxRetain(&s->ctx, s->dev)))) {
    s->kind = K_FREE; goto done;
  }
  *device = s->id;
done:
  pthread_mutex_unlock(&M);
  return rc;
}

int rcu_driver_version(int32_t* version) {
  *version = 0;
  pthread_mutex_lock(&M);
  int rc = load_driver();
  if (!rc) { int v = 0; rc = cu(D.cuDriverGetVersion(&v)); *version = v; }
  pthread_mutex_unlock(&M);
  return rc;
}

size_t rcu_device_name(uint64_t device, uint8_t* out, size_t out_len) {
  pthread_mutex_lock(&M);
  size_t n = 0;
  slot* d = find(device, K_DEVICE);
  char name[256];
  if (d && D.cuDeviceGetName(name, sizeof name, d->dev) == CUDA_SUCCESS) {
    n = strnlen(name, sizeof name);
    if (n > out_len) n = out_len;
    if (n) memcpy(out, name, n);
  }
  pthread_mutex_unlock(&M);
  return n;
}

int rcu_device_info(uint64_t device, int32_t* cc_major, int32_t* cc_minor, uint64_t* total_bytes) {
  *cc_major = *cc_minor = 0; *total_bytes = 0;
  pthread_mutex_lock(&M);
  int rc = RCU_E_HANDLE;
  slot* d = find(device, K_DEVICE);
  if (d) {
    int a = 0, b = 0; size_t t = 0;
    if (!(rc = cu(D.cuDeviceGetAttribute(&a, 75, d->dev))) && !(rc = cu(D.cuDeviceGetAttribute(&b, 76, d->dev))) &&
        !(rc = cu(D.cuDeviceTotalMem(&t, d->dev)))) { *cc_major = a; *cc_minor = b; *total_bytes = t; }
  }
  pthread_mutex_unlock(&M);
  return rc;
}

int rcu_close(uint64_t device) {
  pthread_mutex_lock(&M);
  int rc = RCU_E_HANDLE;
  slot* d = find(device, K_DEVICE);
  if (d) {
    D.cuCtxSetCurrent(d->ctx);
    // release everything the device still owns, then the context
    for (int i = 0; i < RCU_MAX_HANDLES; i++) {
      if (S[i].kind == K_BUFFER && S[i].device == device) { D.cuMemFree(S[i].ptr); S[i].kind = K_FREE; }
      if (S[i].kind == K_MODULE && S[i].device == device) { D.cuModuleUnload(S[i].mod); S[i].kind = K_FREE; }
    }
    D.cuCtxSetCurrent(NULL);
    rc = cu(D.cuDevicePrimaryCtxRelease(d->dev));
    d->kind = K_FREE;
  }
  pthread_mutex_unlock(&M);
  return rc;
}

int rcu_buffer_alloc(uint64_t device, uint64_t bytes, uint64_t* buffer) {
  *buffer = 0;
  if (bytes == 0 || bytes > RCU_MAX_BUFFER) return RCU_E_SIZE;
  pthread_mutex_lock(&M);
  int rc = current(device);
  if (!rc) {
    slot* s = fresh(K_BUFFER);
    if (!s) rc = RCU_E_LIMIT;
    else if ((rc = cu(D.cuMemAlloc(&s->ptr, bytes)))) s->kind = K_FREE;
    else { s->bytes = bytes; s->device = device; *buffer = s->id; }
  }
  pthread_mutex_unlock(&M);
  return rc;
}

int rcu_buffer_free(uint64_t buffer) {
  pthread_mutex_lock(&M);
  int rc = RCU_E_HANDLE;
  slot* b = find(buffer, K_BUFFER);
  if (b && !(rc = current(b->device))) { rc = cu(D.cuMemFree(b->ptr)); b->kind = K_FREE; }
  pthread_mutex_unlock(&M);
  return rc;
}

static int range_ok(const slot* b, uint64_t offset, uint64_t len) {
  return offset <= b->bytes && len <= b->bytes - offset;
}

int rcu_buffer_write(uint64_t buffer, uint64_t offset, const uint8_t* src, size_t len) {
  pthread_mutex_lock(&M);
  int rc = RCU_E_HANDLE;
  slot* b = find(buffer, K_BUFFER);
  if (b) {
    if (!range_ok(b, offset, len)) rc = RCU_E_SIZE;
    else if (len == 0) rc = RCU_OK;
    else if (!(rc = current(b->device))) rc = cu(D.cuMemcpyHtoD(b->ptr + offset, src, len));
  }
  pthread_mutex_unlock(&M);
  return rc;
}

int rcu_buffer_read(uint64_t buffer, uint64_t offset, uint8_t* dst, size_t len) {
  pthread_mutex_lock(&M);
  int rc = RCU_E_HANDLE;
  slot* b = find(buffer, K_BUFFER);
  if (b) {
    if (!range_ok(b, offset, len)) rc = RCU_E_SIZE;
    else if (len == 0) rc = RCU_OK;
    else if (!(rc = current(b->device))) rc = cu(D.cuMemcpyDtoH(dst, b->ptr + offset, len));
  }
  pthread_mutex_unlock(&M);
  return rc;
}

int rcu_module_load(uint64_t device, const uint8_t* ptx, size_t len, uint64_t* module) {
  *module = 0;
  // PTX must be NUL-terminated text with exactly one NUL, at the end.
  if (len < 2 || len > (1u << 24) || ptx[len - 1] != 0 || memchr(ptx, 0, len - 1)) return RCU_E_ARG;
  pthread_mutex_lock(&M);
  int rc = current(device);
  if (!rc) {
    slot* s = fresh(K_MODULE);
    if (!s) {
      rc = RCU_E_LIMIT;
    } else {
      // JIT error log (CU_JIT_ERROR_LOG_BUFFER = 5, CU_JIT_ERROR_LOG_BUFFER_SIZE_BYTES = 6).
      int opt[2] = {5, 6};
      void* val[2] = {jit_log, (void*)(uintptr_t)sizeof jit_log};
      jit_log[0] = 0;
      CUresult r = D.cuModuleLoadDataEx(&s->mod, ptx, 2, (void*)opt, val);
      jit_log[sizeof jit_log - 1] = 0;
      rc = cu(r);
      // 209 NO_BINARY_FOR_GPU, 218 INVALID_PTX, 221 JIT_COMPILER_NOT_FOUND, 222 UNSUPPORTED_PTX_VERSION, 300 INVALID_SOURCE
      if (rc && (r == 209 || r == 218 || r == 221 || r == 222 || r == 300)) rc = RCU_E_PTX;
      if (rc) {
        s->kind = K_FREE;
      } else if ((rc = cu(D.cuModuleGetFunction(&s->f_u8, s->mod, "hwc_bgr_u8_to_chw_rgb_u8"))) ||
                 (rc = cu(D.cuModuleGetFunction(&s->f_f32, s->mod, "hwc_bgr_u8_to_chw_rgb_f32")))) {
        D.cuModuleUnload(s->mod);
        s->kind = K_FREE;
      } else {
        s->device = device;
        *module = s->id;
      }
    }
  }
  pthread_mutex_unlock(&M);
  return rc;
}

// Shape check shared by both layouts. All arithmetic in u64.
static int layout_check(const slot* src, const slot* dst, uint32_t w, uint32_t h, uint32_t stride, uint64_t elem) {
  if (w == 0 || h == 0) return RCU_E_ARG;
  if ((uint64_t)w * 3u > stride) return RCU_E_ARG;
  uint64_t need_src = (uint64_t)stride * (h - 1) + (uint64_t)w * 3u;
  uint64_t need_dst = (uint64_t)w * h * 3u * elem;
  if (need_src > src->bytes || need_dst > dst->bytes) return RCU_E_SIZE;
  return RCU_OK;
}

static int launch(uint64_t module, uint64_t src_id, uint64_t dst_id, uint32_t w, uint32_t h, uint32_t stride,
                  int f32, const float* sb) {
  pthread_mutex_lock(&M);
  int rc = RCU_E_HANDLE;
  slot *m = find(module, K_MODULE), *s = find(src_id, K_BUFFER), *d = find(dst_id, K_BUFFER);
  if (m && s && d) {
    if (s->device != m->device || d->device != m->device) rc = RCU_E_ARG;
    else if (src_id == dst_id) rc = RCU_E_ARG;  // kernels assume no aliasing (__restrict__)
    else if (!(rc = layout_check(s, d, w, h, stride, f32 ? 4 : 1)) && !(rc = current(m->device))) {
      unsigned bx = 32, by = 8, gx = (w + bx - 1) / bx, gy = (h + by - 1) / by;
      if (f32) {
        float s0 = sb[0], s1 = sb[1], s2 = sb[2], b0 = sb[3], b1 = sb[4], b2 = sb[5];
        void* a[] = { &s->ptr, &w, &h, &stride, &s0, &s1, &s2, &b0, &b1, &b2, &d->ptr };
        rc = cu(D.cuLaunchKernel(m->f_f32, gx, gy, 1, bx, by, 1, 0, NULL, a, NULL));
      } else {
        void* a[] = { &s->ptr, &w, &h, &stride, &d->ptr };
        rc = cu(D.cuLaunchKernel(m->f_u8, gx, gy, 1, bx, by, 1, 0, NULL, a, NULL));
      }
      if (!rc) rc = cu(D.cuCtxSynchronize());
    }
  }
  pthread_mutex_unlock(&M);
  return rc;
}

int rcu_bgr_to_chw_rgb_u8(uint64_t module, uint64_t src, uint32_t w, uint32_t h, uint32_t stride, uint64_t dst) {
  return launch(module, src, dst, w, h, stride, 0, NULL);
}

int rcu_bgr_to_chw_rgb_f32(uint64_t module, uint64_t src, uint32_t w, uint32_t h, uint32_t stride,
                           const uint32_t* scale_bias_bits, size_t n, uint64_t dst) {
  if (n != 6) return RCU_E_ARG;
  float sb[6];
  memcpy(sb, scale_bias_bits, sizeof sb);  // f32 passed as raw bits: no float crosses the ABI
  return launch(module, src, dst, w, h, stride, 1, sb);
}

int rcu_last_cuda_error(void) { return last_cu; }

size_t rcu_last_jit_log(uint8_t* out, size_t len) {
  pthread_mutex_lock(&M);
  size_t n = strnlen(jit_log, sizeof jit_log);
  if (n > len) n = len;
  memcpy(out, jit_log, n);
  pthread_mutex_unlock(&M);
  return n;
}
