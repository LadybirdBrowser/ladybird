/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibMediaCodecs/VideoFrame.h>

namespace Media {

ErrorOr<VideoFrame> VideoFrame::create(VideoFrameMetadata const& metadata, NonnullRefPtr<VideoFrameStorage> storage)
{
    if (!metadata.is_valid())
        return Error::from_string_literal("Video frame metadata describes a frame that could not have been made");
    if (metadata.attached_alpha_bit_depth.has_value())
        return Error::from_string_literal("Video frame has alpha that is held apart from it");
    if (auto buffer = storage->pixel_buffer(); buffer.is_valid()) {
        auto layout = TRY(frame_plane_layout(metadata.size, metadata.bit_depth, metadata.subsampling, metadata.alpha_type.has_value()));
        if (layout.total_byte_count > buffer.size())
            return Error::from_string_literal("Video frame format does not fit its buffer");
    }
    return VideoFrame { metadata, move(storage) };
}

ErrorOr<VideoFrameToFill> acquire_video_frame_to_fill(VideoFramePool& pool, VideoFrameMetadata const& metadata)
{
    auto layout = TRY(frame_plane_layout(metadata.size, metadata.bit_depth, metadata.subsampling, metadata.alpha_type.has_value()));
    auto slot = pool.try_acquire(layout.total_byte_count);
    if (!slot.has_value())
        return Error::from_string_literal("Video frame pool has no free slot");
    auto planes = TRY(yuv_data_in_slot(slot->bytes, metadata.size, metadata.bit_depth, metadata.subsampling, metadata.color_metadata.cicp, metadata.alpha_type));
    auto frame = TRY(VideoFrame::create(metadata, move(slot->storage)));
    return VideoFrameToFill { .frame = move(frame), .planes = move(planes) };
}

}
