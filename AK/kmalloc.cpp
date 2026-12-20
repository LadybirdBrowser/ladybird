/*
 * Copyright (c) 2018-2020, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021, Daniel Bertalan <dani@danielbertalan.dev>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AddOnlyAtomicSet.h>
#include <AK/AllocationTrace.h>
#include <AK/Assertions.h>
#include <AK/Atomic.h>
#include <AK/FFIHelpers.h>
#include <AK/Platform.h>
#include <AK/StdLibExtras.h>
#include <AK/kmalloc.h>

#if __has_feature(address_sanitizer) || defined(__SANITIZE_ADDRESS__) || defined(HAS_THREAD_SANITIZER)
// LeakSanitizer does not reliably trace references stored in mimalloc-managed
// AK containers, and ThreadSanitizer cannot see memory being freed on one thread
// and reused on another inside mimalloc, so sanitizer builds fall back to the
// system allocator.
#    define AK_USE_SYSTEM_ALLOCATOR_INSTRUMENTED 1
#else
#    include <mimalloc.h>
#    ifdef AK_OS_MACOS
#        include <mach/vm_statistics.h>
#    endif
#endif

#ifdef AK_USE_SYSTEM_ALLOCATOR_INSTRUMENTED

#    ifdef AK_OS_MACOS
#        include <malloc/malloc.h>
#    else
#        include <malloc.h>
#    endif

void* ak_kcalloc(size_t count, size_t size)
{
    return calloc(count, size);
}

void* ak_kcalloc(HeapPartition, size_t count, size_t size)
{
    return ak_kcalloc(count, size);
}

void* ak_kmalloc(size_t size)
{
    return malloc(size);
}

void* ak_kmalloc(HeapPartition, size_t size)
{
    return ak_kmalloc(size);
}

void* ak_kmalloc_aligned(size_t size, size_t alignment)
{
    // Rust layouts can request an alignment smaller than posix_memalign accepts.
    if (alignment <= alignof(void*) && is_power_of_two(alignment))
        return ak_kmalloc(max(size, alignment));
    void* ptr = nullptr;
    if (posix_memalign(&ptr, alignment, size) != 0)
        return nullptr;
    return ptr;
}

void* ak_kmalloc_aligned(HeapPartition, size_t size, size_t alignment)
{
    return ak_kmalloc_aligned(size, alignment);
}

void* ak_krealloc(void* ptr, size_t size)
{
    return realloc(ptr, size);
}

void* ak_krealloc(HeapPartition, void* ptr, size_t size)
{
    return ak_krealloc(ptr, size);
}

size_t ak_kmalloc_usable_size(void const* ptr)
{
#    ifdef AK_OS_MACOS
    return malloc_size(ptr);
#    else
    return malloc_usable_size(const_cast<void*>(ptr));
#    endif
}

void ak_kfree(void* ptr)
{
    free(ptr);
}

void ak_kmalloc_collect()
{
}

void ak_kmalloc_did_fork()
{
}

extern "C" void ladybird_did_start_short_lived_thread()
{
}

extern "C" void ladybird_did_end_short_lived_thread()
{
}

#else

namespace Trace = AK::AllocationTrace;

#    if defined(AK_OS_LINUX) || defined(AK_OS_MACOS) || defined(AK_OS_WINDOWS)
static struct MimallocConfiguration {
    MimallocConfiguration()
    {
#        ifdef AK_OS_MACOS
        // Keep mimalloc allocations separate from IOAccelerator, which uses mimalloc's default tag of 100.
        mi_option_set_default(mi_option_os_tag, VM_MEMORY_APPLICATION_SPECIFIC_1);
        // Avoid eagerly committing segments/arenas and purge abandoned pages when threads exit.
        mi_option_set_default(mi_option_eager_commit, 0);
        mi_option_set_default(mi_option_arena_eager_commit, 0);
        mi_option_set_default(mi_option_abandoned_page_purge, 1);
#        elif defined(AK_OS_WINDOWS)
        mi_option_set_default(mi_option_eager_commit, 0);
        mi_option_set_default(mi_option_purge_delay, 100);
#        else
        // mimalloc otherwise purges with MADV_DONTNEED, and every later reuse of a purged page takes a page fault.
        mi_option_set_default(mi_option_purge_decommits, 0);
#        endif
    }
} s_mimalloc_configuration;
#    endif

void* ak_kcalloc(size_t count, size_t size)
{
    auto* ptr = mi_calloc(count, size);
#    ifdef ENABLE_ALLOCATION_TRACING
    Trace::record(Trace::Operation::Calloc, HeapPartition::General, ptr, size, count);
#    endif
    return ptr;
}

void* ak_kmalloc(size_t size)
{
    auto* ptr = mi_malloc(size);
#    ifdef ENABLE_ALLOCATION_TRACING
    Trace::record(Trace::Operation::Allocate, HeapPartition::General, ptr, size);
#    endif
    return ptr;
}

// A mimalloc heap belongs to the thread that made it: only that thread may allocate from it, but any thread may free
// its memory. When the thread exits, mimalloc deletes its heaps, and what is still allocated stays valid until freed.
static constexpr size_t PARTITION_COUNT = to_underlying(HeapPartition::Count);
AK_TLS_INITIAL_EXEC static thread_local constinit mi_heap_t* s_partition_heaps[PARTITION_COUNT] {};

static thread_local bool s_partition_heap_cleanup_has_run = false;

struct PartitionHeapCleanup {
    void register_for_thread() { }

    ~PartitionHeapCleanup()
    {
        // C++ thread-local destructors run before mimalloc's pthread key
        // destructor. Free the cached heaps before mimalloc tears them down.
        for (auto*& heap : s_partition_heaps) {
            if (heap) {
                mi_heap_delete(heap);
                heap = nullptr;
            }
        }
        s_partition_heap_cleanup_has_run = true;
    }
};

// A destructor is required here because mimalloc deletes heaps at thread exit.
#    if defined(__clang__)
#        pragma clang diagnostic push
#        pragma clang diagnostic ignored "-Wexit-time-destructors"
#    endif
AK_TLS_INITIAL_EXEC static thread_local PartitionHeapCleanup s_partition_heap_cleanup;
#    if defined(__clang__)
#        pragma clang diagnostic pop
#    endif

static mi_heap_t* heap_for_partition(HeapPartition partition)
{
    if (partition == HeapPartition::General)
        return mi_heap_get_default();
    VERIFY(static_cast<size_t>(partition) < PARTITION_COUNT);
    if (!s_partition_heap_cleanup_has_run)
        s_partition_heap_cleanup.register_for_thread();
    auto*& heap = s_partition_heaps[to_underlying(partition)];
    if (!heap) [[unlikely]]
        heap = mi_heap_new();
    return heap;
}

void* ak_kcalloc(HeapPartition partition, size_t count, size_t size)
{
    AK::Checked<size_t> bytes = count;
    bytes *= size;
    auto* heap = bytes.has_overflow() ? nullptr : heap_for_partition(partition);
    auto* ptr = heap ? mi_heap_zalloc(heap, bytes.value()) : nullptr;
#    ifdef ENABLE_ALLOCATION_TRACING
    Trace::record(Trace::Operation::Calloc, partition, ptr, size, count);
#    endif
    return ptr;
}

void* ak_kmalloc(HeapPartition partition, size_t size)
{
    auto* heap = heap_for_partition(partition);
    auto* ptr = heap ? mi_heap_malloc(heap, size) : nullptr;
#    ifdef ENABLE_ALLOCATION_TRACING
    Trace::record(Trace::Operation::Allocate, partition, ptr, size);
#    endif
    return ptr;
}

void* ak_kmalloc_aligned(size_t size, size_t alignment)
{
    auto* ptr = mi_malloc_aligned(size, alignment);
#    ifdef ENABLE_ALLOCATION_TRACING
    Trace::record(Trace::Operation::Aligned, HeapPartition::General, ptr, size, alignment);
#    endif
    return ptr;
}

static void* allocate_aligned(HeapPartition partition, size_t size, size_t alignment, [[maybe_unused]] Trace::Origin origin)
{
    auto* heap = heap_for_partition(partition);
    void* ptr = nullptr;
    if (heap) {
        if (alignment <= alignof(void*) && is_power_of_two(alignment))
            ptr = mi_heap_malloc(heap, max(size, alignment));
        else
            ptr = mi_heap_malloc_aligned(heap, size, alignment);
    }
#    ifdef ENABLE_ALLOCATION_TRACING
    Trace::record(Trace::Operation::Aligned, partition, ptr, size, alignment, origin);
#    endif
    return ptr;
}

void* ak_kmalloc_aligned(HeapPartition partition, size_t size, size_t alignment)
{
    return allocate_aligned(partition, size, alignment, Trace::Origin::AK);
}

void* ak_krealloc(void* ptr, size_t size)
{
#    ifdef ENABLE_ALLOCATION_TRACING
    return Trace::reallocate(HeapPartition::General, ptr, size, mi_heap_get_default());
#    else
    return mi_realloc(ptr, size);
#    endif
}

void* ak_krealloc(HeapPartition partition, void* ptr, size_t size)
{
#    ifdef ENABLE_ALLOCATION_TRACING
    return Trace::reallocate(partition, ptr, size, heap_for_partition(partition));
#    else
    auto* heap = heap_for_partition(partition);
    return heap ? mi_heap_realloc(heap, ptr, size) : nullptr;
#    endif
}

size_t ak_kmalloc_usable_size(void const* ptr)
{
    return mi_usable_size(ptr);
}

void ak_kfree(void* ptr)
{
#    ifdef ENABLE_ALLOCATION_TRACING
    if (ptr)
        Trace::record(Trace::Operation::Free, HeapPartition::General, ptr, 0);
#    endif
    mi_free(ptr);
}

void ak_kmalloc_collect()
{
    // mi_collect() only visits the calling thread's default heap, so its partitions have to be collected separately.
    for (auto* heap : s_partition_heaps) {
        if (heap)
            mi_heap_collect(heap, true);
    }

    mi_collect(true);
#    ifdef ENABLE_ALLOCATION_TRACING
    Trace::record(Trace::Operation::Collect, HeapPartition::General, nullptr, 0);
#    endif
}

void ak_kmalloc_did_fork()
{
    // mimalloc scrambles the links between free blocks with keys that it takes from a random number generator of each
    // heap. The fork copied the state of those generators, so this process would give its new pages the same keys as
    // every other copy.
    mi_thread_reseed_heaps();
}

// MADV_FREE leaves the pages in this process until the system runs short of memory. That pays off when they get reused
// soon, which is not what happens to the memory of a thread that ended. mimalloc reads this option each time it purges.
// NB: A thread that starts while another ends can leave the wrong value behind, until the next one of them. All that
//     costs is the choice between two ways to purge.
#    ifdef AK_OS_LINUX
static AK::Atomic<size_t> s_short_lived_thread_count { 0 };
#    endif

extern "C" void ladybird_did_start_short_lived_thread()
{
#    ifdef AK_OS_LINUX
    if (s_short_lived_thread_count.fetch_add(1) == 0)
        mi_option_set(mi_option_purge_decommits, 1);
#    endif
}

extern "C" void ladybird_did_end_short_lived_thread()
{
#    ifdef AK_OS_LINUX
    if (s_short_lived_thread_count.fetch_sub(1) == 1)
        mi_option_set(mi_option_purge_decommits, 0);
#    endif
}

#endif

extern "C" void* ladybird_heap_alloc(u8 domain, size_t size, size_t alignment)
{
    if (domain >= to_underlying(HeapPartition::Count) || !is_power_of_two(alignment))
        return nullptr;
    auto partition = static_cast<HeapPartition>(domain);
#ifdef AK_USE_SYSTEM_ALLOCATOR_INSTRUMENTED
    return ak_kmalloc_aligned(partition, size, alignment);
#else
    return allocate_aligned(partition, size, alignment, Trace::Origin::Rust);
#endif
}

extern "C" void* ladybird_heap_realloc(u8 domain, void* pointer, size_t size)
{
    if (domain >= to_underlying(HeapPartition::Count))
        return nullptr;
    auto partition = static_cast<HeapPartition>(domain);
#ifdef ENABLE_ALLOCATION_TRACING
    return Trace::reallocate(partition, pointer, size, heap_for_partition(partition), Trace::Origin::Rust);
#else
    return ak_krealloc(partition, pointer, size);
#endif
}

extern "C" void ladybird_heap_free(void* pointer)
{
    ak_kfree(pointer);
}

// NB: Each library that links a Rust crate with a per-thread pool has a copy of that pool, and each copy adds its own
//     release function.
static AddOnlyAtomicSet<void (*)(), 8> s_idle_thread_memory_releases;

extern "C" void ladybird_add_idle_thread_memory_release(void (*release)())
{
    s_idle_thread_memory_releases.add(release);
}

void ak_release_idle_thread_memory()
{
    s_idle_thread_memory_releases.for_each([](auto* release) {
        release();
        return IterationDecision::Continue;
    });
}

extern "C" void ladybird_release_idle_thread_memory()
{
    ak_release_idle_thread_memory();
}
