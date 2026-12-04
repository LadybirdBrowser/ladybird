/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AllOf.h>
#include <AK/CharacterTypes.h>
#include <LibGfx/Bitmap.h>
#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>
#include <LibMediaCodecs/VideoSurface.h>

#ifdef AK_OS_MACOS
#    include <LibGfx/VideoSurfaceImage.h>
#endif
#ifdef AK_OS_WINDOWS
#    include <LibIPC/File.h>
#endif

namespace Media {

VideoSurface::~VideoSurface() = default;

Gfx::IntSize VideoSurface::size() const
{
#if defined(AK_OS_MACOS)
    return { static_cast<int>(m_io_surface.plane_width(0)), static_cast<int>(m_io_surface.plane_height(0)) };
#elif defined(AK_OS_LINUX)
    return m_dma_buf.size;
#elif defined(AK_OS_WINDOWS)
    return m_size;
#else
    return {};
#endif
}

Subsampling VideoSurface::subsampling() const
{
#if defined(AK_OS_MACOS)
    if (auto format = Gfx::video_surface_pixel_format(m_io_surface.pixel_format()); format.has_value())
        return format->subsampling;
#endif
    // Every other surface a decoder hands out is NV12 or P010.
    return Subsampling::yuv420();
}

bool VideoSurface::has_alpha() const
{
#if defined(AK_OS_MACOS)
    if (auto format = Gfx::video_surface_pixel_format(m_io_surface.pixel_format()); format.has_value())
        return format->has_alpha;
#endif
    return false;
}

String VideoSurface::describe_format() const
{
#if defined(AK_OS_MACOS)
    auto pixel_format = m_io_surface.pixel_format();
    char four_character_code[] = {
        static_cast<char>(pixel_format >> 24),
        static_cast<char>((pixel_format >> 16) & 0xff),
        static_cast<char>((pixel_format >> 8) & 0xff),
        static_cast<char>(pixel_format & 0xff),
    };
    if (!all_of(ReadonlySpan<char> { four_character_code }, is_ascii_printable))
        return MUST(String::formatted("IOSurface {:#010x}", pixel_format));
    return MUST(String::formatted("IOSurface {}", StringView { four_character_code, sizeof(four_character_code) }));
#elif defined(AK_OS_LINUX)
    return MUST(String::formatted("dma-buf {}", m_dma_buf.format()));
#elif defined(AK_OS_WINDOWS)
    return m_bit_depth > 8 ? "Direct3D 12 P010"_string : "Direct3D 12 NV12"_string;
#else
    return "Surface"_string;
#endif
}

ErrorOr<NonnullRefPtr<Gfx::Bitmap>> VideoSurface::read_back_bitmap([[maybe_unused]] CodingIndependentCodePoints const& cicp, [[maybe_unused]] Optional<Gfx::AlphaType> alpha_type) const
{
#ifdef AK_OS_MACOS
    return Gfx::bitmap_from_video_surface(m_io_surface, cicp, alpha_type);
#else
    return Error::from_string_literal("This process cannot read the video surface's pixels back");
#endif
}

ErrorOr<void> VideoSurface::apply_luma_as_alpha([[maybe_unused]] Gfx::Bitmap& bitmap, [[maybe_unused]] Gfx::AlphaType alpha_type) const
{
#ifdef AK_OS_MACOS
    return Gfx::apply_luma_of_video_surface_as_alpha(m_io_surface, bitmap, alpha_type);
#else
    return Error::from_string_literal("This process cannot read the video surface's pixels back");
#endif
}

#ifdef AK_OS_MACOS

ErrorOr<NonnullRefPtr<VideoSurface>> VideoSurface::create(Core::IOSurfaceHandle io_surface)
{
    auto id = io_surface.id();
    return adopt_nonnull_ref_or_enomem(new (nothrow) VideoSurface(move(io_surface), id));
}

ErrorOr<NonnullRefPtr<VideoSurface>> VideoSurface::create_from_mach_port(Core::MachPort const& port)
{
    auto io_surface = TRY(Core::IOSurfaceHandle::from_mach_port(port));
    TRY(Gfx::validate_video_surface(io_surface));
    return create(move(io_surface));
}

#endif

#ifdef AK_OS_LINUX

ErrorOr<NonnullRefPtr<VideoSurface>> VideoSurface::create_from_dma_buf(u64 id, Gfx::LinuxDmaBufHandle dma_buf)
{
    return adopt_nonnull_ref_or_enomem(new (nothrow) VideoSurface(id, move(dma_buf)));
}

#endif

#ifdef AK_OS_WINDOWS

ErrorOr<NonnullRefPtr<VideoSurface>> VideoSurface::create_from_shared_texture(u64 id, Core::Handle shared_handle, Gfx::IntSize size, u8 bit_depth)
{
    if (size.is_empty() || bit_depth < 8 || bit_depth > 10)
        return Error::from_string_literal("A shared video texture must be non-empty and hold 8 or 10 bits per sample");
    return adopt_nonnull_ref_or_enomem(new (nothrow) VideoSurface(id, move(shared_handle), size, bit_depth));
}

#endif

}

namespace IPC {

template<>
ErrorOr<void> encode([[maybe_unused]] Encoder& encoder, [[maybe_unused]] NonnullRefPtr<Media::VideoSurface> const& surface)
{
#if defined(AK_OS_MACOS)
    TRY(encoder.append_attachment(Attachment::from_mach_port(surface->create_mach_port(), Core::MachPort::MessageRight::MoveSend)));
    return {};
#elif defined(AK_OS_LINUX)
    TRY(encoder.encode(surface->id()));
    TRY(encoder.encode(surface->dma_buf()));
    return {};
#elif defined(AK_OS_WINDOWS)
    TRY(encoder.encode(surface->id()));
    TRY(encoder.encode(surface->size()));
    TRY(encoder.encode(surface->bit_depth()));
    TRY(encoder.encode(IPC::File::adopt_handle(TRY(surface->shared_texture_handle().duplicate()))));
    return {};
#else
    return Error::from_string_literal("This platform has no video surfaces to encode");
#endif
}

template<>
ErrorOr<NonnullRefPtr<Media::VideoSurface>> decode([[maybe_unused]] Decoder& decoder)
{
#if defined(AK_OS_MACOS)
    auto attachment = TRY(decoder.attachments().try_dequeue());
    if (attachment.message_right() != Core::MachPort::MessageRight::MoveSend)
        return Error::from_string_literal("VideoSurface attachment is not a moved send right");
    return TRY(Media::VideoSurface::create_from_mach_port(attachment.release_mach_port()));
#elif defined(AK_OS_LINUX)
    auto id = TRY(decoder.decode<u64>());
    auto dma_buf = TRY(decoder.decode<Gfx::LinuxDmaBufHandle>());
    return TRY(Media::VideoSurface::create_from_dma_buf(id, move(dma_buf)));
#elif defined(AK_OS_WINDOWS)
    auto id = TRY(decoder.decode<u64>());
    auto size = TRY(decoder.decode<Gfx::IntSize>());
    auto bit_depth = TRY(decoder.decode<u8>());
    auto shared_handle = TRY(decoder.decode<IPC::File>()).take_handle();
    return TRY(Media::VideoSurface::create_from_shared_texture(id, move(shared_handle), size, bit_depth));
#else
    return Error::from_string_literal("This platform has no video surfaces to decode");
#endif
}

}
