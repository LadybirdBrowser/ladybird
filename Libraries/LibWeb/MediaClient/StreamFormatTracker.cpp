/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/MediaClient/StreamFormatTracker.h>

namespace MediaClient {

NonnullOwnPtr<StreamFormatTracker> StreamFormatTracker::create(Media::CodecID codec_id)
{
    auto* tracker = RustFFI::media_client_stream_format_tracker_create(to_underlying(codec_id));
    VERIFY(tracker);
    return adopt_own(*new StreamFormatTracker(tracker));
}

StreamFormatTracker::StreamFormatTracker(RustFFI::StreamFormatTracker* tracker)
    : m_tracker(tracker)
{
}

StreamFormatTracker::~StreamFormatTracker()
{
    RustFFI::media_client_stream_format_tracker_destroy(m_tracker);
}

void StreamFormatTracker::apply_frame_data(ReadonlyBytes data)
{
    RustFFI::media_client_stream_format_tracker_apply_frame_data(m_tracker, data);
}

Optional<Gfx::IntSize> StreamFormatTracker::picture_size() const
{
    i32 width = 0;
    i32 height = 0;
    if (!RustFFI::media_client_stream_format_tracker_picture_size(m_tracker, &width, &height))
        return {};
    return Gfx::IntSize { width, height };
}

}
