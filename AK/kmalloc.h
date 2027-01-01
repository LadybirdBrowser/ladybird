/*
 * Copyright (c) 2018-2021, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021, Daniel Bertalan <dani@danielbertalan.dev>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Assertions.h>
#include <AK/Checked.h>
#include <AK/Forward.h>
#include <new>
#include <stdlib.h>

// These numbers are part of the allocation trace format. Append new partitions before Count.
enum class HeapPartition {
    General = 0,
    ArrayBuffer = 1,
    Buffer = 2,
    Layout = 3,
    String = 4,
    PointerArray = 5,
    Container = 6,
    HashTable = 7,
    Rust = 8,
    Object = 9,
    RustUnaligned = 10,
    Callable = 11,
    Bytecode = 12,
    ThirdParty = 13,
    Bitmap = 14,
    Count,
};

enum class HeapCollection {
    Idle,
    Force,
};

#ifdef ENABLE_LADYBIRD_ALLOCATOR
bool ak_kmalloc_uses_ladybird_allocator();
#endif

[[nodiscard]] void* ak_kcalloc(size_t count, size_t size);
[[nodiscard]] void* ak_kcalloc(HeapPartition, size_t count, size_t size);
void ak_kfree(void* ptr);
[[nodiscard]] void* ak_kmalloc(size_t size);
[[nodiscard]] void* ak_kmalloc(HeapPartition, size_t size);
[[nodiscard]] void* ak_kmalloc_aligned(size_t size, size_t alignment);
[[nodiscard]] void* ak_kmalloc_aligned(HeapPartition, size_t size, size_t alignment);
[[nodiscard]] void* ak_krealloc(void* ptr, size_t size);
[[nodiscard]] void* ak_krealloc(HeapPartition, void* ptr, size_t size);
[[nodiscard]] size_t ak_kmalloc_usable_size(void const* ptr, size_t requested_size);
void ak_kmalloc_collect(HeapCollection = HeapCollection::Idle);
// To be called in a process that was made with fork(), by its one thread, before that thread allocates much.
void ak_kmalloc_did_fork();
// Gives back the memory that the calling thread keeps outside the allocator for its next jobs, for a thread that goes
// idle (see ladybird_add_idle_thread_memory_release()).
void ak_release_idle_thread_memory();

[[nodiscard]] inline void* kcalloc(size_t count, size_t size)
{
    return ak_kcalloc(count, size);
}

[[nodiscard]] inline void* kcalloc(HeapPartition partition, size_t count, size_t size)
{
    return ak_kcalloc(partition, count, size);
}

inline void kfree(void* ptr)
{
    ak_kfree(ptr);
}

[[nodiscard]] inline void* kmalloc(size_t size)
{
    return ak_kmalloc(size);
}

[[nodiscard]] inline void* kmalloc(HeapPartition partition, size_t size)
{
    return ak_kmalloc(partition, size);
}

[[nodiscard]] inline void* kmalloc_aligned(size_t size, size_t alignment)
{
    return ak_kmalloc_aligned(size, alignment);
}

[[nodiscard]] inline void* kmalloc_aligned(HeapPartition partition, size_t size, size_t alignment)
{
    return ak_kmalloc_aligned(partition, size, alignment);
}

[[nodiscard]] inline void* krealloc(void* ptr, size_t size)
{
    return ak_krealloc(ptr, size);
}

[[nodiscard]] inline void* krealloc(HeapPartition partition, void* ptr, size_t size)
{
    return ak_krealloc(partition, ptr, size);
}

[[nodiscard]] inline size_t kmalloc_usable_size(void const* ptr, size_t requested_size)
{
    return ak_kmalloc_usable_size(ptr, requested_size);
}

using std::nothrow;

namespace AK {

// Use the element type while we still know it. In particular, trivially
// copyable records may contain pointers, and user data may fill a whole
// record. Neither belongs in a heap for individually allocated objects.
template<typename T>
inline constexpr HeapPartition ArrayHeapPartition = [] {
    using U = RemoveCV<T>;
    if constexpr (!IsSame<T, U>)
        return ArrayHeapPartition<U>;
    if constexpr (IsArithmetic<U> || IsEnum<U>)
        return HeapPartition::Buffer;
    if constexpr (IsSpecializationOf<U, Function> || (IsPointer<U> && IsFunction<RemovePointer<U>>))
        return HeapPartition::Callable;
    if constexpr (IsPointer<U> || IsSpecializationOf<U, RefPtr> || IsSpecializationOf<U, NonnullRefPtr>
        || IsSpecializationOf<U, OwnPtr> || IsSpecializationOf<U, NonnullOwnPtr> || IsSpecializationOf<U, WeakPtr>
        || IsSpecializationOf<U, ValueComparingRefPtr> || IsSpecializationOf<U, ValueComparingNonnullRefPtr>)
        return HeapPartition::PointerArray;
    return HeapPartition::Container;
}();

template<typename T, size_t N>
inline constexpr HeapPartition ArrayHeapPartition<Array<T, N>> = ArrayHeapPartition<T>;

}

template<typename T>
[[nodiscard]] inline T* kmalloc_array(size_t count)
{
    AK::Checked<size_t> bytes = count;
    bytes *= sizeof(T);
    if (bytes.has_overflow())
        return nullptr;
    constexpr auto partition = AK::ArrayHeapPartition<T>;
    if constexpr (alignof(T) > alignof(max_align_t))
        return static_cast<T*>(kmalloc_aligned(partition, bytes.value(), alignof(T)));
    return static_cast<T*>(kmalloc(partition, bytes.value()));
}

inline void* kmalloc_array(AK::Checked<size_t> a, AK::Checked<size_t> b)
{
    auto size = a * b;
    VERIFY(!size.has_overflow());
    return kmalloc(size.value());
}

inline void* kmalloc_array(AK::Checked<size_t> a, AK::Checked<size_t> b, AK::Checked<size_t> c)
{
    auto size = a * b * c;
    VERIFY(!size.has_overflow());
    return kmalloc(size.value());
}

#define AK_ALLOC_WITH_KMALLOC_PARTITION(partition)                                                         \
public:                                                                                                    \
    using AllocatedWithKmallocTag [[maybe_unused]] = int;                                                  \
    static constexpr HeapPartition kmalloc_partition() { return partition; }                               \
                                                                                                           \
    static void* operator new(size_t size)                                                                 \
    {                                                                                                      \
        auto* ptr = ak_kmalloc(kmalloc_partition(), size);                                                 \
        VERIFY(ptr);                                                                                       \
        return ptr;                                                                                        \
    }                                                                                                      \
                                                                                                           \
    static void* operator new(size_t size, std::nothrow_t const&) noexcept                                 \
    {                                                                                                      \
        return ak_kmalloc(kmalloc_partition(), size);                                                      \
    }                                                                                                      \
                                                                                                           \
    static void* operator new(size_t size, std::align_val_t alignment)                                     \
    {                                                                                                      \
        auto* ptr = ak_kmalloc_aligned(kmalloc_partition(), size, static_cast<size_t>(alignment));         \
        VERIFY(ptr);                                                                                       \
        return ptr;                                                                                        \
    }                                                                                                      \
                                                                                                           \
    static void* operator new(size_t size, std::align_val_t alignment, std::nothrow_t const&) noexcept     \
    {                                                                                                      \
        return ak_kmalloc_aligned(kmalloc_partition(), size, static_cast<size_t>(alignment));              \
    }                                                                                                      \
                                                                                                           \
    static void* operator new(size_t, void* location) noexcept                                             \
    {                                                                                                      \
        return location;                                                                                   \
    }                                                                                                      \
                                                                                                           \
    static void operator delete(void* ptr) noexcept                                                        \
    {                                                                                                      \
        ak_kfree(ptr);                                                                                     \
    }                                                                                                      \
                                                                                                           \
    static void operator delete(void* ptr, std::nothrow_t const&) noexcept                                 \
    {                                                                                                      \
        ak_kfree(ptr);                                                                                     \
    }                                                                                                      \
                                                                                                           \
    static void operator delete(void* ptr, std::align_val_t) noexcept                                      \
    {                                                                                                      \
        ak_kfree(ptr);                                                                                     \
    }                                                                                                      \
                                                                                                           \
    static void operator delete(void* ptr, std::align_val_t, std::nothrow_t const&) noexcept               \
    {                                                                                                      \
        ak_kfree(ptr);                                                                                     \
    }                                                                                                      \
                                                                                                           \
    static constexpr auto kmalloc_operator_new() { return static_cast<void* (*)(size_t)>(&operator new); } \
    static constexpr auto kmalloc_operator_delete() { return static_cast<void (*)(void*) noexcept>(&operator delete); }

#define AK_ALLOC_WITH_KMALLOC AK_ALLOC_WITH_KMALLOC_PARTITION(HeapPartition::General)

template<typename T>
inline constexpr bool AllocatedWithSystemAllocator = false;

template<typename T>
inline constexpr bool AllocatedWithCustomAllocator = false;

template<typename T>
concept AllocatedWithKmalloc = requires {
    typename RemoveCV<T>::AllocatedWithKmallocTag;
    requires static_cast<void* (*)(size_t)>(&RemoveCV<T>::operator new) == RemoveCV<T>::kmalloc_operator_new();
    requires static_cast<void (*)(void*) noexcept>(&RemoveCV<T>::operator delete) == RemoveCV<T>::kmalloc_operator_delete();
} || AllocatedWithSystemAllocator<RemoveCV<T>> || AllocatedWithCustomAllocator<RemoveCV<T>>;
