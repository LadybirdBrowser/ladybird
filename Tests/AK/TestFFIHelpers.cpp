/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/FFIHelpers.h>
#include <AK/kmalloc.h>
#include <LibTest/TestCase.h>
#include <LibThreading/Thread.h>

TEST_CASE(process_heap_and_ak_can_exchange_allocations)
{
    for (u8 domain = 0; domain < to_underlying(HeapPartition::Count); ++domain) {
        auto* pointer = static_cast<u8*>(ak_kcalloc(static_cast<HeapPartition>(domain), 31, 1));
        VERIFY(pointer);
        for (size_t i = 0; i < 31; ++i)
            EXPECT_EQ(pointer[i], 0);
        __builtin_memset(pointer, 0x5a, 31);
        auto* grown = static_cast<u8*>(ladybird_heap_realloc(domain, pointer, 127));
        VERIFY(grown);
        EXPECT(ak_kmalloc_usable_size(grown, 127) >= 127);
        for (size_t i = 0; i < 31; ++i)
            EXPECT_EQ(grown[i], 0x5a);
        EXPECT(!ladybird_heap_realloc(255, grown, 7));
        auto* shrunk = static_cast<u8*>(ladybird_heap_realloc(domain, grown, 7));
        VERIFY(shrunk);
        for (size_t i = 0; i < 7; ++i)
            EXPECT_EQ(shrunk[i], 0x5a);
        auto* minimum = ak_krealloc(static_cast<HeapPartition>(domain), shrunk, 0);
        VERIFY(minimum);
        ladybird_heap_free(minimum);
    }
    EXPECT(!ladybird_heap_alloc(255, 31, 8));
    EXPECT(!ladybird_heap_alloc(0, 31, 0));
    EXPECT(!ladybird_heap_alloc(0, 31, 3));
}

TEST_CASE(small_allocations_can_grow_across_the_default_alignment_boundary)
{
    auto domain = to_underlying(HeapPartition::Rust);
    for (size_t alignment : { 1, 2, 4, 8 }) {
        auto* pointer = static_cast<u8*>(ladybird_heap_alloc(domain, 8, alignment));
        VERIFY(pointer);
        __builtin_memset(pointer, 0x5a, 8);
        auto* grown = static_cast<u8*>(ladybird_heap_realloc(domain, pointer, 64));
        VERIFY(grown);
        for (size_t i = 0; i < 8; ++i)
            EXPECT_EQ(grown[i], 0x5a);
        ladybird_heap_free(grown);
    }
}

TEST_CASE(allocator_can_release_worker_allocations_on_the_receiving_thread)
{
    auto thread = Threading::Thread::construct("AllocatorTest"sv, [] {
        auto* pointer = static_cast<u8*>(ladybird_heap_alloc(to_underlying(HeapPartition::Rust), 257, 64));
        VERIFY(pointer);
        __builtin_memset(pointer, 0x7b, 257);
        return reinterpret_cast<intptr_t>(pointer);
    });
    thread->start();
    auto* pointer = MUST(thread->join<u8*>());
    for (size_t i = 0; i < 257; ++i)
        EXPECT_EQ(pointer[i], 0x7b);
    ladybird_heap_free(pointer);
}

TEST_CASE(allocator_handles_non_multiple_sizes_at_each_alignment)
{
    for (size_t alignment : { 1, 2, 4, 8, 16, 32, 64, 128, 4096, 16384 }) {
        for (size_t size : { 1, 17, 24, 40, 56, 71, 120, 248 }) {
            void* pointers[33];
            for (auto& pointer : pointers) {
                pointer = ladybird_heap_alloc(to_underlying(HeapPartition::Buffer), size, alignment);
                VERIFY(pointer);
                EXPECT_EQ(reinterpret_cast<FlatPtr>(pointer) % alignment, 0u);
                __builtin_memset(pointer, 0x4d, size);
            }
            for (auto* pointer : pointers)
                ak_kfree(pointer);
        }
    }
}
