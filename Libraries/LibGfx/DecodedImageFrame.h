/*
 * Copyright (c) 2026, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Atomic.h>
#include <AK/AtomicRefCounted.h>
#include <AK/Error.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Span.h>
#include <AK/kmalloc.h>
#include <LibCore/AnonymousBuffer.h>
#include <LibGC/Forward.h>
#include <LibGfx/Bitmap.h>
#include <LibGfx/ColorSpace.h>
#include <LibGfx/Forward.h>
#include <LibGfx/GainMap.h>
#include <LibGfx/RasterizerData.h>
#include <LibGfx/Rect.h>
#include <LibIPC/Forward.h>

#ifdef AK_OS_MACOS
#    include <LibCore/IOSurface.h>
#endif

namespace Gfx {

struct DecodedGainMap;
struct DecodedImageFrameRasterizerData;

class DecodedImageFrame final {
public:
    AK_ALLOC_WITH_KMALLOC;

    // Copies of a frame share one of these, so that the last of them going away can be observed.
    class SharedIdentity final : public AtomicRefCounted<SharedIdentity> {
    public:
        AK_ALLOC_WITH_KMALLOC;

        explicit SharedIdentity(u64 id)
            : m_id(id)
        {
        }
        ~SharedIdentity();

        u64 id() const { return m_id; }
        DecodedGainMap const* gain_map() const { return m_gain_map.ptr(); }

        auto const& rasterizer_data() const { return m_rasterizer_data; }

    private:
        friend class DecodedImageFrame;

        u64 m_id { 0 };
        RefPtr<DecodedGainMap const> m_gain_map;
        Optional<IntSize> m_natural_size;
        u64 m_image_id { 0 };
        RasterizerDataSlot<DecodedImageFrameRasterizerData> m_rasterizer_data;
    };

    using IdentityDestructionObserver = void (*)(SharedIdentity const&);
    static void set_identity_destruction_observer(IdentityDestructionObserver);

    static ErrorOr<DecodedImageFrame> create(Bitmap const&, ColorSpace = {}, Optional<GainMap> = {});
    static ErrorOr<DecodedImageFrame> create_over_shared_memory(Core::AnonymousBuffer shared_memory, size_t offset_of_pixels, IntSize, BitmapFormat, AlphaType, ColorSpace = {});
#ifdef AK_OS_MACOS
    static ErrorOr<DecodedImageFrame> create_over_iosurface(Core::IOSurfaceHandle, IntSize, BitmapFormat, AlphaType, ColorSpace = {});
#endif

    // For the same pixels decoded again, which caches keyed by the id of a frame may still hold.
    static ErrorOr<DecodedImageFrame> create_with_id(u64 id, Bitmap const&, ColorSpace = {}, Optional<GainMap> = {});

    DecodedImageFrame with_new_id() const;

    DecodedImageFrame with_pixels_reinterpreted_in(ColorSpace color_space) const
    {
        auto frame = with_new_id();
        frame.m_color_space = move(color_space);
        return frame;
    }

    DecodedGainMap const* gain_map() const { return m_identity->gain_map(); }
    ColorSpace const& color_space() const { return m_color_space; }
    u64 id() const { return m_identity->id(); }
    SharedIdentity const& identity() const { return m_identity; }

    BitmapFormat format() const { return m_format; }
    AlphaType alpha_type() const { return m_alpha_type; }

    int width() const { return m_size.width(); }
    int height() const { return m_size.height(); }
    IntRect rect() const { return { {}, m_size }; }
    IntSize size() const { return m_size; }

    // The size of the image in its own pixels, of which the frame may hold a reduction. Only the process that decoded
    // the image knows it, so a frame received over IPC has its own size. Copies of the frame share it, so it is set
    // before the frame is handed out.
    IntSize natural_size() const { return m_identity->m_natural_size.value_or(m_size); }
    void set_natural_size(IntSize natural_size) { m_identity->m_natural_size = natural_size; }

    // An id that the image's frames at every size share, or 0 for an image that is only decoded at one size. Like the
    // natural size, a frame received over IPC does not have it, and copies of the frame share it.
    u64 image_id() const { return m_identity->m_image_id; }
    void set_image_id(u64 image_id) { m_identity->m_image_id = image_id; }

    size_t pitch() const { return m_pitch; }
    size_t size_in_bytes() const { return Bitmap::size_in_bytes(m_pitch, m_size.height()); }
    ReadonlyBytes pixels() const { return { m_pixels, size_in_bytes() }; }

    // Invalid for a frame whose pixels are in an IOSurface.
    Core::AnonymousBuffer const& shared_memory() const { return m_shared_memory; }
    size_t offset_of_pixels() const { return m_offset_of_pixels; }

#ifdef AK_OS_MACOS
    Core::IOSurfaceHandle const* iosurface() const { return m_iosurface ? &m_iosurface->handle : nullptr; }
#endif

    bool has_same_pixels_as(DecodedImageFrame const& other) const { return m_pixels == other.m_pixels; }
    bool pixels_are_held_elsewhere() const
    {
#ifdef AK_OS_MACOS
        if (m_iosurface)
            return m_iosurface->ref_count() > 1;
#endif
        return m_shared_memory.has_other_holders();
    }

    NonnullRefPtr<Bitmap const> bitmap_sharing_pixels() const;

private:
    template<typename T>
    friend ErrorOr<T> IPC::decode(IPC::Decoder&);

    static ErrorOr<DecodedImageFrame> create_base_frame(Bitmap const&, ColorSpace);
    ErrorOr<void> set_gain_map(Optional<GainMap> const&);
    void set_gain_map(NonnullRefPtr<DecodedGainMap const>);

#ifdef AK_OS_MACOS
    // Copies of a frame share one of these, so that whether anything else holds the pixels is a matter of counting.
    struct SharedIOSurface : public AtomicRefCounted<SharedIOSurface> {
        explicit SharedIOSurface(Core::IOSurfaceHandle handle)
            : handle(move(handle))
        {
        }

        Core::IOSurfaceHandle handle;
    };
#endif

    DecodedImageFrame(Core::AnonymousBuffer shared_memory, size_t offset_of_pixels, IntSize size, BitmapFormat format, AlphaType alpha_type, ColorSpace color_space)
        : m_identity(adopt_ref(*new SharedIdentity(next_id())))
        , m_shared_memory(move(shared_memory))
        , m_offset_of_pixels(offset_of_pixels)
        , m_pixels(m_shared_memory.data<u8>() + offset_of_pixels)
        , m_pitch(Bitmap::minimum_pitch(size.width(), format))
        , m_size(size)
        , m_format(format)
        , m_alpha_type(alpha_type)
        , m_color_space(move(color_space))
    {
    }

#ifdef AK_OS_MACOS
    DecodedImageFrame(NonnullRefPtr<SharedIOSurface> iosurface, IntSize size, BitmapFormat format, AlphaType alpha_type, ColorSpace color_space)
        : m_identity(adopt_ref(*new SharedIdentity(next_id())))
        , m_iosurface(move(iosurface))
        , m_pixels(static_cast<u8 const*>(m_iosurface->handle.data()))
        , m_pitch(m_iosurface->handle.bytes_per_row())
        , m_size(size)
        , m_format(format)
        , m_alpha_type(alpha_type)
        , m_color_space(move(color_space))
    {
    }
#endif

    static u64 next_id()
    {
        static Atomic<u64> s_next_id { 1 };
        return s_next_id.fetch_add(1, AK::MemoryOrder::memory_order_relaxed);
    }

    NonnullRefPtr<SharedIdentity> m_identity;
    Core::AnonymousBuffer m_shared_memory;
    size_t m_offset_of_pixels { 0 };
#ifdef AK_OS_MACOS
    RefPtr<SharedIOSurface> m_iosurface;
#endif
    u8 const* m_pixels { nullptr };
    size_t m_pitch { 0 };
    IntSize m_size;
    BitmapFormat m_format { BitmapFormat::Invalid };
    AlphaType m_alpha_type { AlphaType::Premultiplied };
    ColorSpace m_color_space;
};

struct DecodedGainMap : public AtomicRefCounted<DecodedGainMap> {
    AK_ALLOC_WITH_KMALLOC;

    DecodedGainMap(DecodedImageFrame image, GainMapMetadata metadata)
        : image(move(image))
        , metadata(metadata)
    {
    }

    DecodedImageFrame image;
    GainMapMetadata metadata;
};

}

namespace IPC {

template<>
ErrorOr<void> encode(Encoder&, Gfx::DecodedImageFrame const&);

template<>
ErrorOr<Gfx::DecodedImageFrame> decode(Decoder&);

}

GC_UNTRACED_CAPTURE(Gfx::DecodedImageFrame);
