/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteBuffer.h>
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
    using OnFrame = Function<void(Media::CodecID, bool is_key_frame, MonotonicTime captured_at, ByteBuffer)>;

    // Supported codecs, in preference order.
    static ReadonlySpan<Media::CodecID> supported_codecs();

    static NonnullRefPtr<VideoTrackEncoder> create(Media::CodecID, RefPtr<VideoPictureSource>, OnFrame);
    ~VideoTrackEncoder();

    // For the black pictures of a disabled sender, which has no track source to subscribe to.
    void encode(Media::VideoFrame, MonotonicTime captured_at);
    void request_key_frame();
    // Stops frame delivery. Call on the creating thread before releasing the last reference.
    void stop();

private:
    VideoTrackEncoder(Media::CodecID, RefPtr<VideoPictureSource>, OnFrame);

    Media::CodecID const m_codec;
    VideoPictureSource::Subscription m_subscription;
    OwnPtr<MediaClient::RemoteVideoEncoder> m_remote_encoder;
    OnFrame m_on_frame;
};

}
