// Control interface of the CPU test double for ONNX Runtime + the CUDA driver API (tests/fake/fake_gpu.c).
// SPDX-License-Identifier: Apache-2.0 OR MIT
#pragma once
#include <stddef.h>
#include <stdint.h>

// Resource kinds whose live counts the fake tracks (created minus released).
enum {
  FK_CTX,     // primary context retains
  FK_MOD,     // loaded modules
  FK_DMEM,    // device allocations
  FK_HOST,    // pinned host allocations
  FK_ENV, FK_SO, FK_CUOPT, FK_SESS, FK_MI, FK_VAL, FK_TI, FK_STATUS,
  FK_NKINDS
};
const char* fk_kind_name(int kind);
long fk_live(int kind);
long fk_live_total(void);

// Fault injection. Only calls whose failure c/fcos_engine.c checks are "injectable" (see fk_injectable_names);
// calls whose return value the engine ignores are listed by fk_unchecked_names and are injected only by name.
void fk_arm_seq(long k);                   // the k-th injectable call from now fails (k >= 1); 0 disarms
void fk_arm_name(const char* name, long nth); // the nth call of `name` from now fails; NULL disarms
const char* fk_fired(void);                // the call that was failed since the last arm, or NULL
const char* fk_injectable_names(void);
const char* fk_unchecked_names(void);
// FK_FAIL="name:nth" in the environment arms fk_arm_name at the first fake call (for drivers that cannot call the
// control interface, such as the Rattle lifecycle driver).

long fk_calls(const char* name);           // calls of `name` since process start
long fk_violations(void);                  // contract violations the fake detected (bad handles, bounds, ...)
const char* fk_last_violation(void);
const char* fk_cuda_option(const char* key); // last value the engine passed to UpdateCUDAProviderOptions, or NULL
long fk_reap_statuses(void);               // frees statuses still live (ones the engine dropped); returns how many
