/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibMediaCodecs/VideoSurface.h>

#ifdef AK_OS_MACOS
#    include <LibGfx/VideoSurfaceImage.h>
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
