/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/JsonObject.h>
#include <LibGC/CellAllocator.h>
#include <LibGC/DeferGC.h>
#include <LibGC/Heap.h>
#include <LibGC/Member.h>
#include <LibGC/Root.h>
#include <LibGC/WeakInlines.h>
#include <LibTest/TestCase.h>

namespace {

using enum GC::Heap::CollectionType;

class GenerationCell final : public GC::Cell {
    GC_CELL(GenerationCell, GC::Cell);
    GC_DECLARE_ALLOCATOR(GenerationCell);

public:
    GC::Member<GenerationCell> first;
    // The two members always lie on different cards.
    [[maybe_unused]] u8 padding[1024] {};
    GC::Member<GenerationCell> last;

    static inline size_t s_finalized = 0;

private:
    virtual void visit_edges(Visitor& visitor) override
    {
        Base::visit_edges(visitor);
        visitor.visit(first);
        visitor.visit(last);
    }

    virtual void finalize() override
    {
        Base::finalize();
        ++s_finalized;
    }
};

GC_DEFINE_ALLOCATOR(GenerationCell);

class CellWithExternalMemory final : public GC::Cell {
    GC_CELL(CellWithExternalMemory, GC::Cell);
    GC_DECLARE_ALLOCATOR(CellWithExternalMemory);

public:
    explicit CellWithExternalMemory(size_t bytes)
        : m_bytes(bytes)
    {
    }

    void replace_storage(size_t bytes, GenerationCell& owner)
    {
        m_bytes = bytes;
        m_owner = owner;
    }

    static inline size_t s_measurements = 0;

private:
    virtual size_t external_memory_size() const override
    {
        ++s_measurements;
        return m_bytes;
    }

    virtual void visit_edges(Visitor& visitor) override
    {
        Base::visit_edges(visitor);
        visitor.visit(m_owner);
    }

    size_t m_bytes;
    GC::Member<GenerationCell> m_owner;
};

GC_DEFINE_ALLOCATOR(CellWithExternalMemory);

TEST_SETUP
{
    CellWithExternalMemory::cell_allocator.set_has_write_barriers();
    GenerationCell::cell_allocator.set_has_write_barriers();
}

TEST_CASE(minor_collections_reuse_external_memory_totals_until_a_store_invalidates_them)
{
    GC::Heap heap([](auto&) { }, GC::Heap::BecomeThreadDefault::No);
    heap.set_moves_everything_for_testing(false);
    heap.set_incremental_sweep_enabled(false);
    heap.enable_stats();
    auto collect = [&](auto type, size_t expected_bytes, size_t expected_measurements) {
        CellWithExternalMemory::s_measurements = 0;
        heap.collect_garbage_without_scanning_the_stack(type);
        AK::JsonObject stats;
        heap.add_stats(stats);
        EXPECT_EQ(stats.get_u64("gc.live_external_bytes"sv), expected_bytes);
        EXPECT_EQ(CellWithExternalMemory::s_measurements, expected_measurements);
    };

    auto first = GC::make_root(heap.allocate<CellWithExternalMemory>(120));
    collect(CollectGarbage, 120, 1);
    collect(CollectYoungGarbage, 120, 0);
    {
        auto second = GC::make_root(heap.allocate<CellWithExternalMemory>(200));
        collect(CollectYoungGarbage, 320, 1);
        collect(CollectYoungGarbage, 320, 0);

        // A store to the first cell must invalidate the total of the cells that start on its card.
        first->replace_storage(30, *heap.allocate<GenerationCell>());
        collect(CollectYoungGarbage, 230, 2);
        collect(CollectYoungGarbage, 230, 0);
        EXPECT(second);
    }
    collect(CollectGarbage, 30, 1);
    collect(CollectYoungGarbage, 30, 0);
}

TEST_CASE(minor_collections_only_measure_external_memory_near_a_store)
{
    GC::Heap heap([](auto&) { }, GC::Heap::BecomeThreadDefault::No);
    heap.set_moves_everything_for_testing(false);
    heap.set_incremental_sweep_enabled(false);
    heap.enable_stats();
    auto live_external_bytes = [&] {
        AK::JsonObject stats;
        heap.add_stats(stats);
        return stats.get_u64("gc.live_external_bytes"sv).value();
    };

    constexpr size_t cell_count = 1000;
    Vector<GC::Root<CellWithExternalMemory>> cells;
    for (size_t i = 0; i < cell_count; ++i)
        cells.append(GC::make_root(heap.allocate<CellWithExternalMemory>(10)));
    heap.collect_garbage_without_scanning_the_stack();
    EXPECT_EQ(live_external_bytes(), cell_count * 10);

    size_t expected_bytes = cell_count * 10;
    for (size_t i = 0; i < cell_count; i += 7) {
        cells[i]->replace_storage(25, *heap.allocate<GenerationCell>());
        expected_bytes += 15;
        CellWithExternalMemory::s_measurements = 0;
        heap.collect_garbage_without_scanning_the_stack(CollectYoungGarbage);
        EXPECT_EQ(live_external_bytes(), expected_bytes);
        // The cell can span two cards, and share the first of them with cells that start on the one before.
        EXPECT(CellWithExternalMemory::s_measurements <= 3 * (1 << GC::CARD_SHIFT) / sizeof(CellWithExternalMemory) + 3);
    }
}

TEST_CASE(a_minor_collection_only_frees_young_cells_and_promotes_survivors)
{
    GC::Heap heap([](auto&) { }, GC::Heap::BecomeThreadDefault::No);
    heap.set_moves_everything_for_testing(false);
    heap.set_incremental_sweep_enabled(false);
    heap.enable_stats();
    GenerationCell::s_finalized = 0;

    auto holder = GC::make_root(heap.allocate<GenerationCell>());
    heap.collect_garbage_without_scanning_the_stack();

    auto child = heap.allocate<GenerationCell>();
    GC::Weak<GenerationCell> weak_child { child.ptr() };
    holder->last = child;
    auto grandchild = heap.allocate<GenerationCell>();
    GC::Weak<GenerationCell> weak_grandchild { grandchild.ptr() };
    child->first = grandchild;
    auto sibling = heap.allocate<GenerationCell>();
    GC::Weak<GenerationCell> weak_sibling { sibling.ptr() };
    holder->first = sibling;
    GC::Weak<GenerationCell> dead { heap.allocate<GenerationCell>().ptr() };

    heap.collect_garbage_without_scanning_the_stack(CollectYoungGarbage);
    EXPECT(!dead);
    EXPECT(weak_child);
    EXPECT(weak_grandchild);
    EXPECT(weak_sibling);
    EXPECT_EQ(GenerationCell::s_finalized, 1u);

    holder->first = nullptr;
    holder->last = nullptr;
    heap.collect_garbage_without_scanning_the_stack(CollectYoungGarbage);
    EXPECT(weak_child);
    EXPECT(weak_grandchild);
    EXPECT(weak_sibling);
    EXPECT_EQ(GenerationCell::s_finalized, 1u);

    AK::JsonObject stats;
    heap.add_stats(stats);
    EXPECT_EQ(stats.get_u64("gc.minor_collections"sv), 2u);
    EXPECT_EQ(stats.get_u64("gc.live_cell_bytes"sv), 4 * sizeof(GenerationCell));
    EXPECT_EQ(stats.get_u64("gc.old_generation_growth"sv), 3 * sizeof(GenerationCell));

    heap.collect_garbage_without_scanning_the_stack();
    EXPECT(!weak_child);
    EXPECT(!weak_grandchild);
    EXPECT(!weak_sibling);
    EXPECT_EQ(GenerationCell::s_finalized, 4u);
    heap.add_stats(stats);
    EXPECT_EQ(stats.get_u64("gc.old_generation_growth"sv), 0u);
}

TEST_CASE(a_minor_collection_traces_many_old_cells_and_counts_each_only_once)
{
    GC::Heap heap([](auto&) { }, GC::Heap::BecomeThreadDefault::No);
    heap.set_moves_everything_for_testing(false);
    heap.set_incremental_sweep_enabled(false);
    heap.enable_stats();
    GenerationCell::s_finalized = 0;

    // More than the marker processes before enlisting helpers. Each old cell spans several cards.
    constexpr size_t count = 5000;
    auto head = GC::make_root(heap.allocate<GenerationCell>());
    auto* tail = head.ptr();
    for (size_t i = 1; i < count; ++i) {
        tail->first = heap.allocate<GenerationCell>();
        tail = tail->first.ptr();
    }
    heap.collect_garbage_without_scanning_the_stack();

    for (auto* cell = head.ptr(); cell; cell = cell->first.ptr())
        cell->last = heap.allocate<GenerationCell>();
    heap.collect_garbage_without_scanning_the_stack(CollectYoungGarbage);
    EXPECT_EQ(GenerationCell::s_finalized, 0u);
    AK::JsonObject stats;
    heap.add_stats(stats);
    EXPECT_EQ(stats.get_u64("gc.live_cell_bytes"sv), 2 * count * sizeof(GenerationCell));
}

TEST_CASE(a_store_into_an_old_cell_keeps_only_the_last_value_alive)
{
    GC::Heap heap([](auto&) { }, GC::Heap::BecomeThreadDefault::No);
    heap.set_moves_everything_for_testing(false);
    heap.set_incremental_sweep_enabled(false);
    auto holder = GC::make_root(heap.allocate<GenerationCell>());
    heap.collect_garbage_without_scanning_the_stack();

    for (size_t i = 0; i < 4; ++i) {
        holder->last = heap.allocate<GenerationCell>();
        GC::Weak<GenerationCell> overwritten { holder->last.ptr() };
        holder->last = heap.allocate<GenerationCell>();
        GC::Weak<GenerationCell> kept { holder->last.ptr() };
        heap.collect_garbage_without_scanning_the_stack(CollectYoungGarbage);
        EXPECT(!overwritten);
        EXPECT(kept);
    }
}

TEST_CASE(cells_allocated_while_their_block_is_pending_sweep_are_young)
{
    GC::Heap heap([](auto&) { }, GC::Heap::BecomeThreadDefault::No);
    heap.set_moves_everything_for_testing(false);
    auto holder = GC::make_root(heap.allocate<GenerationCell>());
    GenerationCell::s_finalized = 0;
    auto& block = *GC::HeapBlock::from_cell(holder.ptr());
    heap.collect_garbage_without_scanning_the_stack();

    GC::Weak<GenerationCell> dead;
    GC::Weak<GenerationCell> live;
    {
        GC::DeferGC defer(heap);
        auto child = heap.allocate<GenerationCell>();
        EXPECT_EQ(&block, GC::HeapBlock::from_cell(child.ptr()));
        EXPECT(block.is_pending_sweep());
        holder->first = child;
        child->last = heap.allocate<GenerationCell>();
        live = child->last.ptr();
        dead = heap.allocate<GenerationCell>().ptr();
    }
    heap.collect_garbage_without_scanning_the_stack(CollectYoungGarbage);
    EXPECT(live);
    EXPECT(!dead);
    EXPECT_EQ(GenerationCell::s_finalized, 1u);
    EXPECT(block.is_pending_sweep());

    heap.collect_garbage_without_scanning_the_stack(CollectYoungGarbage);
    EXPECT(!block.is_pending_sweep());
}

static bool prepare_for_minor_collections(GC::Heap& heap, GenerationCell& head, AK::JsonObject& stats)
{
    // Keep enough cells alive to collect the young generation separately.
    auto* tail = &head;
    for (size_t i = 0; i < 9000; ++i) {
        tail->first = heap.allocate<GenerationCell>();
        tail = tail->first.ptr();
    }
    heap.collect_garbage_without_scanning_the_stack();
    heap.add_stats(stats);
    if (stats.get_u64("gc.old_generation_budget"sv).value())
        return true;
    EXPECT(getenv("LIBGC_GENERATIONAL"));
    return false;
}

static void collect_by_allocation(GC::Heap& heap, AK::JsonObject& stats)
{
    auto budget = stats.get_u64("gc.threshold_bytes"sv).value();
    heap.did_allocate_external_memory(budget + 1);
    heap.did_free_external_memory(budget + 1);
    heap.add_stats(stats);
}

TEST_CASE(allocation_alternates_minor_and_full_collections_even_with_no_promotions)
{
    GC::Heap heap([](auto&) { }, GC::Heap::BecomeThreadDefault::No);
    heap.set_moves_everything_for_testing(false);
    heap.enable_stats();
    heap.set_incremental_sweep_enabled(false);
    auto holder = GC::make_root(heap.allocate<GenerationCell>());
    heap.collect_garbage_without_scanning_the_stack();
    AK::JsonObject stats;
    heap.add_stats(stats);
    // Tiny graphs still get full collections.
    EXPECT_EQ(stats.get_u64("gc.old_generation_budget"sv), 0u);

    if (!prepare_for_minor_collections(heap, *holder, stats))
        return;

    collect_by_allocation(heap, stats);
    EXPECT_EQ(stats.get_u64("gc.minor_collections"sv), 1u);
    for (size_t i = 0; i < 32; ++i)
        collect_by_allocation(heap, stats);
    EXPECT_EQ(stats.get_u64("gc.collections"sv), 35u);
    EXPECT(stats.get_u64("gc.minor_collections"sv).value() < 33);
    EXPECT(holder);
}

TEST_CASE(minor_collections_stop_until_the_next_full_collection_while_most_young_cells_survive)
{
    GC::Heap heap([](auto&) { }, GC::Heap::BecomeThreadDefault::No);
    heap.set_moves_everything_for_testing(false);
    heap.enable_stats();
    heap.set_incremental_sweep_enabled(false);
    auto holder = GC::make_root(heap.allocate<GenerationCell>());
    AK::JsonObject stats;
    if (!prepare_for_minor_collections(heap, *holder, stats))
        return;

    // Keep every new cell alive until allocation starts a collection, which promotes all of them.
    auto* tail = holder.ptr();
    while (tail->first)
        tail = tail->first.ptr();
    while (stats.get_u64("gc.collections"sv) == 1u) {
        tail->first = heap.allocate<GenerationCell>();
        tail = tail->first.ptr();
        heap.add_stats(stats);
    }
    EXPECT_EQ(stats.get_u64("gc.minor_collections"sv), 1u);

    // Another minor collection would promote as much, so a full collection ends the cycle.
    collect_by_allocation(heap, stats);
    EXPECT_EQ(stats.get_u64("gc.collections"sv), 3u);
    EXPECT_EQ(stats.get_u64("gc.minor_collections"sv), 1u);

    // The next cycle promotes nothing, and so its minor collections go on.
    collect_by_allocation(heap, stats);
    collect_by_allocation(heap, stats);
    EXPECT_EQ(stats.get_u64("gc.collections"sv), 5u);
    EXPECT_EQ(stats.get_u64("gc.minor_collections"sv), 3u);
    EXPECT(holder);
}

TEST_CASE(abandoning_an_old_subgraph_changes_only_the_next_collection_on_allocation)
{
    GC::Heap heap([](auto&) { }, GC::Heap::BecomeThreadDefault::No);
    heap.set_moves_everything_for_testing(false);
    heap.set_incremental_sweep_enabled(false);
    heap.enable_stats();

    auto holder = GC::make_root(heap.allocate<GenerationCell>());
    AK::JsonObject stats;
    if (!prepare_for_minor_collections(heap, *holder, stats))
        return;

    heap.did_abandon_subgraph(*heap.allocate<GenerationCell>());
    collect_by_allocation(heap, stats);
    EXPECT_EQ(stats.get_u64("gc.minor_collections"sv), 1u);

    // Completing a pending sweep updates the budgets, but must preserve a hint received after marking.
    heap.set_incremental_sweep_enabled(true);
    heap.collect_garbage_without_scanning_the_stack();
    EXPECT(heap.is_incremental_sweep_active());
    heap.did_abandon_subgraph(*holder);
    heap.did_abandon_subgraph(*holder->first);
    heap.census();
    heap.set_incremental_sweep_enabled(false);
    heap.add_stats(stats);
    EXPECT_EQ(stats.get_u64("gc.collections"sv), 3u);
    collect_by_allocation(heap, stats);
    EXPECT_EQ(stats.get_u64("gc.collections"sv), 4u);
    EXPECT_EQ(stats.get_u64("gc.minor_collections"sv), 1u);
    collect_by_allocation(heap, stats);
    EXPECT_EQ(stats.get_u64("gc.minor_collections"sv), 2u);
}

TEST_CASE(deferred_full_collections_take_precedence_over_minor_ones)
{
    GC::Heap heap([](auto&) { }, GC::Heap::BecomeThreadDefault::No);
    heap.set_moves_everything_for_testing(false);
    heap.enable_stats();
    heap.set_incremental_sweep_enabled(false);
    for (auto type : { CollectGarbage, CollectYoungGarbage }) {
        GC::DeferGC defer(heap);
        heap.collect_garbage(type);
        heap.collect_garbage(type == CollectGarbage ? CollectYoungGarbage : CollectGarbage);
    }
    {
        GC::DeferGC defer(heap);
        heap.collect_garbage(CollectYoungGarbage);
    }
    AK::JsonObject stats;
    heap.add_stats(stats);
    EXPECT_EQ(stats.get_u64("gc.collections"sv), 3u);
    EXPECT_EQ(stats.get_u64("gc.minor_collections"sv), 1u);
}

}
