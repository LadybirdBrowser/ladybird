/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/NonnullRefPtr.h>
#include <AK/OwnPtr.h>
#include <AK/RefCounted.h>
#include <AK/Span.h>
#include <AK/Time.h>
#include <AK/WeakPtr.h>
#include <LibMediaCodecs/CodecID.h>
#include <LibWeb/MediaCapture/VideoPictureSource.h>

namespace MediaClient {

class RemoteVideoEncoder;

}

namespace Web::MediaCapture {

// Has a track's pictures encoded in the MediaServer.
class VideoTrackEncoder final
    : public RefCounted<VideoTrackEncoder>
    , public Weakable<VideoTrackEncoder> {
public:
    // Called on the thread the encoder was created on, with each frame in turn.
    // The bytes are only valid during the call.
    using OnFrame = Function<void(Media::CodecID, bool is_key_frame, MonotonicTime captured_at, ReadonlyBytes)>;

    // Supported codecs, in preference order.
    static ReadonlySpan<Media::CodecID> supported_codecs();

    static NonnullRefPtr<VideoTrackEncoder> create(Media::CodecID, NonnullRefPtr<VideoPictureSource>, OnFrame);
    ~VideoTrackEncoder();

    void request_key_frame();

private:
    VideoTrackEncoder(Media::CodecID, NonnullRefPtr<VideoPictureSource>, OnFrame);

    Media::CodecID const m_codec;
    VideoPictureSource::Subscription m_subscription;
    OwnPtr<MediaClient::RemoteVideoEncoder> m_remote_encoder;
    OnFrame m_on_frame;
};

}
