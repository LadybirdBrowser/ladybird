/*
 * Copyright (c) 2026, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibTest/TestCase.h>

#include <AK/ByteBuffer.h>
#include <AK/FixedArray.h>
#include <AK/Function.h>
#include <AK/JsonValue.h>
#include <AK/String.h>
#include <AK/Utf16FlyString.h>
#include <AK/Utf16String.h>
#include <AK/Utf16StringData.h>
#include <AK/Vector.h>
#include <AK/kmalloc.h>
#if defined(AK_OS_LINUX) || defined(AK_OS_MACOS)
#    include <pthread.h>
#endif

namespace {

struct Record {
    u8 payload[16];
    void* pointer;
};

static_assert(AK::ArrayHeapPartition<u8> == HeapPartition::Buffer);
static_assert(AK::ArrayHeapPartition<HeapPartition> == HeapPartition::Buffer);
static_assert(AK::ArrayHeapPartition<Array<u8, 32>> == HeapPartition::Buffer);
static_assert(AK::ArrayHeapPartition<Record*> == HeapPartition::PointerArray);
static_assert(AK::ArrayHeapPartition<OwnPtr<Record>> == HeapPartition::PointerArray);
static_assert(AK::ArrayHeapPartition<AK::WeakPtr<Record>> == HeapPartition::PointerArray);
static_assert(AK::ArrayHeapPartition<Array<Record*, 2> const> == HeapPartition::PointerArray);
static_assert(AK::ArrayHeapPartition<Record> == HeapPartition::Container);
static_assert(AK::ArrayHeapPartition<Function<void()>> == HeapPartition::Callable);
static_assert(AK::ArrayHeapPartition<void (*)(Record*)> == HeapPartition::Callable);
static_assert(Function<void()>::kmalloc_partition() == HeapPartition::Callable);
static_assert(ByteBuffer::kmalloc_partition() == HeapPartition::Container);
static_assert(Vector<u8, 64>::kmalloc_partition() == HeapPartition::Container);
static_assert(Vector<u8>::kmalloc_partition() == HeapPartition::General);
static_assert(JsonValue::kmalloc_partition() == HeapPartition::Container);
static_assert(Optional<Record>::kmalloc_partition() == HeapPartition::Container);
static_assert(Array<u8, 4096>::kmalloc_partition() == HeapPartition::Buffer);
// These handles can store either a tagged pointer or short inline text.
static_assert(String::kmalloc_partition() == HeapPartition::Container);
static_assert(Utf16String::kmalloc_partition() == HeapPartition::Container);
static_assert(Utf16FlyString::kmalloc_partition() == HeapPartition::Container);
static_assert(AK::Detail::Utf16StringData::kmalloc_partition() == HeapPartition::String);

}

TEST_CASE(classified_array_allocation)
{
    struct alignas(128) Element {
        u8 data[128];
    };
    auto storage = MUST(FixedArray<Element>::create(3));
    EXPECT_EQ(reinterpret_cast<FlatPtr>(storage.data()) % alignof(Element), 0u);
    EXPECT(!kmalloc_array<Element>(SIZE_MAX / sizeof(Element) + 1));
    EXPECT(FixedArray<Element>::create(SIZE_MAX / sizeof(Element) + 1).is_error());

    Vector<Element> vector;
    for (size_t count : { 1, 16, 512 }) {
        vector.ensure_capacity(count);
        EXPECT_EQ(reinterpret_cast<FlatPtr>(vector.data()) % alignof(Element), 0u);
        vector.append(Element { { 42 } });
        EXPECT_EQ(vector.first().data[0], 42);
    }
}

// A struct freed from the general heap must never be handed back as ByteBuffer or Vector storage, or a dangling
// pointer to the struct would read bytes a web page chose. Free one block from the middle of a batch (so its page
// stays with the general heap) and check that no buffer allocation of the same size lands on it.

// Sanitizer builds use the system allocator, which has no partitions and quarantines freed blocks.
#if !(__has_feature(address_sanitizer) || defined(__SANITIZE_ADDRESS__) || defined(HAS_THREAD_SANITIZER))

static constexpr size_t block_size = 64;
static constexpr size_t batch_size = 64;
static constexpr size_t attempts = 1 << 16;

struct FreedBlock {
    Vector<void*> live;
    void* freed { nullptr };
};

static FreedBlock free_one_block(HeapPartition partition)
{
    FreedBlock result;
    for (size_t i = 0; i < batch_size; ++i)
        result.live.append(kmalloc(partition, block_size));
    result.freed = result.live[batch_size / 2];
    kfree(result.freed);
    result.live[batch_size / 2] = nullptr;
    // Flush any delayed frees. The remaining live blocks keep this slab
    // assigned while we test same-domain reuse and cross-domain isolation.
    ak_kmalloc_collect();
    return result;
}

static void release(FreedBlock& block)
{
    for (auto* pointer : block.live) {
        if (pointer)
            kfree(pointer);
    }
}

TEST_CASE(general_block_is_reused_by_general_allocations)
{
    auto block = free_one_block(HeapPartition::General);
    Vector<void*> reclaimed;
    bool found = false;
    for (size_t i = 0; i < attempts && !found; ++i) {
        reclaimed.append(kmalloc(block_size));
        found = reclaimed.last() == block.freed;
    }
    EXPECT(found);
    for (auto* pointer : reclaimed)
        kfree(pointer);
    release(block);
}

TEST_CASE(general_block_is_never_reused_by_byte_buffer_storage)
{
    auto block = free_one_block(HeapPartition::General);
    Vector<ByteBuffer> buffers;
    for (size_t i = 0; i < attempts; ++i) {
        auto buffer = MUST(ByteBuffer::create_uninitialized(block_size));
        EXPECT_NE(static_cast<void*>(buffer.data()), block.freed);
        buffers.append(move(buffer));
    }
    release(block);
}

TEST_CASE(pointer_vector_storage_has_its_own_partition)
{
    auto block = free_one_block(HeapPartition::PointerArray);
    auto general = free_one_block(HeapPartition::General);
    auto buffer = free_one_block(HeapPartition::Buffer);
    Vector<Vector<void*>> vectors;
    bool found = false;
    for (size_t i = 0; i < attempts && !found; ++i) {
        Vector<void*> vector;
        vector.resize(block_size / sizeof(void*));
        EXPECT_NE(static_cast<void*>(vector.data()), general.freed);
        EXPECT_NE(static_cast<void*>(vector.data()), buffer.freed);
        found = static_cast<void*>(vector.data()) == block.freed;
        vectors.append(move(vector));
    }
    EXPECT(found);
    release(buffer);
    release(general);
    release(block);
}

TEST_CASE(general_block_is_never_reused_by_byte_vector_storage)
{
    auto block = free_one_block(HeapPartition::General);
    Vector<Vector<u8>> vectors;
    for (size_t i = 0; i < attempts; ++i) {
        Vector<u8> vector;
        vector.resize(block_size);
        EXPECT_NE(static_cast<void*>(vector.data()), block.freed);
        vectors.append(move(vector));
    }
    release(block);
}

TEST_CASE(fixed_array_uses_the_element_partition)
{
    auto block = free_one_block(HeapPartition::Buffer);
    auto general = free_one_block(HeapPartition::General);
    Vector<FixedArray<u8>> arrays;
    bool found = false;
    for (size_t i = 0; i < attempts && !found; ++i) {
        auto array = MUST(FixedArray<u8>::create(block_size));
        EXPECT_NE(static_cast<void*>(array.data()), general.freed);
        found = static_cast<void*>(array.data()) == block.freed;
        arrays.append(move(array));
    }
    EXPECT(found);
    release(general);
    release(block);
}

#endif

// mimalloc frees thread-owned heaps from a pthread key destructor. Another
// pthread key may still run after that and make an allocation in the same
// partition. Neither path may use a heap that mimalloc has already deleted.
#if defined(AK_OS_LINUX) || defined(AK_OS_MACOS)
TEST_CASE(partition_allocation_during_late_thread_cleanup)
{
    pthread_key_t key;
    auto run = [](void* argument) -> void* {
        auto* key = static_cast<pthread_key_t*>(argument);
        auto* initial = kmalloc(HeapPartition::PointerArray, 64);
        VERIFY(initial);
        kfree(initial);
        VERIFY(pthread_key_create(key, [](void* value) {
            auto* pointer = kmalloc(HeapPartition::PointerArray, 64);
            VERIFY(pointer);
            kfree(pointer);
            (void)value;
        }) == 0);
        VERIFY(pthread_setspecific(*key, reinterpret_cast<void*>(1)) == 0);
        return nullptr;
    };
    pthread_t thread;
    VERIFY(pthread_create(&thread, nullptr, run, &key) == 0);
    VERIFY(pthread_join(thread, nullptr) == 0);
    VERIFY(pthread_key_delete(key) == 0);
}
#endif
