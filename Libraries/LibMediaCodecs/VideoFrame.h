/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/NonnullRefPtr.h>
#include <LibGfx/YUVData.h>
#include <LibMediaCodecs/Export.h>
#include <LibMediaCodecs/VideoFrameMetadata.h>
#include <LibMediaCodecs/VideoFramePool.h>

namespace Media {

// A frame's pixels and metadata, as libmedia_rust's VideoFrame holds them, without alpha that is held apart from it.
class MEDIACODECS_API VideoFrame {
public:
    // Fails for metadata that no frame could have, and for a buffer smaller than the planes the metadata lays out.
    static ErrorOr<VideoFrame> create(VideoFrameMetadata const&, NonnullRefPtr<VideoFrameStorage>);

    VideoFrameMetadata const& metadata() const { return m_metadata; }
    VideoFrameStorage const& storage() const { return m_storage; }
    Gfx::IntSize size() const { return m_metadata.size; }

private:
    VideoFrame(VideoFrameMetadata const& metadata, NonnullRefPtr<VideoFrameStorage> storage)
        : m_metadata(metadata)
        , m_storage(move(storage))
    {
    }

    VideoFrameMetadata m_metadata;
    NonnullRefPtr<VideoFrameStorage> m_storage;
};

// A frame in a slot of a pool, whose planes the caller fills before anything else sees the frame.
struct VideoFrameToFill {
    VideoFrame frame;
    Gfx::YUVData planes;
};

// Fails while the pool has no slot to give.
MEDIACODECS_API ErrorOr<VideoFrameToFill> acquire_video_frame_to_fill(VideoFramePool&, VideoFrameMetadata const&);

}
