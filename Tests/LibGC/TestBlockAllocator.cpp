/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Platform.h>
#include <AK/Time.h>
#include <AK/Vector.h>
#include <LibCore/System.h>
#include <LibGC/BlockAllocator.h>
#include <LibGC/CAPI.h>
#include <LibGC/HeapBlock.h>
#include <LibGC/HeapRegion.h>
#include <LibTest/TestCase.h>

#if defined(AK_OS_WINDOWS)
#    include <AK/Windows.h>
#endif

TEST_CASE(all_blocks_share_one_reserved_region)
{
    GC::BlockAllocator first_allocator;
    GC::BlockAllocator second_allocator;

    auto* first_block = first_allocator.allocate_block("first");
    auto* second_block = second_allocator.allocate_block("second");

    auto region_start = GC::BlockAllocator::heap_region_start();
    auto region_end = GC::BlockAllocator::heap_region_end();
    EXPECT(region_start < region_end);
    EXPECT_EQ(region_start, js_heap_region_base);
    EXPECT_EQ(region_start % GC::HEAP_REGION_SIZE, 0u);

    auto first_address = reinterpret_cast<FlatPtr>(first_block);
    auto second_address = reinterpret_cast<FlatPtr>(second_block);
    EXPECT(first_address >= region_start);
    EXPECT(first_address + GC::HeapBlock::BLOCK_SIZE <= region_end);
    EXPECT(second_address >= region_start);
    EXPECT(second_address + GC::HeapBlock::BLOCK_SIZE <= region_end);

    first_allocator.deallocate_block(first_block, GC::DeferDecommit::No);
    second_allocator.deallocate_block(second_block, GC::DeferDecommit::No);
}

TEST_CASE(blocks_stay_out_of_the_region_guards)
{
    GC::BlockAllocator allocator;
    auto region_start = GC::BlockAllocator::heap_region_start();
    auto region_end = GC::BlockAllocator::heap_region_end();

    // Enough blocks to take several fresh chunks.
    static constexpr size_t BLOCK_COUNT = 1024;
    Vector<void*> blocks;
    for (size_t i = 0; i < BLOCK_COUNT; ++i)
        blocks.append(allocator.allocate_block("guards"));

    auto committed_end = GC::BlockAllocator::heap_region_committed_end();
    EXPECT(committed_end >= region_start + GC::HEAP_REGION_LOW_GUARD_SIZE + BLOCK_COUNT * GC::HeapBlock::BLOCK_SIZE);
    EXPECT(committed_end <= region_end - GC::HEAP_REGION_HIGH_GUARD_SIZE);

    for (auto* block : blocks) {
        auto address = reinterpret_cast<FlatPtr>(block);
        EXPECT(address >= region_start + GC::HEAP_REGION_LOW_GUARD_SIZE);
        EXPECT(address + GC::HeapBlock::BLOCK_SIZE <= committed_end);
    }

    for (auto* block : blocks)
        allocator.deallocate_block(block, GC::DeferDecommit::No);
}

TEST_CASE(large_storage_only_fills_its_blocks_when_the_size_overflows_the_descriptor)
{
    constexpr size_t four_gib = 4ull * GiB;
    EXPECT_EQ(gc_large_cell_capacity(four_gib - 8), four_gib - 8);
    auto full_run = four_gib + GC::HeapBlock::BLOCK_SIZE - GC::HeapBlock::cells_offset();
    EXPECT_EQ(gc_large_cell_capacity(four_gib - 1), full_run);
    EXPECT_EQ(gc_large_cell_capacity(four_gib), full_run);
    EXPECT_EQ(gc_large_cell_capacity(full_run), full_run);
}

TEST_CASE(decommitted_block_can_be_reused)
{
    GC::BlockAllocator allocator;

    auto* block = static_cast<u8*>(allocator.allocate_block("decommit"));
    for (size_t i = 0; i < GC::HeapBlock::BLOCK_SIZE; ++i)
        block[i] = 0xab;
    auto* second_block = static_cast<u8*>(allocator.allocate_block("decommit"));
    second_block[0] = 0xab;

    allocator.deallocate_block(block, GC::DeferDecommit::Yes);
    allocator.deallocate_block(second_block, GC::DeferDecommit::Yes);

    // Wait until the worker has discarded both blocks and put them back in the pool.
    auto deadline = MonotonicTime::now() + AK::Duration::from_seconds(10);
    while (allocator.block_count() < 2 && MonotonicTime::now() < deadline)
        (void)Core::System::sleep_ms(10);
    EXPECT_EQ(allocator.block_count(), 2u);

#if defined(AK_OS_WINDOWS)
    MEMORY_BASIC_INFORMATION info {};
    VERIFY(VirtualQuery(block, &info, sizeof(info)));
    EXPECT_EQ(info.State, static_cast<DWORD>(MEM_RESERVE));
#endif

    auto* reused_block = static_cast<u8*>(allocator.allocate_block("decommit"));
    EXPECT(reused_block == block || reused_block == second_block);

    for (size_t i = 0; i < GC::HeapBlock::BLOCK_SIZE; ++i)
        reused_block[i] = static_cast<u8>(i);
    bool contents_match = true;
    for (size_t i = 0; i < GC::HeapBlock::BLOCK_SIZE; ++i) {
        if (reused_block[i] != static_cast<u8>(i))
            contents_match = false;
    }
    EXPECT(contents_match);

    // One block is still in the pool after the worker discarded it. Return it together with a freshly freed block.
    reused_block[0] = 0xab;
    allocator.deallocate_block(reused_block, GC::DeferDecommit::No);
    allocator.return_freed_blocks_to_system();
    EXPECT_EQ(allocator.block_count(), 2u);

    auto* first = static_cast<u8*>(allocator.allocate_block("decommit"));
    auto* second = static_cast<u8*>(allocator.allocate_block("decommit"));
    EXPECT((first == block && second == second_block) || (first == second_block && second == block));
#if defined(AK_OS_LINUX)
    if (static_cast<size_t>(PAGE_SIZE) <= GC::HeapBlock::BLOCK_SIZE) {
        EXPECT_EQ(first[0], 0);
        EXPECT_EQ(second[0], 0);
    }
#endif
    allocator.deallocate_block(first, GC::DeferDecommit::No);
    allocator.deallocate_block(second, GC::DeferDecommit::No);
}
