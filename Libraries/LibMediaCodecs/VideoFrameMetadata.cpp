/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Checked.h>
#include <LibGfx/YUVData.h>
#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>
#include <LibMediaCodecs/Limits.h>
#include <LibMediaCodecs/VideoFrame.h>
#include <LibMediaCodecs/VideoFramePool.h>

#include "VideoFrameMetadata.h"

namespace Media {

ErrorOr<FramePlaneLayout> frame_plane_layout(Gfx::IntSize size, u8 bit_depth, Subsampling subsampling, bool has_alpha)
{
    constexpr size_t PLANE_ALIGNMENT = 64;

    auto plane_sizes = TRY(Gfx::YUVData::plane_sizes(size, bit_depth, subsampling));
    if (video_frame_exceeds_limits(size.width(), size.height()))
        return Error::from_string_literal("Video frame is larger than the frame size limit");

    auto u_offset = align_up_to(plane_sizes.y, PLANE_ALIGNMENT);
    auto v_offset = align_up_to(u_offset + plane_sizes.u, PLANE_ALIGNMENT);
    Checked<size_t> checked_total_byte_count = v_offset;
    checked_total_byte_count += plane_sizes.v;
    size_t alpha_offset = 0;
    size_t alpha_size = 0;
    if (has_alpha && !checked_total_byte_count.has_overflow()) {
        alpha_offset = align_up_to(checked_total_byte_count.value(), PLANE_ALIGNMENT);
        alpha_size = plane_sizes.y;
        checked_total_byte_count = alpha_offset;
        checked_total_byte_count += alpha_size;
    }
    if (checked_total_byte_count.has_overflow())
        return Error::from_string_literal("Video frame plane layout overflows");

    return FramePlaneLayout {
        .y_size = plane_sizes.y,
        .u_offset = u_offset,
        .u_size = plane_sizes.u,
        .v_offset = v_offset,
        .v_size = plane_sizes.v,
        .alpha_offset = alpha_offset,
        .alpha_size = alpha_size,
        .total_byte_count = checked_total_byte_count.value(),
    };
}

}

bool ladybird_media_frame_plane_layout(i32 width, i32 height, u8 bit_depth, bool subsampling_x, bool subsampling_y, bool has_alpha, Media::FramePlaneLayout* layout)
{
    auto layout_or_error = Media::frame_plane_layout({ width, height }, bit_depth, { subsampling_x, subsampling_y }, has_alpha);
    if (layout_or_error.is_error())
        return false;
    *layout = layout_or_error.release_value();
    return true;
}

namespace Media {

bool VideoFrameMetadata::is_valid() const
{
    if (duration.is_negative())
        return false;
    if (bit_depth != 8 && bit_depth != 10 && bit_depth != 12)
        return false;
    if (size.width() < 1 || size.height() < 1)
        return false;
    if (video_frame_exceeds_limits(size.width(), size.height()))
        return false;
    // No frame is made with an identity matrix on subsampled planes.
    if (color_metadata.cicp.matrix_coefficients() == MatrixCoefficients::Identity && subsampling != Subsampling::yuv444())
        return false;
    if (alpha_type.has_value() && alpha_type != Gfx::AlphaType::Premultiplied && alpha_type != Gfx::AlphaType::Unpremultiplied)
        return false;
    if (attached_alpha_bit_depth.has_value()) {
        if (!alpha_type.has_value())
            return false;
        if (attached_alpha_bit_depth != 8 && attached_alpha_bit_depth != 10 && attached_alpha_bit_depth != 12)
            return false;
    }
    return color_metadata.cicp.is_valid_or_unspecified();
}

VideoFrameMetadata VideoFrameMetadata::for_frame(VideoFrame const& frame)
{
    return VideoFrameMetadata {
        .timestamp = frame.timestamp(),
        .duration = frame.duration(),
        .size = frame.size().to_type<int>(),
        .bit_depth = frame.bit_depth(),
        .subsampling = frame.subsampling(),
        .color_metadata = frame.color_metadata(),
        .alpha_type = frame.alpha_type(),
        .attached_alpha_bit_depth = frame.attached_alpha().map([](auto const& attached_alpha) { return attached_alpha.bit_depth; }),
    };
}

}

namespace IPC {

template<>
ErrorOr<void> encode(Encoder& encoder, Media::VideoFrameMetadata const& metadata)
{
    TRY(encoder.encode(metadata.timestamp));
    TRY(encoder.encode(metadata.duration));
    TRY(encoder.encode(metadata.size));
    TRY(encoder.encode(metadata.bit_depth));
    TRY(encoder.encode(metadata.subsampling.x()));
    TRY(encoder.encode(metadata.subsampling.y()));
    TRY(encoder.encode(metadata.color_metadata));
    TRY(encoder.encode(metadata.alpha_type));
    TRY(encoder.encode(metadata.attached_alpha_bit_depth));
    return {};
}

template<>
ErrorOr<Media::VideoFrameMetadata> decode(Decoder& decoder)
{
    Media::VideoFrameMetadata metadata;
    metadata.timestamp = TRY(decoder.decode<AK::Duration>());
    metadata.duration = TRY(decoder.decode<AK::Duration>());
    metadata.size = TRY(decoder.decode<Gfx::IntSize>());
    metadata.bit_depth = TRY(decoder.decode<u8>());
    metadata.subsampling = Media::Subsampling {
        TRY(decoder.decode<bool>()),
        TRY(decoder.decode<bool>()),
    };
    metadata.color_metadata = TRY(decoder.decode<Media::ColorMetadata>());
    metadata.alpha_type = TRY(decoder.decode<Optional<Gfx::AlphaType>>());
    metadata.attached_alpha_bit_depth = TRY(decoder.decode<Optional<u8>>());
    if (!metadata.is_valid())
        return Error::from_string_literal("Video frame metadata describes a frame that could not have been decoded");
    return metadata;
}

}
