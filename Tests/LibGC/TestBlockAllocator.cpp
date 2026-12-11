/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ScopeGuard.h>
#include <AK/Time.h>
#include <AK/Vector.h>
#include <LibCore/System.h>
#include <LibGC/BlockAllocator.h>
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

TEST_CASE(decommitted_block_can_be_reused)
{
    GC::BlockAllocator allocator;

    auto* block = static_cast<u8*>(allocator.allocate_block("decommit"));
    for (size_t i = 0; i < GC::HeapBlock::BLOCK_SIZE; ++i)
        block[i] = 0xab;
    auto block_count_before_free = allocator.block_count();

    allocator.deallocate_block(block, GC::DeferDecommit::Yes);
    GC::BlockAllocator::wake_decommit_worker_async();

    // The decommit worker returns the block to the reusable pool once it has released the block's pages.
    auto deadline = MonotonicTime::now() + AK::Duration::from_seconds(10);
    while (allocator.block_count() == block_count_before_free && MonotonicTime::now() < deadline)
        (void)Core::System::sleep_ms(10);
    EXPECT_EQ(allocator.block_count(), block_count_before_free + 1);

#if defined(AK_OS_WINDOWS)
    MEMORY_BASIC_INFORMATION info {};
    VERIFY(VirtualQuery(block, &info, sizeof(info)));
    EXPECT_EQ(info.State, static_cast<DWORD>(MEM_RESERVE));
#endif

    auto* reused_block = static_cast<u8*>(allocator.allocate_block("decommit"));
    EXPECT_EQ(reused_block, block);

    for (size_t i = 0; i < GC::HeapBlock::BLOCK_SIZE; ++i)
        reused_block[i] = static_cast<u8>(i);
    bool contents_match = true;
    for (size_t i = 0; i < GC::HeapBlock::BLOCK_SIZE; ++i) {
        if (reused_block[i] != static_cast<u8>(i))
            contents_match = false;
    }
    EXPECT(contents_match);

    allocator.deallocate_block(reused_block, GC::DeferDecommit::No);
}

#if defined(AK_OS_LINUX) && !defined(HAS_ADDRESS_SANITIZER)
TEST_CASE(pages_of_a_block_that_stays_unused_go_back_to_the_system)
{
    auto cold_block_age = GC::BlockAllocator::set_cold_block_age_for_testing(AK::Duration::from_milliseconds(10));
    ScopeGuard restore_cold_block_age = [&] { GC::BlockAllocator::set_cold_block_age_for_testing(cold_block_age); };

    GC::BlockAllocator allocator;

    auto* block = static_cast<u8 volatile*>(allocator.allocate_block("cold"));
    block[0] = 0xab;
    allocator.deallocate_block(const_cast<u8*>(block), GC::DeferDecommit::Yes);
    GC::BlockAllocator::wake_decommit_worker_async();

    // NB: MADV_FREE leaves the contents until the system runs short of memory, so only a real return zeroes the page.
    //     Nothing has to collect garbage for this to happen.
    // The worker zeroes the pages before it puts the block back in the pool, so wait until the block is back: An
    // allocation before then would get a fresh slot.
    auto deadline = MonotonicTime::now() + AK::Duration::from_seconds(30);
    while (allocator.returned_block_count_for_testing() == 0 && MonotonicTime::now() < deadline)
        (void)Core::System::sleep_ms(1);
    EXPECT_EQ(allocator.returned_block_count_for_testing(), 1u);
    u8 first_byte = block[0];
    EXPECT_EQ(first_byte, 0);

    auto* reused_block = allocator.allocate_block("cold");
    EXPECT_EQ(reused_block, const_cast<u8*>(block));
    allocator.deallocate_block(reused_block, GC::DeferDecommit::No);
}
#endif
