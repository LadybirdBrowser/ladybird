/*
 * Copyright (c) 2027-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ByteBuffer.h>
#include <AK/Platform.h>
#include <AK/Vector.h>
#include <AK/kmalloc.h>
#include <Compositor/BackingStoreFactory.h>
#include <Compositor/PaintingSurface.h>
#include <LibGfx/Bitmap.h>
#include <LibTest/TestCase.h>

#if defined(ENABLE_LADYBIRD_ALLOCATOR) && !defined(AK_OS_WINDOWS)

static constexpr Gfx::IntSize size_without_memory { 1024, 1024 };

// Takes up the address space that bitmaps are allocated from, without touching the memory, so that only an allocation
// far smaller than a bitmap of the size above still succeeds.
class ExhaustedBitmapMemory {
public:
    ExhaustedBitmapMemory()
    {
        m_blocks.ensure_capacity(1024);
        for (size_t size = 1 * GiB; size >= 1 * MiB; size /= 2) {
            while (m_blocks.size() < m_blocks.capacity()) {
                auto* block = kmalloc(HeapPartition::Bitmap, size);
                if (!block)
                    break;
                m_blocks.unchecked_append(block);
            }
        }
    }

    ~ExhaustedBitmapMemory()
    {
        for (auto* block : m_blocks)
            kfree(block);
    }

private:
    Vector<void*> m_blocks;
};

TEST_CASE(bitmap_without_memory_is_an_out_of_memory_error)
{
    if (!ak_kmalloc_uses_ladybird_allocator())
        return;

    auto pixels = TRY_OR_FAIL(ByteBuffer::create_zeroed(Gfx::Bitmap::size_in_bytes(Gfx::Bitmap::minimum_pitch(size_without_memory.width(), Gfx::BitmapFormat::BGRA8888), size_without_memory.height())));

    {
        ExhaustedBitmapMemory exhausted_memory;
        errno = 0;
        auto bitmap = Gfx::Bitmap::create(Gfx::BitmapFormat::BGRA8888, size_without_memory);
        EXPECT(bitmap.is_error());
        EXPECT_EQ(bitmap.error().code(), ENOMEM);

        auto bitmap_of_pixels = Gfx::Bitmap::create_with_raw_data(Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied, pixels, size_without_memory);
        EXPECT(bitmap_of_pixels.is_error());
        EXPECT_EQ(bitmap_of_pixels.error().code(), ENOMEM);
    }

    EXPECT(!Gfx::Bitmap::create(Gfx::BitmapFormat::BGRA8888, size_without_memory).is_error());
}

TEST_CASE(other_buffers_still_have_memory_once_bitmaps_have_none)
{
    if (!ak_kmalloc_uses_ladybird_allocator())
        return;

    ExhaustedBitmapMemory exhausted_memory;
    EXPECT(!ByteBuffer::create_uninitialized(64 * MiB).is_error());
}

TEST_CASE(surface_without_memory_is_an_error)
{
    if (!ak_kmalloc_uses_ladybird_allocator())
        return;

    ExhaustedBitmapMemory exhausted_memory;
    EXPECT(Gfx::PaintingSurface::try_create_with_size(size_without_memory, Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied).is_error());
    EXPECT(Compositor::create_backing_store(Compositor::RustFFI::StoreKind::Offscreen, size_without_memory, nullptr).is_error());
}

#endif
