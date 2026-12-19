/*
 * Copyright (c) 2026, Ali Mohammad Pur <ali@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/TemporaryChange.h>
#include <LibCore/ElapsedTimer.h>
#include <LibGC/Heap.h>
#include <LibGC/HeapGroup.h>
#include <setjmp.h>

namespace GC {

HeapGroup::~HeapGroup()
{
    for (auto* heap : m_heaps)
        heap->m_group = nullptr;
}

void HeapGroup::add(Heap& heap)
{
    VERIFY(!heap.m_group);
    heap.m_group = this;
    m_heaps.append(&heap);
}

void HeapGroup::remove(Heap& heap)
{
    VERIFY(heap.m_group == this);
    heap.m_group = nullptr;
    m_heaps.remove_first_matching([&](auto* entry) { return entry == &heap; });
}

NO_SANITIZE_ADDRESS void HeapGroup::collect_garbage(bool print_report)
{
    jmp_buf registers;
    setjmp(registers);
    ReadonlySpan<FlatPtr> captured_registers { reinterpret_cast<FlatPtr const*>(registers), sizeof(jmp_buf) / (sizeof(FlatPtr)) };
    run_collection(captured_registers, print_report);
}

void HeapGroup::run_collection(ReadonlySpan<FlatPtr> callee_saved_registers, bool print_report)
{
    Heap::ConservativeScanOrigin origin {
        .stack_floor = bit_cast<FlatPtr>(__builtin_frame_address(0)),
        .callee_saved_registers = callee_saved_registers,
    };

    // Defer all member heaps' collections until the last one, so that cross-heap edges are visible to the mark phase.
    for (auto* heap : m_heaps) {
        VERIFY(!heap->m_collecting_garbage);
        if (heap->m_gc_deferrals) {
            heap->m_should_gc_when_deferral_ends = true;
            heap->m_should_collect_young_when_deferral_ends = false;
            return;
        }
    }

    for (auto* heap : m_heaps)
        heap->finish_pending_incremental_sweep();
    for (auto* heap : m_heaps) {
        VERIFY(!heap->is_incremental_sweep_active());
        heap->give_back_local_free_lists();
        heap->m_collecting_garbage = true;
        heap->prepare_for_marking(Heap::CollectionType::CollectGarbage);
    }
    ScopeGuard unset_collecting = [&] {
        for (auto* heap : m_heaps)
            heap->m_collecting_garbage = false;
    };

    HashMap<Cell*, HeapRoot> roots;
    for (auto* heap : m_heaps)
        heap->gather_roots(origin, roots, nullptr, Heap::IncludeIncomingCrossHeapMembers::No);

    Heap::mark_live_cells_across(m_heaps, roots);

    // Weak pointers may point across heaps, so clear them in every heap before any heap runs its finalizers.
    for (auto* heap : m_heaps)
        heap->clear_weak_pointers_to_dead_cells(print_report);
    for (auto* heap : m_heaps)
        heap->run_post_mark_phases(print_report);
    for (auto* heap : m_heaps)
        heap->m_weak_pointers_to_dead_cells_are_cleared = false;

    for (auto* heap : m_heaps) {
        Core::ElapsedTimer measurement_timer { Core::TimerType::Precise };
        measurement_timer.start();
        heap->sweep_dead_cells(print_report, measurement_timer);
    }
}

}
