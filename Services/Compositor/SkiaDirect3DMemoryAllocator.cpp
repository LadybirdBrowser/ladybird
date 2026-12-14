/*
 * Copyright (c) 2026, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/RefPtr.h>
#include <AK/Time.h>
#include <AK/Vector.h>
#include <AK/kmalloc.h>
#include <Compositor/SkiaDirect3DMemoryAllocator.h>
#include <LibCore/Timer.h>

#include <d3d12.h>

namespace Gfx {

static constexpr auto kept_heap_lifetime = AK::Duration::from_seconds(1);
static constexpr u64 maximum_kept_heap_bytes = 256 * MiB;

namespace {

struct HeapKind {
    u64 size { 0 };
    u64 alignment { 0 };
    D3D12_HEAP_TYPE type { D3D12_HEAP_TYPE_DEFAULT };
    D3D12_HEAP_FLAGS flags { D3D12_HEAP_FLAG_NONE };

    bool operator==(HeapKind const&) const = default;
};

class HeapPerResourceAllocator final : public GrD3DMemoryAllocator {
public:
    AK_ALLOC_WITH_KMALLOC;

    explicit HeapPerResourceAllocator(ID3D12Device& device)
    {
        m_device.retain(&device);

        D3D12_FEATURE_DATA_D3D12_OPTIONS options {};
        if (SUCCEEDED(device.CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS, &options, sizeof(options))))
            m_heaps_hold_any_resource = options.ResourceHeapTier >= D3D12_RESOURCE_HEAP_TIER_2;
    }

    ~HeapPerResourceAllocator() override
    {
        if (m_kept_heap_release_timer)
            m_kept_heap_release_timer->stop();
    }

    gr_cp<ID3D12Resource> createResource(D3D12_HEAP_TYPE, D3D12_RESOURCE_DESC const*, D3D12_RESOURCE_STATES initial_state, sk_sp<GrD3DAlloc>* allocation, D3D12_CLEAR_VALUE const*) override;
    gr_cp<ID3D12Resource> createAliasingResource(sk_sp<GrD3DAlloc>& allocation, uint64_t offset_in_allocation, D3D12_RESOURCE_DESC const*, D3D12_RESOURCE_STATES initial_state, D3D12_CLEAR_VALUE const*) override;

    void keep_heap_of_freed_resource(gr_cp<ID3D12Heap>, HeapKind const&);

private:
    struct KeptHeap {
        gr_cp<ID3D12Heap> heap;
        HeapKind kind;
        MonotonicTime kept_at;
    };

    D3D12_HEAP_FLAGS heap_flags_for(D3D12_RESOURCE_DESC const&) const;
    gr_cp<ID3D12Heap> take_kept_heap(HeapKind const&);
    gr_cp<ID3D12Heap> create_heap(HeapKind const&);
    void release_oldest_kept_heap();
    void release_kept_heaps_past_their_lifetime();
    void release_kept_heaps_once_their_lifetime_ends();

    gr_cp<ID3D12Device> m_device;
    bool m_heaps_hold_any_resource { false };
    Vector<KeptHeap> m_kept_heaps_oldest_first;
    u64 m_kept_heap_bytes { 0 };
    RefPtr<Core::Timer> m_kept_heap_release_timer;
};

class HeapOfOneResource final : public GrD3DAlloc {
public:
    AK_ALLOC_WITH_KMALLOC;

    HeapOfOneResource(sk_sp<HeapPerResourceAllocator> allocator, gr_cp<ID3D12Heap> heap, HeapKind const& kind)
        : m_allocator(move(allocator))
        , m_heap(move(heap))
        , m_kind(kind)
    {
    }

    ~HeapOfOneResource() override
    {
        m_allocator->keep_heap_of_freed_resource(move(m_heap), m_kind);
    }

    ID3D12Heap* heap() const { return m_heap.get(); }

private:
    sk_sp<HeapPerResourceAllocator> m_allocator;
    gr_cp<ID3D12Heap> m_heap;
    HeapKind m_kind;
};

D3D12_HEAP_FLAGS HeapPerResourceAllocator::heap_flags_for(D3D12_RESOURCE_DESC const& description) const
{
    if (m_heaps_hold_any_resource)
        return D3D12_HEAP_FLAG_NONE;
    if (description.Dimension == D3D12_RESOURCE_DIMENSION_BUFFER)
        return D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS;
    if (description.Flags & (D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET | D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL))
        return D3D12_HEAP_FLAG_ALLOW_ONLY_RT_DS_TEXTURES;
    return D3D12_HEAP_FLAG_ALLOW_ONLY_NON_RT_DS_TEXTURES;
}

gr_cp<ID3D12Heap> HeapPerResourceAllocator::take_kept_heap(HeapKind const& kind)
{
    for (size_t i = m_kept_heaps_oldest_first.size(); i-- > 0;) {
        if (m_kept_heaps_oldest_first[i].kind != kind)
            continue;
        auto heap = move(m_kept_heaps_oldest_first[i].heap);
        m_kept_heaps_oldest_first.remove(i);
        m_kept_heap_bytes -= kind.size;
        return heap;
    }
    return nullptr;
}

gr_cp<ID3D12Heap> HeapPerResourceAllocator::create_heap(HeapKind const& kind)
{
    D3D12_HEAP_DESC description {};
    description.SizeInBytes = kind.size;
    description.Properties.Type = kind.type;
    description.Alignment = kind.alignment;
    description.Flags = kind.flags;

    gr_cp<ID3D12Heap> heap;
    if (FAILED(m_device->CreateHeap(&description, IID_PPV_ARGS(&heap))))
        return nullptr;
    return heap;
}

gr_cp<ID3D12Resource> HeapPerResourceAllocator::createResource(D3D12_HEAP_TYPE heap_type, D3D12_RESOURCE_DESC const* description, D3D12_RESOURCE_STATES initial_state, sk_sp<GrD3DAlloc>* allocation, D3D12_CLEAR_VALUE const* clear_value)
{
    auto allocation_info = m_device->GetResourceAllocationInfo(0, 1, description);
    if (allocation_info.SizeInBytes == UINT64_MAX)
        return nullptr;
    HeapKind kind {
        .size = allocation_info.SizeInBytes,
        .alignment = allocation_info.Alignment,
        .type = heap_type,
        .flags = heap_flags_for(*description),
    };

    auto heap = take_kept_heap(kind);
    if (!heap)
        heap = create_heap(kind);
    if (!heap && !m_kept_heaps_oldest_first.is_empty()) {
        while (!m_kept_heaps_oldest_first.is_empty())
            release_oldest_kept_heap();
        heap = create_heap(kind);
    }
    if (!heap)
        return nullptr;

    gr_cp<ID3D12Resource> resource;
    if (FAILED(m_device->CreatePlacedResource(heap.get(), 0, description, initial_state, clear_value, IID_PPV_ARGS(&resource))))
        return nullptr;
    allocation->reset(new HeapOfOneResource(sk_ref_sp(this), move(heap), kind));
    return resource;
}

gr_cp<ID3D12Resource> HeapPerResourceAllocator::createAliasingResource(sk_sp<GrD3DAlloc>& allocation, uint64_t offset_in_allocation, D3D12_RESOURCE_DESC const* description, D3D12_RESOURCE_STATES initial_state, D3D12_CLEAR_VALUE const* clear_value)
{
    auto* heap = static_cast<HeapOfOneResource&>(*allocation).heap();
    gr_cp<ID3D12Resource> resource;
    if (FAILED(m_device->CreatePlacedResource(heap, offset_in_allocation, description, initial_state, clear_value, IID_PPV_ARGS(&resource))))
        return nullptr;
    return resource;
}

void HeapPerResourceAllocator::keep_heap_of_freed_resource(gr_cp<ID3D12Heap> heap, HeapKind const& kind)
{
    release_kept_heaps_past_their_lifetime();
    if (kind.size > maximum_kept_heap_bytes)
        return;
    m_kept_heaps_oldest_first.append({ move(heap), kind, MonotonicTime::now_coarse() });
    m_kept_heap_bytes += kind.size;
    while (m_kept_heap_bytes > maximum_kept_heap_bytes)
        release_oldest_kept_heap();
    release_kept_heaps_once_their_lifetime_ends();
}

void HeapPerResourceAllocator::release_oldest_kept_heap()
{
    m_kept_heap_bytes -= m_kept_heaps_oldest_first.first().kind.size;
    m_kept_heaps_oldest_first.remove(0);
}

void HeapPerResourceAllocator::release_kept_heaps_past_their_lifetime()
{
    auto now = MonotonicTime::now_coarse();
    while (!m_kept_heaps_oldest_first.is_empty() && now - m_kept_heaps_oldest_first.first().kept_at >= kept_heap_lifetime)
        release_oldest_kept_heap();
}

void HeapPerResourceAllocator::release_kept_heaps_once_their_lifetime_ends()
{
    if (!m_kept_heap_release_timer) {
        m_kept_heap_release_timer = Core::Timer::create_single_shot(kept_heap_lifetime, [this] {
            release_kept_heaps_past_their_lifetime();
            if (!m_kept_heaps_oldest_first.is_empty())
                m_kept_heap_release_timer->start();
        });
    }
    if (!m_kept_heap_release_timer->is_active())
        m_kept_heap_release_timer->start();
}

}

sk_sp<GrD3DMemoryAllocator> create_skia_direct3d_memory_allocator(Direct3DContext const& direct3d_context)
{
    return sk_sp<GrD3DMemoryAllocator>(new HeapPerResourceAllocator(*direct3d_context.device()));
}

}
