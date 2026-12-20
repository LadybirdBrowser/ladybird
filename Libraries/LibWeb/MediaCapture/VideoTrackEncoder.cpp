/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <LibWeb/MediaCapture/VideoTrackEncoder.h>
#include <LibWeb/MediaClient/RemoteVideoEncoder.h>

namespace Web::MediaCapture {

// VP8 is one of the two codecs every WebRTC endpoint has to be able to receive, and the one of them that the bundled
// FFmpeg can encode.
// https://datatracker.ietf.org/doc/html/rfc7742#section-5
// FIXME: The other is H.264, which most calls settle on when they can. Its encoders are in the system's FFmpeg,
//        which the encoder doesn't use.
static constexpr Array SUPPORTED_CODECS { Media::CodecID::VP8 };

ReadonlySpan<Media::CodecID> VideoTrackEncoder::supported_codecs()
{
    return SUPPORTED_CODECS;
}

extern "C" {
// Called by Bindings/Rust/src/web_rtc/rtc_rtp_capabilities.rs.
void web_video_track_encoder_supported_codecs(ReadonlySpan<Media::CodecID>* codecs);
}

void web_video_track_encoder_supported_codecs(ReadonlySpan<Media::CodecID>* codecs)
{
    *codecs = VideoTrackEncoder::supported_codecs();
}

NonnullRefPtr<VideoTrackEncoder> VideoTrackEncoder::create(Media::CodecID codec, RefPtr<VideoPictureSource> source, OnFrame on_frame)
{
    return adopt_ref(*new VideoTrackEncoder(codec, move(source), move(on_frame)));
}

VideoTrackEncoder::VideoTrackEncoder(Media::CodecID codec, RefPtr<VideoPictureSource> source, OnFrame on_frame)
    : m_codec(codec)
    , m_on_frame(move(on_frame))
{
    if (!source)
        source = adopt_ref(*new VideoPictureSource);
    m_subscription.on_subscribe = [this](MediaClient::RemoteLivePictureSource const& remote_source) {
        m_remote_encoder = MediaClient::RemoteVideoEncoder::create(remote_source, m_codec, [weak_self = make_weak_ptr()](bool is_keyframe, MonotonicTime captured_at, ByteBuffer data) {
            if (auto self = weak_self.strong_ref(); self && self->m_on_frame)
                self->m_on_frame(self->m_codec, is_keyframe, captured_at, move(data));
        });
    };
    m_subscription.subscribe(*source);
}

VideoTrackEncoder::~VideoTrackEncoder() = default;

void VideoTrackEncoder::encode(Media::VideoFrame frame, MonotonicTime captured_at)
{
    if (auto* source = m_subscription.source())
        source->deliver(move(frame), captured_at);
}

void VideoTrackEncoder::request_key_frame()
{
    if (auto* source = m_subscription.source())
        source->ensure_remote_source();
    if (m_remote_encoder)
        m_remote_encoder->request_keyframe();
}

void VideoTrackEncoder::stop()
{
    m_on_frame = nullptr;
    m_remote_encoder = nullptr;
    m_subscription.unsubscribe();
}

}
