// SPDX-License-Identifier: Apache-2.0 OR MIT
#pragma once
#include <stddef.h>
#include <stdint.h>
#define RCU_OK 0
#define RCU_E_NO_DRIVER 1  // libcuda.so.1 absent or incomplete
#define RCU_E_NO_DEVICE 2  // cuInit says no device, or ordinal out of range
#define RCU_E_HANDLE 3     // id names no live handle of that kind
#define RCU_E_SIZE 4       // size/offset/shape exceeds a buffer or the cap
#define RCU_E_ARG 5        // malformed argument (empty frame, stride < 3w, bad PTX, aliasing)
#define RCU_E_LIMIT 6      // handle table full
#define RCU_E_CUDA 7       // driver returned an error: see rcu_last_cuda_error
#define RCU_E_PTX 8        // the driver cannot load this PTX here (ISA too new for the driver, target above the GPU, invalid PTX): see rcu_last_cuda_error and rcu_last_jit_log
#define RCU_MAX_HANDLES 256
#define RCU_MAX_BUFFER (1ull << 30)
int rcu_open(int32_t ordinal, uint64_t* device);
int rcu_driver_version(int32_t* version);
size_t rcu_device_name(uint64_t device, uint8_t* out, size_t out_len);
int rcu_device_info(uint64_t device, int32_t* cc_major, int32_t* cc_minor, uint64_t* total_bytes);
int rcu_close(uint64_t device);
int rcu_buffer_alloc(uint64_t device, uint64_t bytes, uint64_t* buffer);
int rcu_buffer_free(uint64_t buffer);
int rcu_buffer_write(uint64_t buffer, uint64_t offset, const uint8_t* src, size_t len);
int rcu_buffer_read(uint64_t buffer, uint64_t offset, uint8_t* dst, size_t len);
int rcu_module_load(uint64_t device, const uint8_t* ptx, size_t len, uint64_t* module);
int rcu_bgr_to_chw_rgb_u8(uint64_t module, uint64_t src, uint32_t w, uint32_t h, uint32_t stride, uint64_t dst);
int rcu_bgr_to_chw_rgb_f32(uint64_t module, uint64_t src, uint32_t w, uint32_t h, uint32_t stride,
                           const uint32_t* scale_bias_bits, size_t n, uint64_t dst);
int rcu_last_cuda_error(void);
size_t rcu_last_jit_log(uint8_t* out, size_t len);
