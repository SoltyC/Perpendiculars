// Copyright 2026 The Perpendiculars Authors
// SPDX-License-Identifier: Apache-2.0

// Memory ordering for reading the engine's shared framebuffer (a seqlock),
// which Swift has no portable way to express before macOS 15.

#ifndef PERP_ATOMICS_H
#define PERP_ATOMICS_H

#include <stdint.h>

static inline uint64_t perp_load_acquire_u64(const void *p) {
    return __atomic_load_n((const uint64_t *)p, __ATOMIC_ACQUIRE);
}

static inline void perp_fence_acquire(void) {
    __atomic_thread_fence(__ATOMIC_ACQUIRE);
}

#endif
