/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AllocationTrace.h>
#include <AK/kmalloc.h>
#include <RustFFI.h>
#include <stdio.h>

static_assert(REPLAY_PARTITION_COUNT == static_cast<u8>(HeapPartition::Count));

// Call the same allocator, heap selection and collection code as the browser.
extern "C" {

void* replay_allocate(u8 partition, size_t size, size_t alignment)
{
    auto heap = static_cast<HeapPartition>(partition);
    if (alignment)
        return ak_kmalloc_aligned(heap, size, alignment);
    return ak_kmalloc(heap, size);
}

void* replay_calloc(u8 partition, size_t size)
{
    return ak_kcalloc(static_cast<HeapPartition>(partition), 1, size);
}

void* replay_reallocate(u8 partition, void* pointer, size_t size)
{
    return ak_krealloc(static_cast<HeapPartition>(partition), pointer, size);
}

void replay_free(void* pointer)
{
    ak_kfree(pointer);
}

size_t replay_usable_size(void const* pointer, size_t requested_size)
{
    return ak_kmalloc_usable_size(pointer, requested_size);
}

void replay_collect(bool force)
{
    ak_kmalloc_collect(force ? HeapCollection::Force : HeapCollection::Idle);
}
}

int main(int argc, char** argv)
{
    if (argc != 3) {
        fprintf(stderr, "Usage: %s <inspect|time|footprint|fragmentation> FILE\n", argv[0]);
        return 1;
    }
    if (AK::AllocationTrace::is_requested()) {
        fputs("Unset LADYBIRD_ALLOC_TRACE_DIR before replaying a trace.\n", stderr);
        return 1;
    }
    return replay_allocations(argv[1], argv[2]);
}
