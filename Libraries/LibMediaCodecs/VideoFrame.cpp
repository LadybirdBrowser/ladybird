/*
 * Copyright (c) 2022-2026, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Atomic.h>
#include <LibGfx/Bitmap.h>
#include <LibMediaCodecs/VideoFramePool.h>
#include <LibMediaCodecs/VideoSurface.h>

#include "VideoFrame.h"

namespace Media {

static u64 next_frame_id()
{
    static Atomic<u64> s_next_id { 1 };
    return s_next_id.fetch_add(1, AK::MemoryOrder::memory_order_relaxed);
}

VideoFrame::VideoFrame(
    AK::Duration timestamp,
    AK::Duration duration,
    Gfx::Size<u32> size,
    u8 bit_depth,
    Subsampling subsampling,
    ColorMetadata color_metadata,
    NonnullRefPtr<VideoFrameStorage> storage,
    Optional<Gfx::AlphaType> alpha_type)
    : m_id(next_frame_id())
    , m_timestamp(timestamp)
    , m_duration(duration)
    , m_size(size)
    , m_bit_depth(bit_depth)
    , m_subsampling(subsampling)
    , m_color_metadata(move(color_metadata))
    , m_alpha_type(alpha_type)
    , m_storage(move(storage))
{
    // Only a picture without chroma subsampling can hold RGB, so an identity matrix on any other is a mislabel.
    if (m_color_metadata.cicp.matrix_coefficients() == MatrixCoefficients::Identity && m_subsampling != Subsampling::yuv444())
        m_color_metadata.cicp.set_matrix_coefficients(MatrixCoefficients::Unspecified);
}

VideoFrame::~VideoFrame() = default;

RefPtr<VideoSurface> VideoFrame::surface() const
{
    return m_storage->surface();
}

Core::AnonymousBuffer VideoFrame::pixel_buffer() const
{
    return m_storage->pixel_buffer();
}

Optional<Gfx::AlphaType> VideoFrame::alpha_type_in_storage() const
{
    if (m_attached_alpha.has_value())
        return {};
    return m_alpha_type;
}

ErrorOr<NonnullRefPtr<VideoFrame>> VideoFrame::with_alpha_from(VideoFrame const& alpha_frame, Gfx::AlphaType alpha_type) const
{
    if (alpha_frame.size() != m_size)
        return Error::from_string_literal("A video frame and its alpha differ in size");
    return with_attached_alpha({ alpha_frame.storage(), alpha_frame.bit_depth() }, alpha_type);
}

ErrorOr<NonnullRefPtr<VideoFrame>> VideoFrame::with_attached_alpha(AttachedAlpha attached_alpha, Gfx::AlphaType alpha_type) const
{
    if (m_alpha_type.has_value())
        return Error::from_string_literal("Video frame has alpha already");
    // A surface and a buffer cannot be sampled together, and one decoder decodes both, so they only differ by mistake.
    if ((m_storage->surface() != nullptr) != (attached_alpha.storage->surface() != nullptr))
        return Error::from_string_literal("A video frame and its alpha are not stored alike");
    // The surfaces are sampled and read back as planes of one picture, padding included.
    if (auto surface = m_storage->surface(); surface && surface->size() != attached_alpha.storage->surface()->size())
        return Error::from_string_literal("A video frame and its alpha are in surfaces of different sizes");
    TRY(validate_attached_video_frame_alpha(*attached_alpha.storage, m_size.to_type<int>(), attached_alpha.bit_depth));

    auto frame = TRY(try_make_ref_counted<VideoFrame>(m_timestamp, m_duration, m_size, m_bit_depth, m_subsampling, m_color_metadata, m_storage, Optional<Gfx::AlphaType> { alpha_type }));
    frame->m_attached_alpha = move(attached_alpha);
    return frame;
}

static Optional<Gfx::YUVData> yuv_data_of_color(VideoFrame const& frame)
{
    auto yuv_data = yuv_data_in_buffer(frame.pixel_buffer(), frame.size().to_type<int>(), frame.bit_depth(), frame.subsampling(), frame.cicp(), frame.alpha_type_in_storage());
    if (yuv_data.is_error())
        return {};
    return yuv_data.release_value();
}

Optional<Gfx::YUVData> VideoFrame::yuv_data() const
{
    auto color = yuv_data_of_color(*this);
    if (!color.has_value() || !m_attached_alpha.has_value())
        return color;

    auto alpha_buffer = m_attached_alpha->storage->pixel_buffer();
    if (!alpha_buffer.is_valid() || m_attached_alpha->bit_depth != m_bit_depth)
        return {};
    // The luma plane comes first in a buffer, and is the size of this frame's own.
    Bytes alpha_plane { const_cast<u8*>(alpha_buffer.data<u8 const>()), color->y_data().size() };
    auto yuv_data = Gfx::YUVData::create(color->size(), m_bit_depth, m_subsampling, cicp(), color->y_data(), color->u_data(), color->v_data(), Gfx::YUVData::AlphaPlane { alpha_plane, m_alpha_type.value() });
    if (yuv_data.is_error())
        return {};
    return yuv_data.release_value();
}

ErrorOr<NonnullRefPtr<Gfx::Bitmap>> VideoFrame::to_bitmap() const
{
    auto bitmap = TRY([&]() -> ErrorOr<NonnullRefPtr<Gfx::Bitmap>> {
        if (auto surface = this->surface())
            return surface->read_back_bitmap(cicp(), alpha_type_in_storage());
        auto yuv_data = yuv_data_of_color(*this);
        if (!yuv_data.has_value())
            return Error::from_string_literal("Video frame has no pixels to read");
        return yuv_data->to_bitmap();
    }());
    if (!m_attached_alpha.has_value())
        return bitmap;

    auto alpha_type = m_alpha_type.value();
    if (auto alpha_surface = m_attached_alpha->storage->surface()) {
        TRY(alpha_surface->apply_luma_as_alpha(*bitmap, alpha_type));
        return bitmap;
    }
    auto alpha_buffer = m_attached_alpha->storage->pixel_buffer();
    auto alpha_bit_depth = m_attached_alpha->bit_depth;
    // The luma plane comes first in a buffer, with no padding between its rows.
    auto stride = static_cast<size_t>(m_size.width()) * (alpha_bit_depth > 8 ? 2 : 1);
    TRY(Gfx::apply_alpha_plane_to_bitmap(*bitmap, { alpha_buffer.data<u8 const>(), alpha_buffer.size() }, stride, alpha_bit_depth, 0, alpha_type));
    return bitmap;
}

}
