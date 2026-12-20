/*
 * Copyright (c) 2020-2024, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Platform.h>
#include <LibGC/BlockDescriptor.h>
#include <LibGC/CellAllocator.h>
#include <LibGC/Heap.h>
#include <LibGC/HeapBlock.h>

#ifdef HAS_ADDRESS_SANITIZER
#    include <sanitizer/asan_interface.h>
#endif

namespace GC {

static_assert(min_cell_size == FFI::MIN_CELL_SIZE);

FFI::BlockDescriptor* const g_block_descriptors = FFI::rust_gc_block_descriptor_table(HEAP_REGION_SIZE);

static_assert(CARD_SHIFT == FFI::CARD_SHIFT);
extern "C" GC_API u8* const gc_card_table = FFI::rust_gc_card_table();

#pragma GCC diagnostic push
#pragma GCC diagnostic ignored "-Winvalid-offsetof"
size_t HeapBlock::cells_offset()
{
    // NB: Only the heap, type info, foreign type and allocator pointers precede the cells.
    static_assert(offsetof(HeapBlock, m_storage) == round_up_to_power_of_two(4 * sizeof(FlatPtr), max_cell_alignment));
    // NB: A block counts its cells from its size, and the Rust core from this offset, so the two have to match.
    static_assert(sizeof(HeapBlock) == offsetof(HeapBlock, m_storage));
    return offsetof(HeapBlock, m_storage);
}
#pragma GCC diagnostic pop

void HeapBlock::initialize(void* block, Heap& heap, CellAllocator& cell_allocator)
{
    new (block) HeapBlock(heap, cell_allocator);
}

HeapBlock::HeapBlock(Heap& heap, CellAllocator& cell_allocator)
    : HeapBlockBase(heap, cell_allocator.type_info(), cell_allocator.foreign_type())
    , m_cell_allocator(cell_allocator)
{
    VERIFY(cell_allocator.cell_size() >= min_cell_size);
    ASAN_POISON_MEMORY_REGION(m_storage, BLOCK_SIZE - sizeof(HeapBlock));
}

size_t HeapBlock::cell_size() const
{
    return m_cell_allocator.cell_size();
}

size_t HeapBlock::cell_count() const
{
    return block_descriptor_for(this).cell_count;
}

bool HeapBlock::is_pending_sweep() const
{
    return block_descriptor_for(this).pending_sweep;
}

u32 HeapBlock::allocated_cell_count() const
{
    return allocated_cell_count_of(block_descriptor_for(this));
}

}
