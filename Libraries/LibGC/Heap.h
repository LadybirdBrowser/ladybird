/*
 * Copyright (c) 2020-2024, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Badge.h>
#include <AK/Function.h>
#include <AK/HashTable.h>
#include <AK/Noncopyable.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/Optional.h>
#include <AK/OwnPtr.h>
#include <AK/RefPtr.h>
#include <AK/StackInfo.h>
#include <AK/String.h>
#include <AK/ThreadID.h>
#include <AK/Types.h>
#include <AK/Vector.h>
#include <LibCore/Forward.h>
#include <LibGC/Cell.h>
#include <LibGC/CellAllocator.h>
#include <LibGC/CrossHeapMember.h>
#include <LibGC/Forward.h>
#include <LibGC/FunctionTable.h>
#include <LibGC/HeapRoot.h>
#include <LibGC/IdleCollectionPolicy.h>
#include <LibGC/Root.h>
#include <LibGC/RootHashMap.h>
#include <LibGC/RootVector.h>
#include <LibGC/WeakBlock.h>
#include <LibGC/WeakContainer.h>

namespace GC {

// What started a collection, for its report.
enum class CollectionTrigger : u8 {
    Explicit,
    Allocation,
    IdlePolicy,
    SteadyBudget,
    AbandonedObjectGraph,
    EventLoopGap,
    Compaction,
    DeferralEnded,
};

struct CompactionStats;

namespace FFI {

struct EvacuationSet;
struct IdentityHashes;

}

struct StackFrameInfo {
    String label;
    size_t size_bytes { 0 };
};

class GC_API Heap {
    AK_MAKE_NONCOPYABLE(Heap);
    AK_MAKE_NONMOVABLE(Heap);

    friend class HeapGroup;

public:
    AK_ALLOC_WITH_KMALLOC;

    enum class BecomeThreadDefault {
        No,
        Yes,
    };

    explicit Heap(AK::Function<void(HashMap<Cell*, GC::HeapRoot>&)> gather_embedder_roots, BecomeThreadDefault = BecomeThreadDefault::Yes);
    ~Heap();

    // The default heap of the calling thread.
    static Heap& the();
    static void set_default_heap_for_testing(Heap&);

    template<typename T, typename... Args>
    Ref<T> allocate(Args&&... args)
    {
        return construct_cell<T>(allocate_cell<T>(), forward<Args>(args)...);
    }

    // Like allocate(), for a T that adds no state to the class whose allocator it inherits. A cell of that allocator is
    // then a cell of the class or of any such subclass, and all of them have the layout of the class. The allocator
    // visits and destroys its cells as the class, so T must not override how a cell is visited, finalized or destroyed.
    template<typename T, typename... Args>
    Ref<T> allocate_from_allocator_of_base(Args&&... args)
    {
        using AllocatingType = typename decltype(T::cell_allocator)::CellType;
        static_assert(IsBaseOf<AllocatingType, T> && !IsSame<AllocatingType, T>);
        static_assert(sizeof(T) == sizeof(AllocatingType) && alignof(T) == alignof(AllocatingType), "A cell that shares the allocator of its base class adds no state to it");
        static_assert(IsSame<decltype(&T::visit_edges), decltype(&AllocatingType::visit_edges)>
                && IsSame<decltype(&T::finalize), decltype(&AllocatingType::finalize)>
                && IsSame<decltype(&T::external_memory_size), decltype(&AllocatingType::external_memory_size)>,
            "A cell that shares the allocator of its base class is visited and finalized as that class");
        return construct_cell<T>(allocate_cell(T::cell_allocator), forward<Args>(args)...);
    }

    enum class CollectionType {
        CollectGarbage,
        CollectYoungGarbage,
        CollectEverything,
    };

    // NB: NEVER_INLINE so that each entry point keeps a frame of its own: setjmp() only captures the registers as
    //     they are in the frame it runs in, and the frames below become the scan's floor. The definitions are
    //     NO_SANITIZE_ADDRESS so that the capture buffer stays on the real stack rather than ASan's fake one.
    NEVER_INLINE void collect_garbage(CollectionType = CollectionType::CollectGarbage, bool print_report = false);

    // Collects garbage and gives the memory that this frees back to the system before it returns. Otherwise the sweep
    // happens bit by bit after a collection, and the freed memory goes back to the system some time after that. For a
    // process that is short of memory now.
    void collect_garbage_and_return_memory_to_system();

    // Collects without taking any root from the stack or the registers, so no stale or lookalike word there keeps a
    // cell alive. Only safe where every cell the stack refers to is rooted some other way, as in the outermost turn of
    // the event loop.
    void collect_garbage_without_scanning_the_stack(CollectionType = CollectionType::CollectGarbage);

    // Tells the heap that no frame on the stack of the outermost turn of this thread's event loop holds the only
    // reference to a cell. The collections that the heap starts from its own timers then leave the stack out when they
    // run in that turn. Only the embedder can promise this, since those frames include its own, like main().
    void set_outermost_event_loop_turn_holds_no_cells(bool value) { m_outermost_event_loop_turn_holds_no_cells = value; }
    NEVER_INLINE AK::JsonObject dump_graph();

    // A cell on a retaining path, which reaches the next one through a field it visits. The cell is live until the next
    // garbage collection at least.
    struct RetainingPathStep {
        Ptr<Cell> cell;
        StringView class_name;
    };
    struct RetainingPath {
        HeapRoot root;
        // The first step is the root cell, and the last is the target.
        Vector<RetainingPathStep> steps;
    };
    // The shortest path from a root to each reachable cell that is_target accepts, for at most max_paths of them.
    NEVER_INLINE Vector<RetainingPath> find_retaining_paths(AK::Function<bool(Cell&)> const& is_target, size_t max_paths);
    static String describe_root(HeapRoot const&);

    // A heap belongs to the thread that created it: the collector only scans that thread's stack, and nothing in the heap
    // is synchronized. That thread has to destroy it as well. Collections and destruction verify this, allocation and
    // rooting are debug assertions.
    bool is_on_owner_thread() const { return m_owner_thread == AK::ThreadID::current(); }

    // Whether no allocator has a run of a block's cells out, see is_allocated().
    bool has_given_back_local_free_lists() const;

    bool should_collect_on_every_allocation() const { return m_should_collect_on_every_allocation; }
    // This is true for any CollectEverything cycle, not only heap teardown.
    bool is_collecting_everything() const { return m_collecting_garbage && m_current_collection_type == CollectionType::CollectEverything; }
    // Whether a full collection is marking. Only these see every live cell, as code flushing needs.
    bool is_marking_for_full_collection() const { return m_collecting_garbage && m_current_collection_type == CollectionType::CollectGarbage; }

    // Whether collect_garbage_and_return_memory_to_system() runs, so that what hangs off the heap can let go of more
    // than it does in other collections.
    bool is_returning_memory_to_system() const { return m_is_returning_memory_to_system; }

    // Whether the collection in progress may move cells, which only a collection that does not scan the stack does.
    bool is_moving_cells() const { return m_evacuation; }

    // Whether LIBGC_MOVE_EVERYTHING has every collection that does not scan the stack move every cell it can, which
    // test runners use to collect without scanning the stack where they safely can.
    static bool moves_everything();
    // Has the collections of this heap that do not scan the stack move every cell they can, or not, as
    // LIBGC_MOVE_EVERYTHING does for every heap, for tests of moving cells.
    void set_moves_everything_for_testing(bool moves_everything) { m_moves_everything = moves_everything; }

    void set_incremental_sweep_enabled(bool enabled) { m_incremental_sweep_enabled = enabled; }
    void set_should_collect_on_every_allocation(bool);

    void did_create_root(Badge<RootImpl>, RootImpl&);
    void did_destroy_root(Badge<RootImpl>, RootImpl&);

    void did_create_root_vector(Badge<RootVectorBase>, RootVectorBase&);
    void did_destroy_root_vector(Badge<RootVectorBase>, RootVectorBase&);

    void did_create_root_hash_map(Badge<RootHashMapBase>, RootHashMapBase&);
    void did_destroy_root_hash_map(Badge<RootHashMapBase>, RootHashMapBase&);

    void did_create_cross_heap_member(Badge<CrossHeapMemberBase>, CrossHeapMemberBase&);
    void did_destroy_cross_heap_member(Badge<CrossHeapMemberBase>, CrossHeapMemberBase&);

    void did_create_weak_container(Badge<WeakContainer>, WeakContainer&);
    void did_destroy_weak_container(Badge<WeakContainer>, WeakContainer&);

    void enable_stats();
    void add_stats(AK::JsonObject&) const;

    // Per allocator: its blocks, its live cells and bytes, and per class the live cells and the edges to cells they
    // visit. Finishes any pending sweep first.
    AK::JsonObject census();

    // Walks for code that looks for cells it knows nothing of. They leave out what the last collection found dead, also
    // if that has yet to be swept. A walk gathers its cells before it first calls back, and nothing is collected until
    // it is over, so the callback may allocate. It must not release the storage of a cell, see
    // try_resize_large_storage_cell().
    void for_each_cell(AK::Function<void(Cell&)> const&);
    // Each cell that a Root, a container of roots or a member in another heap keeps alive, without those that only the
    // embedder, the stack or the registers do.
    void for_each_explicit_root(AK::Function<void(Cell&, StringView description)> const&);
    // Each cell that the cell visits, as often as it visits it.
    static void for_each_edge_of(Cell&, AK::Function<void(Cell&)> const&);

    void register_sweep_callback(AK::Function<void()>);
    // The callback runs before every collection that a timer starts, and may allocate.
    void register_before_timer_collection_callback(AK::Function<void()>);

    void register_cell_allocator(Badge<CellAllocator>, CellAllocator&);

    void uproot_cell(Cell* cell);
    void uproot_cell(ForeignCell* cell) { uproot_cell(as_cell(cell)); }

    bool is_gc_deferred() const { return m_gc_deferrals > 0; }

    FunctionTable& function_table() { return m_function_table; }
    bool is_incremental_sweep_active() const { return m_incremental_sweep_active; }

    // Sweeps the block now if the incremental sweep has yet to, as the sweep timer would.
    void sweep_block(HeapBlock&);

    // Whether `cell` points at a cell of this heap that is allocated: one that the sweep did not free yet. Code that keeps
    // pointers to cells that may have died since uses this to tell them apart from live ones.
    bool is_live_cell(Cell const*) const;

    // How many blocks the heap has, for all types of cells.
    size_t block_count() const;
    // How many bytes the blocks of the heap take.
    size_t block_bytes() const;

    void did_sweep_blocks_for_allocation(Badge<CellAllocator>, size_t swept_blocks, i64 duration_ns);

    // Sweeps count themselves here while they run the destructors of dead cells, see will_allocate().
    size_t& block_sweeps_in_progress(Badge<CellAllocator>) { return m_block_sweeps_in_progress; }

    template<typename Callback>
    void for_each_block(Callback callback)
    {
        for (auto& allocator : m_all_cell_allocators) {
            if (allocator.for_each_block(callback) == IterationDecision::Break)
                return;
        }
    }

    void enqueue_post_gc_task(AK::Function<void()>);
    // Like enqueue_post_gc_task(), for a task that updates what still holds the old addresses of cells that the
    // collection moved: it runs before every other post-GC task, which may use what it updates.
    void enqueue_post_move_task(AK::Function<void()>);

    WeakImpl* create_weak_impl(void*);

    void did_allocate_external_memory(size_t);
    // Counts the memory towards the next collection like did_allocate_external_memory(), but leaves that collection to
    // the next allocation, for code that cannot let one happen.
    void did_allocate_external_memory_without_collecting(size_t);
    void did_free_external_memory(size_t);

    // Tells the heap that a large graph of objects, such as a page that went away, has likely just become garbage.
    // Nothing about allocation shows that, so this brings the next collection forward, and hands what that collection
    // frees back to the system once it has been swept. It never collects from here, since the graph is often still on
    // the caller's stack.
    void did_abandon_object_graph();

    // A subgraph such as a removed frame may be too small to warrant a collection of its own.
    // If its root survived a collection, let the next allocation-triggered collection reclaim it.
    void did_abandon_subgraph(Cell const& root);

private:
    friend struct CAPI;
    friend class CellAllocator;
    friend class HeapBlock;
    friend class MarkingVisitor;
    friend class DeferGC;

    void defer_gc();
    void undefer_gc();

    void dump_allocators();
    void finish_stats_collection();

    template<typename T, typename... Args>
    Ref<T> construct_cell(Cell* memory, Args&&... args)
    {
        defer_gc();
        new (memory) T(forward<Args>(args)...);
        auto* cell = static_cast<T*>(memory);
        cell->set_cell_kind(T::cell_kind_for_class);
        undefer_gc();
        return *cell;
    }

    CellAllocator& cell_allocator_for(CellAllocatorDescriptorBase& descriptor)
    {
        auto index = descriptor.index();
        if (index < m_cell_allocators_by_descriptor_index.size()) [[likely]] {
            if (auto* allocator = m_cell_allocators_by_descriptor_index[index].ptr()) [[likely]]
                return *allocator;
        }
        return create_cell_allocator(descriptor);
    }
    CellAllocator& create_cell_allocator(CellAllocatorDescriptorBase&);

    template<typename T>
    Cell* allocate_cell()
    {
        static_assert(requires { cell_allocator_for(T::cell_allocator).allocate_cell(*this); }, "GC cell type must declare its own allocator using GC_DECLARE_ALLOCATOR(ClassName)");
        static_assert(IsSame<T, typename decltype(T::cell_allocator)::CellType>,
            "GC cell allocator type mismatch");

        return allocate_cell(T::cell_allocator);
    }

    // Shared by allocate<T>() and any allocation whose cell type is only known through its allocator descriptor.
    // Cells that other cells keep their storage in never collect garbage, but count towards the next collection (see
    // gc_heap_allocate_storage_cell()).
    enum class TriggersCollection {
        No,
        Yes,
    };
    Cell* allocate_cell(CellAllocatorDescriptorBase& descriptor, TriggersCollection triggers_collection = TriggersCollection::Yes)
    {
        VERIFY(!m_collecting_garbage);
        VERIFY(!descriptor.is_large());
        will_allocate(descriptor.cell_size(), triggers_collection);
        return cell_allocator_for(descriptor).allocate_cell(*this);
    }

    Cell* allocate_large_cell(CellAllocatorDescriptorBase&, size_t, TriggersCollection triggers_collection = TriggersCollection::Yes);

    bool try_resize_large_storage_cell(Cell&, size_t);
    void prepare_for_marking(CollectionType);
    bool is_minor_collection() const { return m_current_collection_type == CollectionType::CollectYoungGarbage; }

    // Marking makes blocks pending sweep again, which local free lists
    // must never be in, so every collection does this once it has finished the
    // pending sweep, whose destructors may take new local free lists.
    void give_back_local_free_lists();

    // Finishes the pending sweeps and gives back the local free lists of this heap and the others of its group.
    void stabilize_for_walk();

    void will_allocate(size_t, TriggersCollection = TriggersCollection::Yes);
    void pace_sweeping_and_schedule_collections(TriggersCollection);
    void update_allocation_rate();
    void did_start_collection();
    CollectionType collection_type_for_allocation() const;
    size_t old_generation_growth() const;
    double next_growth_factor(size_t live_cell_bytes);
    void update_gc_bytes_threshold();
    void limit_gc_bytes_threshold_for_abandoned_object_graph();

    enum class IncludeIncomingCrossHeapMembers {
        No,
        Yes,
    };
    // Where the conservative scan starts: every frame from stack_floor up, plus the callee-saved registers as captured
    // at the entry point. The floor lands just below the entry point's frame, so the caller's registers that its
    // prologue spilled are covered by the stack scan and the ones it left alone by the capture.
    struct ConservativeScanOrigin {
        FlatPtr stack_floor { 0 };
        ReadonlySpan<FlatPtr> callee_saved_registers;
        bool scan_stack { true };
    };

    // NB: NEVER_INLINE so that these stay below their entry point's frame, and so that __builtin_frame_address(0)
    //     yields a floor that leaves out their own frames -- which is what keeps the collection's large locals from
    //     being scanned.
    NEVER_INLINE void run_collection(ReadonlySpan<FlatPtr> callee_saved_registers, CollectionType, bool print_report, bool scan_stack = true);
    NEVER_INLINE AK::JsonObject build_graph(ReadonlySpan<FlatPtr> callee_saved_registers);
    NEVER_INLINE Vector<RetainingPath> build_retaining_paths(ReadonlySpan<FlatPtr> callee_saved_registers, AK::Function<bool(Cell&)> const& is_target, size_t max_paths);

    void gather_incoming_cross_heap_members(HashMap<Cell*, HeapRoot>&);
    void gather_explicit_roots(HashMap<Cell*, HeapRoot>&);
    void gather_roots(ConservativeScanOrigin const&, HashMap<Cell*, HeapRoot>&, Vector<StackFrameInfo>* out_stack_frames = nullptr, IncludeIncomingCrossHeapMembers = IncludeIncomingCrossHeapMembers::Yes);
    bool should_move_cells(CollectionType, bool scan_stack) const;
    void begin_evacuation();
    void evacuate();
    void end_evacuation();
    Cell* allocate_destination_for_moved_cell(CellAllocator&);
    void schedule_collection_that_moves_cells();
    void schedule_compaction_if_worthwhile();
    static void mark_live_cells_across(ReadonlySpan<Heap* const>, HashMap<Cell*, HeapRoot>& roots);
    void clear_weak_pointers_to_dead_cells(bool report);
    void run_post_mark_phases(bool report);
    void gather_conservative_roots(ConservativeScanOrigin const&, HashMap<Cell*, HeapRoot>&, Vector<StackFrameInfo>* out_stack_frames = nullptr);
    void mark_live_cells(HashMap<Cell*, HeapRoot>& roots);
    void finalize_unmarked_cells();
    void sweep_dead_cells(bool print_report, Core::ElapsedTimer const&);
    void sweep_weak_blocks();
    void free_weak_blocks();
    void run_post_gc_tasks();

    bool sweep_next_block();
    void did_sweep(size_t swept_blocks, i64 duration_ns);
    void start_incremental_sweep();
    void finish_incremental_sweep();
    void finish_pending_incremental_sweep();
    void sweep_in_step_with_allocation();
    void start_incremental_sweep_timer();
    void stop_incremental_sweep_timer();
    void sweep_on_timer();

    void start_idle_gc_timer();
    void idle_gc_on_timer();
    void start_gap_collection_timer();
    void gap_collection_on_timer();
    void on_abandoned_object_graph_timer();
    void schedule_release_of_abandoned_object_graph_memory();
    void schedule_release_of_allocator_memory();

    struct Stats {
        AK_ALLOC_WITH_KMALLOC;

        u64 collections { 0 };
        CollectionTrigger last_trigger { CollectionTrigger::Explicit };
        u64 minor_collections { 0 };
        u64 completed_collections { 0 };
        u64 total_duration_ns { 0 };
        u64 last_duration_ns { 0 };
        u64 pause_duration_ns { 0 };
        u64 sweep_duration_ns { 0 };
        size_t bytes_before { 0 };
        size_t live_cell_bytes { 0 };
        size_t live_external_bytes { 0 };
    };
    OwnPtr<Stats> m_stats;

    AK::ThreadID m_owner_thread { AK::ThreadID::current() };

    size_t m_gc_bytes_threshold { 0 };
    size_t m_allocated_bytes_since_last_gc { 0 };

    bool m_should_collect_on_every_allocation { false };

    CellAllocator::List m_all_cell_allocators;
    Vector<OwnPtr<CellAllocator>> m_cell_allocators_by_descriptor_index;

    RootImpl::List m_roots;
    RootVectorBase::List m_root_vectors;
    RootHashMapBase::List m_root_hash_maps;
    HashTable<CrossHeapMemberBase*> m_incoming_cross_heap_members;
    HeapGroup* m_group { nullptr };
    bool m_incremental_sweep_enabled { true };
    bool m_is_returning_memory_to_system { false };
    WeakContainer::List m_weak_containers;

    Vector<Ptr<Cell>> m_uprooted_cells;

    size_t m_gc_deferrals { 0 };
    // A collection also finishes the preceding sweep. Keep the strongest request until the last deferral ends.
    enum class DeferredWork : u8 {
        None,
        Sweep,
        CollectYoungGarbage,
        CollectGarbage,
        CollectAndReturnMemory,
    };
    void request_deferred_work(DeferredWork work) { m_deferred_work = max(m_deferred_work, work); }
    DeferredWork m_deferred_work { DeferredWork::None };

    bool m_collecting_garbage { false };
    bool m_weak_pointers_to_dead_cells_are_cleared { false };
    // The generation being collected, through the end of the incremental sweep.
    CollectionType m_current_collection_type { CollectionType::CollectGarbage };
    StackInfo m_stack_info;
    FunctionTable m_function_table;
    AK::Function<void(HashMap<Cell*, GC::HeapRoot>&)> m_gather_embedder_roots;

    Vector<AK::Function<void()>> m_post_move_tasks;
    Vector<AK::Function<void()>> m_post_gc_tasks;
    Vector<AK::Function<void()>> m_sweep_callbacks;
    Vector<AK::Function<void()>> m_before_timer_collection_callbacks;

    WeakBlock::List m_usable_weak_blocks;
    WeakBlock::List m_full_weak_blocks;

    bool m_incremental_sweep_active { false };
    size_t m_blocks_to_sweep { 0 };
    size_t m_blocks_swept { 0 };
    // How many sweeps are running the destructors of a block's dead cells, see will_allocate().
    size_t m_block_sweeps_in_progress { 0 };
    size_t m_marked_cell_bytes { 0 };
    size_t m_marked_external_bytes { 0 };
    CellAllocator::SweepList m_allocators_to_sweep;
    RefPtr<Core::Timer> m_incremental_sweep_timer;

    RefPtr<Core::Timer> m_idle_gc_timer;
    // Looks for a gap of the event loop to collect in once a share of the allocation budget is used, see
    // gap_collection_on_timer().
    RefPtr<Core::Timer> m_gap_collection_timer;
    u64 m_total_allocated_bytes_at_last_gap_check { 0 };
    bool m_last_gap_check_was_quiet { false };
    RefPtr<Core::Timer> m_moving_collection_timer;
    // Whether the moving collection timer already let queued events go, see schedule_collection_that_moves_cells().
    bool m_moving_collection_postponed { false };
    bool m_outermost_event_loop_turn_holds_no_cells { false };

    // The blocks the collection in progress evacuates and the slots it found, while it may move cells.
    FFI::EvacuationSet* m_evacuation { nullptr };
    // The blocks it evacuates, those of an allocator one after another.
    Vector<HeapBlock*> m_evacuated_blocks;
    // The identity hashes of the cells that moved since they were hashed, see identity_hash().
    FFI::IdentityHashes* m_identity_hashes { nullptr };
    bool m_moves_everything { moves_everything() };
    // Whether the heap went quiet and compacts until there is little left to recover, whether it did so since it was
    // last busy, and whether the next collection that does not scan the stack compacts, see
    // schedule_compaction_if_worthwhile().
    bool m_reducing_memory { false };
    bool m_compacted_since_activity { false };
    bool m_should_compact { false };
    // What the last collection that may have moved cells did, see begin_evacuation().
    NonnullOwnPtr<CompactionStats> m_compaction_stats;
    // Whether the idle timer already let queued events go before a collection it decided on, see idle_gc_on_timer().
    bool m_idle_collection_postponed { false };
    bool m_did_abandon_old_subgraph { false };
    void collect_garbage_from_timer(CollectionTrigger, CollectionType = CollectionType::CollectGarbage);
    bool can_collect_only_young_garbage() const;
    enum class AbandonedObjectGraphState : u8 {
        None,
        WaitingToCollect,
        WaitingToReleaseMemory,
    };
    AbandonedObjectGraphState m_abandoned_object_graph_state { AbandonedObjectGraphState::None };
    RefPtr<Core::Timer> m_abandoned_object_graph_timer;
    RefPtr<Core::Timer> m_allocator_memory_release_timer;
    // Every byte ever allocated in this heap.
    // OPTIMIZATION: Allocations only count towards the next collection. What that count has lost since is kept here, so
    //               that no allocation has a second counter to update.
    u64 total_allocated_bytes() const { return m_allocated_bytes_not_counted_since_last_gc + m_allocated_bytes_since_last_gc; }
    void set_allocated_bytes_since_last_gc(size_t bytes)
    {
        m_allocated_bytes_not_counted_since_last_gc = total_allocated_bytes() - bytes;
        m_allocated_bytes_since_last_gc = bytes;
    }
    u64 m_allocated_bytes_not_counted_since_last_gc { 0 };
    // The context a heap created through LibGC/CAPI.h was created with.
    void* m_foreign_context { nullptr };
    IdleCollectionPolicy m_idle_collection_policy;

    // A nonzero young generation budget enables minor collections on allocation. Both generations use
    // m_gc_bytes_threshold, so inline allocations never have to test a second limit.
    size_t m_young_generation_budget { 0 };
    size_t m_old_generation_budget { 0 };
    size_t m_cell_bytes_at_last_full_collection { 0 };
    size_t m_external_bytes_at_last_full_collection { 0 };
    size_t m_promoted_bytes { 0 };
    size_t m_minor_collections_since_full { 0 };
    // Whether the last minor collection promoted most of what was allocated before it, so that the next collection on
    // allocation is a full one, and whether the cycle before the last full collection ended that way.
    bool m_minor_collections_are_unproductive { false };
    bool m_should_probe_minor_collections { false };
    // What a cycle may allocate before its full collection when minor collections do not pay.
    size_t m_full_collection_budget { 0 };
    u64 m_total_allocated_bytes_at_last_full_collection { 0 };
    i64 m_last_full_mark_duration_ns { 0 };
    i64 m_last_minor_mark_duration_ns { 0 };

    // What decides the next collection budget. See next_growth_factor().
    double m_allocation_bytes_per_second { 0 };
    Optional<double> m_wanted_growth_factor;
    u64 m_total_allocated_bytes_at_last_collection { 0 };
    u64 m_allocated_bytes_before_last_collection { 0 };
    u64 m_total_allocated_bytes_at_start_of_last_collection { 0 };
    i64 m_last_collection_end_ns { 0 };
    i64 m_mark_duration_ns { 0 };
    i64 m_sweep_duration_ns { 0 };
};

inline void Heap::did_create_root(Badge<RootImpl>, RootImpl& impl)
{
    VERIFY(!m_roots.contains(impl));
    m_roots.append(impl);
}

inline void Heap::did_destroy_root(Badge<RootImpl>, RootImpl& impl)
{
    VERIFY(m_roots.contains(impl));
    m_roots.remove(impl);
}

inline void Heap::did_create_root_vector(Badge<RootVectorBase>, RootVectorBase& vector)
{
    VERIFY(!m_root_vectors.contains(vector));
    m_root_vectors.append(vector);
}

inline void Heap::did_destroy_root_vector(Badge<RootVectorBase>, RootVectorBase& vector)
{
    VERIFY(m_root_vectors.contains(vector));
    m_root_vectors.remove(vector);
}

inline void Heap::did_create_root_hash_map(Badge<RootHashMapBase>, RootHashMapBase& hash_map)
{
    VERIFY(!m_root_hash_maps.contains(hash_map));
    m_root_hash_maps.append(hash_map);
}

inline void Heap::did_destroy_root_hash_map(Badge<RootHashMapBase>, RootHashMapBase& hash_map)
{
    VERIFY(m_root_hash_maps.contains(hash_map));
    m_root_hash_maps.remove(hash_map);
}

inline void Heap::did_create_cross_heap_member(Badge<CrossHeapMemberBase>, CrossHeapMemberBase& member)
{
    VERIFY(!m_incoming_cross_heap_members.contains(&member));
    m_incoming_cross_heap_members.set(&member);
}

inline void Heap::did_destroy_cross_heap_member(Badge<CrossHeapMemberBase>, CrossHeapMemberBase& member)
{
    VERIFY(m_incoming_cross_heap_members.contains(&member));
    m_incoming_cross_heap_members.remove(&member);
}

inline void Heap::did_create_weak_container(Badge<WeakContainer>, WeakContainer& set)
{
    VERIFY(!m_weak_containers.contains(set));
    m_weak_containers.append(set);
}

inline void Heap::did_destroy_weak_container(Badge<WeakContainer>, WeakContainer& set)
{
    VERIFY(m_weak_containers.contains(set));
    m_weak_containers.remove(set);
}

inline void Heap::register_cell_allocator(Badge<CellAllocator>, CellAllocator& allocator)
{
    m_all_cell_allocators.append(allocator);
}

}
