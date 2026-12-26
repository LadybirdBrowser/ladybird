/*
 * Copyright (c) 2018-2020, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021, Daniel Bertalan <dani@danielbertalan.dev>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AllocationTrace.h>
#include <AK/Checked.h>
#include <AK/FFIHelpers.h>
#include <AK/Platform.h>
#include <AK/StdLibExtras.h>
#include <AK/kmalloc.h>

#ifdef ENABLE_LADYBIRD_ALLOCATOR
extern "C" {
void* ladybird_allocator_alloc(u8 domain, size_t size, size_t alignment);
void* ladybird_allocator_realloc(u8 domain, void*, size_t new_size);
void ladybird_allocator_free(void*);
size_t ladybird_allocator_usable_size(void const*);
void ladybird_allocator_collect(bool force);
void ladybird_allocator_did_fork();
}

// Linux packages can run on a kernel with a different page size from
// the build host. Choose once, before the first allocation. Never switch
// heaps in response to an allocation failure.
bool ak_kmalloc_uses_ladybird_allocator()
{
    // NB: Every allocation and free asks this. The base page size of x86-64 is always 4 KiB.
#    if defined(AK_OS_LINUX) && !ARCH(X86_64)
    static auto const page_size = PAGE_SIZE;
    return page_size == 4096 || page_size == 16384;
#    else
    return true;
#    endif
}
#endif

#if defined(AK_OS_MACOS) || defined(AK_OS_IOS)
#    include <malloc/malloc.h>
#elif defined(AK_OS_LINUX) || defined(AK_OS_WINDOWS)
#    include <malloc.h>
#elif defined(AK_OS_FREEBSD)
#    include <malloc_np.h>
#endif

namespace Trace = AK::AllocationTrace;

// Plain operator new must suit every type up to the default new alignment, which on Windows is above
// alignof(max_align_t).
static constexpr size_t default_alignment = max(alignof(max_align_t), static_cast<size_t>(__STDCPP_DEFAULT_NEW_ALIGNMENT__));

static void* allocate([[maybe_unused]] HeapPartition partition, size_t size, size_t alignment)
{
#ifdef ENABLE_LADYBIRD_ALLOCATOR
    // NB: This checks the alignment itself.
    if (ak_kmalloc_uses_ladybird_allocator())
        return ladybird_allocator_alloc(to_underlying(partition), size, alignment);
#endif
    if (!is_power_of_two(alignment))
        return nullptr;
#if defined(AK_OS_WINDOWS)
    // The CRT requires _aligned_realloc to use the original alignment.
    // Callers resize over-aligned storage by allocating and copying.
    return _aligned_malloc(max(size, 1uz), max(alignment, default_alignment));
#else
    if (alignment <= alignof(max_align_t))
        return malloc(max(size, alignment));
    void* pointer = nullptr;
    if (posix_memalign(&pointer, alignment, size) != 0)
        return nullptr;
    return pointer;
#endif
}

static void* resize([[maybe_unused]] HeapPartition partition, void* pointer, size_t size)
{
    // A null result must leave the old allocation intact, even for a zero-size request.
#ifdef ENABLE_LADYBIRD_ALLOCATOR
    if (ak_kmalloc_uses_ladybird_allocator())
        return ladybird_allocator_realloc(to_underlying(partition), pointer, size);
#endif
#if defined(AK_OS_WINDOWS)
    return _aligned_realloc(pointer, max(size, 1uz), default_alignment);
#else
    return realloc(pointer, max(size, 1uz));
#endif
}

static size_t natural_alignment(size_t size)
{
    return size <= alignof(void*) ? alignof(void*) : default_alignment;
}

void* ak_kcalloc(size_t count, size_t size)
{
    return ak_kcalloc(HeapPartition::General, count, size);
}

void* ak_kcalloc([[maybe_unused]] HeapPartition partition, size_t count, size_t size)
{
#if defined(ENABLE_LADYBIRD_ALLOCATOR) || defined(AK_OS_WINDOWS)
    AK::Checked<size_t> bytes = count;
    bytes *= size;
    void* pointer = nullptr;
    if (!bytes.has_overflow()) {
        pointer = allocate(partition, bytes.value(), natural_alignment(bytes.value()));
        if (pointer)
            __builtin_memset(pointer, 0, bytes.value());
    }
#else
    auto* pointer = calloc(count, size);
#endif
#ifdef ENABLE_ALLOCATION_TRACING
    Trace::record(Trace::Operation::Calloc, partition, pointer, size, count);
#endif
    return pointer;
}

void* ak_kmalloc(size_t size)
{
    return ak_kmalloc(HeapPartition::General, size);
}

void* ak_kmalloc(HeapPartition partition, size_t size)
{
    auto* pointer = allocate(partition, size, natural_alignment(size));
#ifdef ENABLE_ALLOCATION_TRACING
    Trace::record(Trace::Operation::Allocate, partition, pointer, size);
#endif
    return pointer;
}

void* ak_kmalloc_aligned(size_t size, size_t alignment)
{
    return ak_kmalloc_aligned(HeapPartition::General, size, alignment);
}

static void* allocate_aligned(HeapPartition partition, size_t size, size_t alignment, [[maybe_unused]] Trace::Origin origin)
{
    auto* pointer = allocate(partition, size, alignment);
#ifdef ENABLE_ALLOCATION_TRACING
    Trace::record(Trace::Operation::Aligned, partition, pointer, size, alignment, origin);
#endif
    return pointer;
}

void* ak_kmalloc_aligned(HeapPartition partition, size_t size, size_t alignment)
{
    return allocate_aligned(partition, size, alignment, Trace::Origin::AK);
}

void* ak_krealloc(void* pointer, size_t size)
{
    return ak_krealloc(HeapPartition::General, pointer, size);
}

static void* reallocate(HeapPartition partition, void* pointer, size_t size, [[maybe_unused]] Trace::Origin origin)
{
#ifdef ENABLE_ALLOCATION_TRACING
    return Trace::reallocate(partition, pointer, size, resize, origin);
#else
    return resize(partition, pointer, size);
#endif
}

void* ak_krealloc(HeapPartition partition, void* pointer, size_t size)
{
    return reallocate(partition, pointer, size, Trace::Origin::AK);
}

size_t ak_kmalloc_usable_size(void const* pointer, [[maybe_unused]] size_t requested_size)
{
    if (!pointer)
        return 0;
#ifdef ENABLE_LADYBIRD_ALLOCATOR
    if (ak_kmalloc_uses_ladybird_allocator())
        return ladybird_allocator_usable_size(pointer);
#endif
#if defined(AK_OS_MACOS) || defined(AK_OS_IOS)
    return malloc_size(pointer);
#elif defined(AK_OS_LINUX) || defined(AK_OS_FREEBSD)
    return malloc_usable_size(const_cast<void*>(pointer));
#else
    // Some system allocators cannot report the capacity from a pointer alone.
    return requested_size;
#endif
}

void ak_kfree(void* pointer)
{
#ifdef ENABLE_ALLOCATION_TRACING
    if (pointer)
        Trace::record(Trace::Operation::Free, HeapPartition::General, pointer, 0);
#endif
#ifdef ENABLE_LADYBIRD_ALLOCATOR
    if (ak_kmalloc_uses_ladybird_allocator())
        return ladybird_allocator_free(pointer);
#endif
#if defined(AK_OS_WINDOWS)
    _aligned_free(pointer);
#else
    free(pointer);
#endif
}

void ak_kmalloc_collect([[maybe_unused]] HeapCollection collection)
{
#ifdef ENABLE_LADYBIRD_ALLOCATOR
    if (ak_kmalloc_uses_ladybird_allocator())
        ladybird_allocator_collect(collection == HeapCollection::Force);
#endif
#ifdef ENABLE_ALLOCATION_TRACING
    Trace::record(Trace::Operation::Collect, HeapPartition::General, nullptr, 0, collection == HeapCollection::Force);
#endif
}

void ak_kmalloc_did_fork()
{
#ifdef ENABLE_LADYBIRD_ALLOCATOR
    if (ak_kmalloc_uses_ladybird_allocator())
        ladybird_allocator_did_fork();
#endif
}

extern "C" void* ladybird_heap_alloc(u8 domain, size_t size, size_t alignment)
{
    if (domain >= to_underlying(HeapPartition::Count))
        return nullptr;
    return allocate_aligned(static_cast<HeapPartition>(domain), size, alignment, Trace::Origin::Rust);
}

extern "C" void* ladybird_heap_realloc(u8 domain, void* pointer, size_t size)
{
    if (domain >= to_underlying(HeapPartition::Count))
        return nullptr;
    return reallocate(static_cast<HeapPartition>(domain), pointer, size, Trace::Origin::Rust);
}

extern "C" void ladybird_heap_free(void* pointer)
{
    ak_kfree(pointer);
}
