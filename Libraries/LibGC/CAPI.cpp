/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/StdLibExtras.h>
#include <LibCore/System.h>
#include <LibGC/BlockAllocator.h>
#include <LibGC/BlockDescriptor.h>
#include <LibGC/CAPI.h>
#include <LibGC/Heap.h>
#include <LibGC/HeapAccess.h>
#include <LibGC/HeapBlock.h>
#include <LibGC/HeapRegion.h>
#include <LibGC/PrimitiveStorage.h>
#include <LibGC/Root.h>
#include <LibGC/Rootable.h>
#include <LibGC/Weak.h>

namespace GC {

static_assert(sizeof(GCCellTypeInfo) == sizeof(CellTypeInfo));
static_assert(alignof(GCCellTypeInfo) == alignof(CellTypeInfo));
static_assert(offsetof(GCCellTypeInfo, cell_size) == offsetof(CellTypeInfo, cell_size));
static_assert(offsetof(GCCellTypeInfo, alignment) == offsetof(CellTypeInfo, alignment));
static_assert(offsetof(GCCellTypeInfo, kind) == offsetof(CellTypeInfo, kind));
static_assert(offsetof(GCCellTypeInfo, visit_edges) == offsetof(CellTypeInfo, visit_edges));
static_assert(offsetof(GCCellTypeInfo, finalize) == offsetof(CellTypeInfo, finalize));
static_assert(offsetof(GCCellTypeInfo, destroy) == offsetof(CellTypeInfo, destroy));
static_assert(offsetof(GCCellTypeInfo, external_memory_size) == offsetof(CellTypeInfo, external_memory_size));
static_assert(offsetof(GCCellTypeInfo, class_name) == offsetof(CellTypeInfo, class_name));
static_assert(offsetof(GCCellTypeInfo, traced_on_owner_thread) == offsetof(CellTypeInfo, traced_on_owner_thread));
static_assert(sizeof(CellKind) == sizeof(uint8_t));

static_assert(GC_CELL_KIND_OTHER == to_underlying(CellKind::Other));
static_assert(GC_CELL_KIND_OBJECT == to_underlying(CellKind::Object));
static_assert(GC_CELL_KIND_PRIMITIVE_STRING == to_underlying(CellKind::PrimitiveString));
static_assert(GC_CELL_KIND_SYMBOL == to_underlying(CellKind::Symbol));
static_assert(GC_CELL_KIND_BIGINT == to_underlying(CellKind::BigInt));
static_assert(GC_CELL_KIND_ACCESSOR == to_underlying(CellKind::Accessor));

static_assert(GC_CELL_STATE_LIVE == to_underlying(Cell::State::Live));
static_assert(GC_CELL_STATE_DEAD == to_underlying(Cell::State::Dead));

static_assert(sizeof(NanBoxedValue) == sizeof(uint64_t));

static_assert(IsSame<decltype(PrimitiveStorageHandle::index), u32>);
static_assert(IsSame<decltype(PrimitiveStorageHandle::generation), u32>);
static_assert(GC_PRIMITIVE_STORAGE_INVALID_OFFSET == PrimitiveStorage::invalid_offset);

static constexpr GCPrimitiveStorageHandle encode_primitive_storage_handle(PrimitiveStorageHandle handle)
{
    return (static_cast<u64>(handle.generation) << GC_PRIMITIVE_STORAGE_HANDLE_GENERATION_SHIFT) | handle.index;
}

static constexpr PrimitiveStorageHandle decode_primitive_storage_handle(GCPrimitiveStorageHandle handle)
{
    return {
        .index = static_cast<u32>(handle),
        .generation = static_cast<u32>(handle >> GC_PRIMITIVE_STORAGE_HANDLE_GENERATION_SHIFT),
    };
}

static_assert(encode_primitive_storage_handle({ .index = 0x01234567, .generation = 0x89abcdef }) == 0x89abcdef01234567);
static_assert(decode_primitive_storage_handle(0x89abcdef01234567).index == 0x01234567);
static_assert(decode_primitive_storage_handle(0x89abcdef01234567).generation == 0x89abcdef);
static_assert(decode_primitive_storage_handle(GC_PRIMITIVE_STORAGE_NULL_HANDLE).generation == 0);

class CAPICellAllocator final : public CellAllocatorDescriptorBase {
public:
    CAPICellAllocator(CellTypeInfo const& type_info, StringView class_name, void const* foreign_type)
        : CellAllocatorDescriptorBase(type_info, class_name, foreign_type)
    {
        set_trace_thread(TraceThread::AnyThread);
    }

    ~CAPICellAllocator()
    {
        // NB: The address of a descriptor without a foreign type names the type of its blocks, so it may never be reused.
        VERIFY(foreign_type());
        release_index();
    }
};

struct CAPI {
    static_assert(offsetof(ForeignCell, m_word_owned_by_the_foreign_implementation) == 0);
    static_assert(offsetof(ForeignCell, m_identity_hash_state) == offsetof(Cell, m_identity_hash_state));
    static_assert(offsetof(ForeignCell, m_state) == offsetof(Cell, m_state));
    static_assert(offsetof(ForeignCell, m_cell_kind) == offsetof(Cell, m_cell_kind));
    static_assert(offsetof(Cell, m_identity_hash_state) == IdentityHashState::offset);
    static_assert(IdentityHashState::offset == FFI::IDENTITY_HASH_STATE_OFFSET);
    static_assert(offsetof(Cell, m_state) == FFI::CELL_STATE_OFFSET);
    static_assert(to_underlying(Cell::State::Live) == FFI::CELL_STATE_LIVE);
    static_assert(to_underlying(Cell::State::Dead) == FFI::CELL_STATE_DEAD);
    static_assert(IdentityHashState::hashed == FFI::IDENTITY_HASH_HASHED);
    static_assert(IdentityHashState::moved == FFI::IDENTITY_HASH_MOVED);

    static void get_layout(GCLayout& layout)
    {
        layout = {
            .cell_state_offset = offsetof(Cell, m_state),
            .cell_kind_offset = offsetof(Cell, m_cell_kind),
            .min_cell_size = min_cell_size,
            .max_cell_size = HeapBlock::BLOCK_SIZE - sizeof(HeapBlock),
            .max_cell_alignment = max_cell_alignment,
            .cell_type_info_size = sizeof(CellTypeInfo),
            .weak_impl_pointer_offset = WeakImpl::value_offset(),
            .local_cursor_offset = offsetof(CellAllocator::LocalFreeCells, cursor),
            .local_end_offset = offsetof(CellAllocator::LocalFreeCells, end),
            .local_stride_offset = offsetof(CellAllocator::LocalFreeCells, stride),
            .heap_allocated_bytes_since_last_gc_offset = offsetof(Heap, m_allocated_bytes_since_last_gc),
            .heap_gc_bytes_threshold_offset = offsetof(Heap, m_gc_bytes_threshold),
            .block_size = HeapBlockBase::BLOCK_SIZE,
            .block_foreign_type_offset = offsetof(HeapBlockBase, m_foreign_type),
            .heap_region_offset_mask = HEAP_REGION_OFFSET_MASK,
            .visitor_marker_offset = static_cast<uint32_t>(Cell::Visitor::marker_offset()),
            .identity_hash_state_offset = FFI::IDENTITY_HASH_STATE_OFFSET,
            .identity_hash_hashed = FFI::IDENTITY_HASH_HASHED,
            .identity_hash_moved = FFI::IDENTITY_HASH_MOVED,
            .card_shift = CARD_SHIFT,
        };
    }

    static Cell* allocate_cell(Heap& heap, CellAllocatorDescriptorBase& descriptor)
    {
        return heap.allocate_cell(descriptor);
    }

    static void finish_local_allocations(Heap& heap)
    {
        heap.pace_sweeping_and_schedule_collections(Heap::TriggersCollection::Yes);
    }

    static Cell* allocate_storage_cell(Heap& heap, CellAllocatorDescriptorBase& descriptor)
    {
        return heap.allocate_cell(descriptor, Heap::TriggersCollection::No);
    }

    static Cell* allocate_large_storage_cell(Heap& heap, CellAllocatorDescriptorBase& descriptor, size_t size)
    {
        return heap.allocate_large_cell(descriptor, size, Heap::TriggersCollection::No);
    }

    static bool try_resize_large_storage_cell(Heap& heap, Cell& cell, size_t new_size)
    {
        return heap.try_resize_large_storage_cell(cell, new_size);
    }

    static_assert(sizeof(Heap::m_allocated_bytes_since_last_gc) == sizeof(size_t));
    static_assert(sizeof(Heap::m_gc_bytes_threshold) == sizeof(size_t));

    // Foreign code reads the local allocation cursor, end and stride as pointer-sized words.
    static_assert(min_cell_size > sizeof(FlatPtr));
    static_assert(sizeof(FlatPtr) == sizeof(void*));
    static CellAllocator::LocalFreeCells* local_free_cells(Heap& heap, CellAllocatorDescriptorBase& descriptor) { return heap.cell_allocator_for(descriptor).local_free_cells({}); }
    static void set_foreign_context(Heap& heap, void* context) { heap.m_foreign_context = context; }
    static void* foreign_context(Heap& heap) { return heap.m_foreign_context; }
    static void defer_gc(Heap& heap) { heap.defer_gc(); }
    static void undefer_gc(Heap& heap) { heap.undefer_gc(); }
    static void deferral_state(Heap& heap, size_t*& deferrals, uint8_t*& deferred_work)
    {
        deferrals = &heap.m_gc_deferrals;
        // NB: The inline undeferral path only checks for a nonzero byte.
        static_assert(static_cast<u8>(Heap::DeferredWork::None) == 0);
        deferred_work = reinterpret_cast<u8*>(&heap.m_deferred_work);
    }
    static StackInfo const& stack_info(Heap const& heap) { return heap.m_stack_info; }
    static FFI::IdentityHashes** identity_hashes(Heap& heap) { return &heap.m_identity_hashes; }
    static bool will_move(Cell const& cell)
    {
        auto* evacuation = cell.heap().m_evacuation;
        return evacuation && FFI::rust_gc_evacuation_will_move(evacuation, &cell);
    }
    static void record_slot(Heap& heap, void const* slot, FFI::RecordedSlotKind kind)
    {
        if (heap.m_evacuation)
            FFI::rust_gc_evacuation_record_slot(heap.m_evacuation, slot, kind);
    }
};

}

using namespace GC;

static Heap& as_heap(GCHeap* heap) { return *reinterpret_cast<Heap*>(heap); }
static Heap const& as_heap(GCHeap const* heap) { return *reinterpret_cast<Heap const*>(heap); }
static Cell* from_gc_cell(GCCell* cell) { return reinterpret_cast<Cell*>(cell); }
static GCCell* as_gc_cell(Cell* cell) { return reinterpret_cast<GCCell*>(cell); }
static Cell::Visitor& as_visitor(GCVisitor* visitor) { return *reinterpret_cast<Cell::Visitor*>(visitor); }
static WeakImpl* as_weak_impl(GCWeakImpl* impl) { return reinterpret_cast<WeakImpl*>(impl); }
static GCWeakImpl* as_gc_weak_impl(WeakImpl* impl) { return reinterpret_cast<GCWeakImpl*>(impl); }
static PrimitiveStorage::ZeroFillNewBytes as_zero_fill_new_bytes(bool zero_fill) { return zero_fill ? PrimitiveStorage::ZeroFillNewBytes::Yes : PrimitiveStorage::ZeroFillNewBytes::No; }

static void store_primitive_storage_layout(PrimitiveStorage const& storage, PrimitiveStorageHandle handle, GCPrimitiveStorageLayout* out_layout)
{
    if (!out_layout)
        return;
    auto layout = storage.layout(handle);
    *out_layout = { .offset = layout.offset, .size = layout.size, .capacity = layout.capacity };
}

static bool store_created_primitive_storage(PrimitiveStorage const& storage, ErrorOr<PrimitiveStorageHandle> handle_or_error, GCPrimitiveStorageHandle* out_handle, GCPrimitiveStorageLayout* out_layout)
{
    if (handle_or_error.is_error()) {
        *out_handle = GC_PRIMITIVE_STORAGE_NULL_HANDLE;
        return false;
    }
    *out_handle = encode_primitive_storage_handle(handle_or_error.value());
    store_primitive_storage_layout(storage, handle_or_error.value(), out_layout);
    return true;
}

static bool store_resized_primitive_storage(PrimitiveStorage const& storage, ErrorOr<void> result, PrimitiveStorageHandle handle, GCPrimitiveStorageLayout* out_layout)
{
    if (result.is_error())
        return false;
    store_primitive_storage_layout(storage, handle, out_layout);
    return true;
}

extern "C" {

// Where a heap keeps the identity hashes of the cells that moved, for LibGC's Rust core.
void** gc_heap_identity_hashes(void* heap);
void** gc_heap_identity_hashes(void* heap)
{
    return reinterpret_cast<void**>(CAPI::identity_hashes(*static_cast<Heap*>(heap)));
}

void gc_get_layout(GCLayout* layout, size_t layout_size)
{
    VERIFY(layout_size == sizeof(GCLayout));
    CAPI::get_layout(*layout);
}

uintptr_t gc_heap_region_base(void)
{
    return BlockAllocator::heap_region_start();
}

uintptr_t gc_primitive_storage_cage_base(void)
{
    MUST(PrimitiveStorage::the().ensure_cage());
    return js_primitive_storage_cage_base;
}

uintptr_t gc_primitive_storage_cage_offset_mask(void)
{
    auto& storage = PrimitiveStorage::the();
    MUST(storage.ensure_cage());
    return storage.cage_size() - 1;
}

GCHeap* gc_heap_create(GCGatherRootsCallback gather_roots, void* context, bool become_thread_default)
{
    auto* heap = new Heap(
        [gather_roots, context](HashMap<Cell*, HeapRoot>& roots) {
            Detail::RootGatheringVisitor visitor { roots, HeapRoot::Type::VM };
            gather_roots(context, reinterpret_cast<GCVisitor*>(static_cast<Cell::Visitor*>(&visitor)));
        },
        become_thread_default ? Heap::BecomeThreadDefault::Yes : Heap::BecomeThreadDefault::No);
    CAPI::set_foreign_context(*heap, context);
    return reinterpret_cast<GCHeap*>(heap);
}

void gc_heap_destroy(GCHeap* heap)
{
    delete &as_heap(heap);
}

void gc_heap_collect_garbage(GCHeap* heap, int collection_type, bool print_report)
{
    switch (collection_type) {
    case GC_COLLECTION_TYPE_COLLECT_GARBAGE:
        return as_heap(heap).collect_garbage(Heap::CollectionType::CollectGarbage, print_report);
    case GC_COLLECTION_TYPE_COLLECT_YOUNG_GARBAGE:
        return as_heap(heap).collect_garbage(Heap::CollectionType::CollectYoungGarbage, print_report);
    case GC_COLLECTION_TYPE_COLLECT_EVERYTHING:
        return as_heap(heap).collect_garbage(Heap::CollectionType::CollectEverything, print_report);
    default:
        VERIFY_NOT_REACHED();
    }
}

void gc_heap_collect_garbage_without_scanning_the_stack(GCHeap* heap)
{
    as_heap(heap).collect_garbage_without_scanning_the_stack();
}

void gc_heap_for_each_cell(GCHeap* heap, GCCellCallback callback, void* context)
{
    as_heap(heap).for_each_cell([&](Cell& cell) { callback(context, as_gc_cell(&cell)); });
}

void gc_heap_for_each_explicit_root(GCHeap* heap, GCRootCallback callback, void* context)
{
    as_heap(heap).for_each_explicit_root([&](Cell& cell, StringView description) {
        callback(context, as_gc_cell(&cell), description.characters_without_null_termination(), description.length());
    });
}

void gc_cell_for_each_edge(GCCell* cell, GCCellCallback callback, void* context)
{
    Heap::for_each_edge_of(*from_gc_cell(cell), [&](Cell& edge) { callback(context, as_gc_cell(&edge)); });
}

bool gc_heap_moves_everything(void)
{
    return Heap::moves_everything();
}

void gc_heap_set_moves_everything_for_testing(GCHeap* heap, bool moves_everything)
{
    as_heap(heap).set_moves_everything_for_testing(moves_everything);
}

bool gc_heap_is_marking_for_full_collection(GCHeap const* heap)
{
    return as_heap(heap).is_marking_for_full_collection();
}

bool gc_heap_is_returning_memory_to_system(GCHeap const* heap)
{
    return as_heap(heap).is_returning_memory_to_system();
}

void gc_heap_defer_gc(GCHeap* heap)
{
    CAPI::defer_gc(as_heap(heap));
}

void gc_heap_undefer_gc(GCHeap* heap)
{
    CAPI::undefer_gc(as_heap(heap));
}

void gc_heap_deferral_state(GCHeap* heap, size_t** deferrals, uint8_t** deferred_work)
{
    CAPI::deferral_state(as_heap(heap), *deferrals, *deferred_work);
}

bool gc_heap_should_collect_on_every_allocation(GCHeap const* heap)
{
    return as_heap(heap).should_collect_on_every_allocation();
}

void gc_heap_set_should_collect_on_every_allocation(GCHeap* heap, bool should_collect)
{
    as_heap(heap).set_should_collect_on_every_allocation(should_collect);
}

void gc_heap_set_incremental_sweep_enabled(GCHeap* heap, bool enabled)
{
    as_heap(heap).set_incremental_sweep_enabled(enabled);
}

void gc_heap_uproot_cell(GCHeap* heap, GCCell* cell)
{
    as_heap(heap).uproot_cell(from_gc_cell(cell));
}

void gc_heap_stack_bounds(GCHeap const* heap, uintptr_t* base, uintptr_t* top)
{
    auto const& stack_info = CAPI::stack_info(as_heap(heap));
    *base = stack_info.base();
    *top = stack_info.top();
}

void gc_heap_enqueue_post_gc_task(GCHeap* heap, GCCallback callback, void* context)
{
    as_heap(heap).enqueue_post_gc_task([callback, context] { callback(context); });
}

void gc_heap_enqueue_post_move_task(GCHeap* heap, GCCallback callback, void* context)
{
    as_heap(heap).enqueue_post_move_task([callback, context] { callback(context); });
}

void gc_heap_register_sweep_callback(GCHeap* heap, GCCallback callback, void* context)
{
    as_heap(heap).register_sweep_callback([callback, context] { callback(context); });
}

void gc_heap_register_before_timer_collection_callback(GCHeap* heap, GCCallback callback, void* context)
{
    as_heap(heap).register_before_timer_collection_callback([callback, context] { callback(context); });
}

void gc_heap_did_allocate_external_memory(GCHeap* heap, size_t size)
{
    as_heap(heap).did_allocate_external_memory(size);
}

void gc_heap_did_allocate_external_memory_without_collecting(GCHeap* heap, size_t size)
{
    as_heap(heap).did_allocate_external_memory_without_collecting(size);
}

void gc_heap_did_free_external_memory(GCHeap* heap, size_t size)
{
    as_heap(heap).did_free_external_memory(size);
}

GCAllocator* gc_allocator_create(GCCellTypeInfo const* type_info, char const* name, size_t name_length, void const* foreign_type)
{
    VERIFY(type_info->visit_edges);
    VERIFY(type_info->cell_size >= min_cell_size);
    VERIFY(type_info->cell_size <= HeapBlock::BLOCK_SIZE - sizeof(HeapBlock));
    VERIFY(type_info->alignment <= max_cell_alignment);
    VERIFY(type_info->cell_size % type_info->alignment == 0);
    auto* allocator = new CAPICellAllocator(*reinterpret_cast<CellTypeInfo const*>(type_info), StringView { name, name_length }, foreign_type);
    return reinterpret_cast<GCAllocator*>(allocator);
}

void gc_allocator_destroy(GCAllocator* allocator)
{
    delete reinterpret_cast<CAPICellAllocator*>(allocator);
}

void gc_allocator_set_traced_on_owner_thread_only(GCAllocator* allocator)
{
    reinterpret_cast<CAPICellAllocator*>(allocator)->set_trace_thread(TraceThread::OwnerThreadOnly);
}

void gc_allocator_set_movable(GCAllocator* allocator)
{
    VERIFY(!reinterpret_cast<CAPICellAllocator*>(allocator)->is_large());
    reinterpret_cast<CAPICellAllocator*>(allocator)->set_movable();
}

void gc_allocator_set_has_write_barriers(GCAllocator* allocator, u32 values_offset)
{
    reinterpret_cast<CAPICellAllocator*>(allocator)->set_has_write_barriers(values_offset);
}

void gc_allocator_set_large(GCAllocator* allocator)
{
    VERIFY(!reinterpret_cast<CAPICellAllocator*>(allocator)->is_movable());
    reinterpret_cast<CAPICellAllocator*>(allocator)->set_large();
}

size_t gc_large_cell_capacity(size_t size)
{
    if (size < NumericLimits<u32>::max())
        return size;
    VERIFY(size <= NumericLimits<size_t>::max() - HeapBlock::cells_offset() - HeapBlock::BLOCK_SIZE);
    return round_up_to_power_of_two(HeapBlock::cells_offset() + size, HeapBlock::BLOCK_SIZE) - HeapBlock::cells_offset();
}

GCCell* gc_heap_allocate_cell(GCHeap* heap, GCAllocator* allocator)
{
    auto& descriptor = *reinterpret_cast<CAPICellAllocator*>(allocator);
    return as_gc_cell(CAPI::allocate_cell(as_heap(heap), descriptor));
}

void gc_heap_finish_local_allocations(GCHeap* heap)
{
    CAPI::finish_local_allocations(as_heap(heap));
}

GCCell* gc_heap_allocate_storage_cell(GCHeap* heap, GCAllocator* allocator)
{
    auto& descriptor = *reinterpret_cast<CAPICellAllocator*>(allocator);
    return as_gc_cell(CAPI::allocate_storage_cell(as_heap(heap), descriptor));
}

GCCell* gc_heap_allocate_large_storage_cell(GCHeap* heap, GCAllocator* allocator, size_t size)
{
    auto& descriptor = *reinterpret_cast<CAPICellAllocator*>(allocator);
    return as_gc_cell(CAPI::allocate_large_storage_cell(as_heap(heap), descriptor, size));
}

bool gc_heap_try_resize_large_storage_cell(GCHeap* heap, GCCell* cell, size_t new_size)
{
    return CAPI::try_resize_large_storage_cell(as_heap(heap), *from_gc_cell(cell), new_size);
}

void* gc_heap_allocator_local_free_list(GCHeap* heap, GCAllocator* allocator)
{
#ifdef HAS_ADDRESS_SANITIZER
    (void)heap;
    (void)allocator;
    return nullptr;
#else
    auto& descriptor = *reinterpret_cast<CAPICellAllocator*>(allocator);
    // NB: Large cells only come from gc_heap_allocate_large_storage_cell().
    if (descriptor.is_large())
        return nullptr;
    return CAPI::local_free_cells(as_heap(heap), descriptor);
#endif
}

GCHeap* gc_cell_heap(GCCell const* cell)
{
    return reinterpret_cast<GCHeap*>(&HeapBlockBase::from_cell(reinterpret_cast<Cell const*>(cell))->heap());
}

void* gc_cell_heap_context(GCCell const* cell)
{
    return CAPI::foreign_context(HeapBlockBase::from_cell(reinterpret_cast<Cell const*>(cell))->heap());
}

GCCellTypeInfo const* gc_cell_type_info(GCCell const* cell)
{
    return reinterpret_cast<GCCellTypeInfo const*>(&reinterpret_cast<Cell const*>(cell)->type_info());
}

bool gc_cell_is_marked(GCCell const* cell)
{
    return GC::is_marked(cell);
}

bool gc_cell_will_move(GCCell const* cell)
{
    return CAPI::will_move(*reinterpret_cast<Cell const*>(cell));
}

bool gc_heap_is_moving_cells(GCHeap const* heap)
{
    return as_heap(heap).is_moving_cells();
}

void gc_heap_record_slot(GCHeap* heap, void const* slot, int kind)
{
    VERIFY(kind == GC_RECORDED_SLOT_VALUE || kind == GC_RECORDED_SLOT_CELL_POINTER);
    CAPI::record_slot(as_heap(heap), slot, kind == GC_RECORDED_SLOT_VALUE ? FFI::RecordedSlotKind::Value : FFI::RecordedSlotKind::CellPointer);
}

uint32_t gc_cell_identity_hash(GCCell const* cell)
{
    return FFI::rust_gc_cell_identity_hash(heap_region_base(), cell);
}

void gc_forbid_heap_access_on_this_thread()
{
    forbid_heap_access_on_this_thread();
}

GCRoot* gc_root_create(GCCell* cell)
{
    return reinterpret_cast<GCRoot*>(new Root<Cell>(from_gc_cell(cell)));
}

void gc_root_destroy(GCRoot* root)
{
    delete reinterpret_cast<Root<Cell>*>(root);
}

GCCell* gc_root_cell(GCRoot const* root)
{
    return as_gc_cell(reinterpret_cast<Root<Cell> const*>(root)->cell());
}

GCWeakImpl* gc_heap_create_weak_impl(GCHeap* heap, GCCell* cell)
{
    auto* impl = as_heap(heap).create_weak_impl(from_gc_cell(cell));
    // NB: A weak impl without references is reclaimed by the next weak block sweep.
    impl->ref();
    return as_gc_weak_impl(impl);
}

GCWeakImpl* gc_cell_create_weak_impl(GCCell* cell)
{
    return gc_heap_create_weak_impl(gc_cell_heap(cell), cell);
}

GCWeakImpl* gc_weak_impl_null(void)
{
    WeakImpl::the_null_weak_impl.ref();
    return as_gc_weak_impl(&WeakImpl::the_null_weak_impl);
}

void gc_weak_impl_ref(GCWeakImpl* impl)
{
    as_weak_impl(impl)->ref();
}

void gc_weak_impl_unref(GCWeakImpl* impl)
{
    as_weak_impl(impl)->unref();
}

void gc_visitor_visit_cell(GCVisitor* visitor, GCCell* cell)
{
    as_visitor(visitor).visit(from_gc_cell(cell));
}

void gc_visitor_visit_values(GCVisitor* visitor, uint64_t const* values, size_t count)
{
    as_visitor(visitor).visit(ReadonlySpan<NanBoxedValue> { reinterpret_cast<NanBoxedValue const*>(values), count });
}

void gc_visitor_visit_ephemeron(GCVisitor* visitor, GCCell* key, uint64_t const* value)
{
    as_visitor(visitor).visit_ephemeron(*from_gc_cell(key), *reinterpret_cast<NanBoxedValue const*>(value));
}

void gc_visitor_visit_conservatively(GCVisitor* visitor, GCHeap const* heap, uintptr_t const* words, size_t count)
{
    as_visitor(visitor).visit_conservatively(as_heap(heap), ReadonlySpan<FlatPtr> { reinterpret_cast<FlatPtr const*>(words), count });
}

void gc_marker_visit_cell(GCMarker* marker, GCCell* cell)
{
    FFI::rust_gc_marker_visit_cell(reinterpret_cast<FFI::Marker*>(marker), cell);
}

void gc_marker_visit_values(GCMarker* marker, uint64_t const* values, size_t count)
{
    FFI::rust_gc_marker_visit_values(reinterpret_cast<FFI::Marker*>(marker), values, count);
}

void gc_marker_visit_owned_values(GCMarker* marker, uint64_t const* values, size_t count)
{
    FFI::rust_gc_marker_visit_owned_values(reinterpret_cast<FFI::Marker*>(marker), values, count);
}

void gc_marker_visit_ephemeron_without_pinning(GCMarker* marker, GCCell* key, GCCell* value)
{
    FFI::rust_gc_marker_visit_ephemeron_without_pinning(reinterpret_cast<FFI::Marker*>(marker), key, value);
}

void gc_marker_visit_member(GCMarker* marker, uint32_t const* slot)
{
    FFI::rust_gc_marker_visit_member(reinterpret_cast<FFI::Marker*>(marker), slot);
}

void gc_marker_visit_owned_member(GCMarker* marker, uint32_t const* slot)
{
    FFI::rust_gc_marker_visit_owned_member(reinterpret_cast<FFI::Marker*>(marker), slot);
}

void gc_marker_visit_owned_cell_pointer(GCMarker* marker, uintptr_t const* slot)
{
    FFI::rust_gc_marker_visit_owned_cell_pointer(reinterpret_cast<FFI::Marker*>(marker), slot);
}

void gc_marker_visit_interior_pointer(GCMarker* marker, uintptr_t const* slot, GCCell* cell)
{
    FFI::rust_gc_marker_visit_interior_pointer(reinterpret_cast<FFI::Marker*>(marker), slot, cell);
}

void gc_marker_visit_self_pointer(GCMarker* marker, uintptr_t const* slot)
{
    FFI::rust_gc_marker_visit_self_pointer(reinterpret_cast<FFI::Marker*>(marker), slot);
}

void gc_marker_pin_cell(GCMarker* marker, GCCell const* cell)
{
    FFI::rust_gc_marker_pin_cell(reinterpret_cast<FFI::Marker*>(marker), cell);
}

bool gc_primitive_storage_allocate(size_t size, bool zero_fill, GCPrimitiveStorageHandle* out_handle, GCPrimitiveStorageLayout* out_layout)
{
    auto& storage = PrimitiveStorage::the();
    return store_created_primitive_storage(storage, storage.try_allocate(size, as_zero_fill_new_bytes(zero_fill)), out_handle, out_layout);
}

bool gc_primitive_storage_reserve(size_t size, size_t capacity, bool zero_fill, size_t guard_size, GCPrimitiveStorageHandle* out_handle, GCPrimitiveStorageLayout* out_layout)
{
    auto& storage = PrimitiveStorage::the();
    return store_created_primitive_storage(storage, storage.try_reserve(size, capacity, as_zero_fill_new_bytes(zero_fill), guard_size), out_handle, out_layout);
}

bool gc_primitive_storage_resize(GCPrimitiveStorageHandle handle, size_t new_size, bool zero_fill, GCPrimitiveStorageLayout* out_layout)
{
    auto& storage = PrimitiveStorage::the();
    auto decoded_handle = decode_primitive_storage_handle(handle);
    return store_resized_primitive_storage(storage, storage.try_resize(decoded_handle, new_size, as_zero_fill_new_bytes(zero_fill)), decoded_handle, out_layout);
}

bool gc_primitive_storage_reserve_capacity(GCPrimitiveStorageHandle handle, size_t new_capacity, GCPrimitiveStorageLayout* out_layout)
{
    auto& storage = PrimitiveStorage::the();
    auto decoded_handle = decode_primitive_storage_handle(handle);
    return store_resized_primitive_storage(storage, storage.try_reserve(decoded_handle, new_capacity), decoded_handle, out_layout);
}

void gc_primitive_storage_free(GCPrimitiveStorageHandle handle)
{
    PrimitiveStorage::the().free(decode_primitive_storage_handle(handle));
}

bool gc_primitive_storage_is_valid(GCPrimitiveStorageHandle handle)
{
    return PrimitiveStorage::the().is_valid(decode_primitive_storage_handle(handle));
}

size_t gc_primitive_storage_offset(GCPrimitiveStorageHandle handle)
{
    return PrimitiveStorage::the().offset(decode_primitive_storage_handle(handle));
}

size_t gc_primitive_storage_size(GCPrimitiveStorageHandle handle)
{
    return PrimitiveStorage::the().size(decode_primitive_storage_handle(handle));
}

size_t gc_primitive_storage_capacity(GCPrimitiveStorageHandle handle)
{
    return PrimitiveStorage::the().capacity(decode_primitive_storage_handle(handle));
}

uint8_t* gc_primitive_storage_data(GCPrimitiveStorageHandle handle)
{
    return PrimitiveStorage::the().data(decode_primitive_storage_handle(handle));
}
}
