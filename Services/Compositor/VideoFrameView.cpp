/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/StdLibExtras.h>
#include <Compositor/VideoFrameView.h>
#include <LibGfx/Bitmap.h>
#include <LibMediaCodecs/DecoderFFI.h>
#include <LibMediaCodecs/VideoFramePool.h>

#ifdef AK_OS_MACOS
#    include <LibCore/IOSurface.h>
#    include <LibGfx/VideoSurfaceImage.h>
#endif

#ifdef USE_VULKAN_DMABUF_IMAGES
#    include <LibIPC/File.h>
#endif

namespace Compositor {

#ifdef USE_VULKAN_DMABUF_IMAGES
ErrorOr<Gfx::LinuxDmaBufHandle> dma_buf_of_video_surface(VideoFramePixelsView const& surface)
{
    Gfx::LinuxDmaBufHandle dma_buf;
    dma_buf.size = { surface.surface_width, surface.surface_height };
    dma_buf.drm_format = surface.drm_format;
    dma_buf.modifier = surface.drm_modifier;
    for (u32 i = 0; i < surface.dma_buf_object_count; i++)
        dma_buf.objects.append(TRY(IPC::File::clone_fd(surface.dma_buf_objects[i])));
    for (u32 i = 0; i < surface.dma_buf_plane_count; i++) {
        auto const& plane = surface.dma_buf_planes[i];
        dma_buf.planes.append({ .object_index = plane.object_index, .offset = plane.offset, .pitch = plane.pitch });
    }
    return dma_buf;
}
#endif

AK::Duration timestamp_of(VideoFrameView const& frame)
{
    return AK::SharedMemoryCodec<AK::Duration>::decode(frame.timestamp).value();
}

Gfx::IntSize size_of(VideoFrameView const& frame)
{
    return Gfx::Size<u32> { frame.width, frame.height }.to_type<int>();
}

Media::Subsampling subsampling_of(VideoFrameView const& frame)
{
    return { frame.subsampling_x, frame.subsampling_y };
}

Media::ColorMetadata color_metadata_of(VideoFrameView const& frame)
{
    return Media::color_metadata_from_ffi(frame.color_metadata);
}

Media::CodingIndependentCodePoints cicp_of(VideoFrameView const& frame)
{
    return color_metadata_of(frame).cicp;
}

Optional<Gfx::AlphaType> alpha_type_of(VideoFrameView const& frame)
{
    if (!frame.has_alpha_type)
        return {};
    return frame.alpha_type;
}

Optional<Gfx::AlphaType> alpha_type_in_storage_of(VideoFrameView const& frame)
{
    if (frame.has_attached_alpha)
        return {};
    return alpha_type_of(frame);
}

bool pixels_are_in_surface(VideoFramePixelsView const& pixels)
{
#if defined(AK_OS_MACOS)
    return pixels.io_surface != nullptr;
#elif defined(AK_OS_LINUX)
    return pixels.dma_buf_object_count > 0;
#elif defined(AK_OS_WINDOWS)
    return pixels.shared_texture != nullptr;
#else
    (void)pixels;
    return false;
#endif
}

bool pixels_are_in_buffer(VideoFramePixelsView const& pixels)
{
    return pixels.mapping != nullptr && pixels.mapping_size > 0;
}

static Optional<Gfx::YUVData> yuv_data_of_color(VideoFrameView const& frame)
{
    if (!pixels_are_in_buffer(frame.pixels))
        return {};
    Bytes bytes { const_cast<u8*>(frame.pixels.mapping), frame.pixels.mapping_size };
    auto yuv_data = Media::yuv_data_in_slot(bytes, size_of(frame), frame.bit_depth, subsampling_of(frame), cicp_of(frame), alpha_type_in_storage_of(frame));
    if (yuv_data.is_error())
        return {};
    return yuv_data.release_value();
}

Optional<Gfx::YUVData> yuv_data_of(VideoFrameView const& frame)
{
    auto color = yuv_data_of_color(frame);
    if (!color.has_value() || !frame.has_attached_alpha)
        return color;

    if (!pixels_are_in_buffer(frame.attached_alpha_pixels) || frame.attached_alpha_bit_depth != frame.bit_depth)
        return {};
    // The luma plane comes first in a buffer, and is the size of this frame's own.
    Bytes alpha_plane { const_cast<u8*>(frame.attached_alpha_pixels.mapping), color->y_data().size() };
    auto yuv_data = Gfx::YUVData::create(color->size(), frame.bit_depth, subsampling_of(frame), cicp_of(frame), color->y_data(), color->u_data(), color->v_data(), Gfx::YUVData::AlphaPlane { alpha_plane, alpha_type_of(frame).value() });
    if (yuv_data.is_error())
        return {};
    return yuv_data.release_value();
}

static ErrorOr<NonnullRefPtr<Gfx::Bitmap>> read_back_bitmap_of_surface([[maybe_unused]] VideoFramePixelsView const& pixels, [[maybe_unused]] Media::CodingIndependentCodePoints const& cicp, [[maybe_unused]] Optional<Gfx::AlphaType> alpha_type)
{
#ifdef AK_OS_MACOS
    return Gfx::bitmap_from_video_surface(Core::IOSurfaceHandle::from_ref(pixels.io_surface), cicp, alpha_type);
#else
    return Error::from_string_literal("This process cannot read the video surface's pixels back");
#endif
}

static ErrorOr<void> apply_luma_of_surface_as_alpha([[maybe_unused]] VideoFramePixelsView const& pixels, [[maybe_unused]] Gfx::Bitmap& bitmap, [[maybe_unused]] Gfx::AlphaType alpha_type)
{
#ifdef AK_OS_MACOS
    return Gfx::apply_luma_of_video_surface_as_alpha(Core::IOSurfaceHandle::from_ref(pixels.io_surface), bitmap, alpha_type);
#else
    return Error::from_string_literal("This process cannot read the video surface's pixels back");
#endif
}

ErrorOr<NonnullRefPtr<Gfx::Bitmap>> bitmap_of(VideoFrameView const& frame)
{
    auto bitmap = TRY([&]() -> ErrorOr<NonnullRefPtr<Gfx::Bitmap>> {
        if (pixels_are_in_surface(frame.pixels))
            return read_back_bitmap_of_surface(frame.pixels, cicp_of(frame), alpha_type_in_storage_of(frame));
        auto yuv_data = yuv_data_of_color(frame);
        if (!yuv_data.has_value())
            return Error::from_string_literal("Video frame has no pixels to read");
        return yuv_data->to_bitmap();
    }());
    if (!frame.has_attached_alpha)
        return bitmap;

    auto alpha_type = alpha_type_of(frame).value();
    if (pixels_are_in_surface(frame.attached_alpha_pixels)) {
        TRY(apply_luma_of_surface_as_alpha(frame.attached_alpha_pixels, *bitmap, alpha_type));
        return bitmap;
    }
    auto alpha_bit_depth = frame.attached_alpha_bit_depth;
    // The luma plane comes first in a buffer, with no padding between its rows.
    auto stride = static_cast<size_t>(frame.width) * (alpha_bit_depth > 8 ? 2 : 1);
    TRY(Gfx::apply_alpha_plane_to_bitmap(*bitmap, { frame.attached_alpha_pixels.mapping, frame.attached_alpha_pixels.mapping_size }, stride, alpha_bit_depth, 0, alpha_type));
    return bitmap;
}

Optional<RetainedVideoFrame> RetainedVideoFrame::adopt(LadybirdMediaRustVideoFrame const* frame)
{
    if (!frame)
        return {};
    return RetainedVideoFrame { frame };
}

RetainedVideoFrame::RetainedVideoFrame(LadybirdMediaRustVideoFrame const* frame)
    : m_frame(frame)
{
    ladybird_media_rust_video_frame_view(m_frame, &m_view);
}

RetainedVideoFrame::RetainedVideoFrame(RetainedVideoFrame const& other)
    : m_frame(other.m_frame)
    , m_view(other.m_view)
{
    ladybird_media_rust_video_frame_retain(m_frame);
}

RetainedVideoFrame::RetainedVideoFrame(RetainedVideoFrame&& other)
    : m_frame(exchange(other.m_frame, nullptr))
    , m_view(other.m_view)
{
}

RetainedVideoFrame& RetainedVideoFrame::operator=(RetainedVideoFrame const& other)
{
    if (this != &other) {
        RetainedVideoFrame copy { other };
        swap(m_frame, copy.m_frame);
        swap(m_view, copy.m_view);
    }
    return *this;
}

RetainedVideoFrame& RetainedVideoFrame::operator=(RetainedVideoFrame&& other)
{
    if (this != &other) {
        swap(m_frame, other.m_frame);
        swap(m_view, other.m_view);
    }
    return *this;
}

RetainedVideoFrame::~RetainedVideoFrame()
{
    if (m_frame)
        ladybird_media_rust_video_frame_release(m_frame);
}

LadybirdMediaRustVideoFrame const* RetainedVideoFrame::retained_for_rust() const
{
    ladybird_media_rust_video_frame_retain(m_frame);
    return m_frame;
}

}
