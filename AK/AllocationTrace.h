/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#ifdef ENABLE_ALLOCATION_TRACING
#    include <AK/kmalloc.h>
#    include <mimalloc.h>
#endif

namespace AK::AllocationTrace {

enum class Origin {
    AK = 0,
    Rust = 1,
};

bool is_requested();
void poll_stop_request();
void finish();

#ifdef ENABLE_ALLOCATION_TRACING
enum class Operation : u8 {
    Allocate,
    Calloc,
    Aligned,
    Reallocate,
    Free,
    Collect,
    End,
};

void record(Operation, HeapPartition, void*, size_t, size_t argument = 0, Origin = Origin::AK);
void* reallocate(HeapPartition, void*, size_t, mi_heap_t*, Origin = Origin::AK);
#endif

}
