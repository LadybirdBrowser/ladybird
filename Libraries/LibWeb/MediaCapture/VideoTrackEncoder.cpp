/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <AK/Debug.h>
#include <LibWeb/MediaCapture/VideoTrackEncoder.h>
#include <LibWeb/MediaClient/Client.h>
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

void VideoFrameLendingQueue::wait_for_turn(VideoTrackEncoder& encoder)
{
    if (!m_waiting_encoders.contains([&](auto const& waiting) { return waiting.ptr() == &encoder; }))
        m_waiting_encoders.append(encoder.make_weak_ptr());
    give_turns();
}

void VideoFrameLendingQueue::stop_waiting(VideoTrackEncoder& encoder)
{
    m_waiting_encoders.remove_first_matching([&](auto const& waiting) { return waiting.ptr() == &encoder; });
}

void VideoFrameLendingQueue::frame_came_back()
{
    m_a_frame_is_lent = false;
    give_turns();
}

void VideoFrameLendingQueue::give_turns()
{
    // NB: A frame that can't be sent comes back while it is being lent, which calls this again.
    if (m_is_giving_turns)
        return;
    m_is_giving_turns = true;
    while (!m_a_frame_is_lent && !m_waiting_encoders.is_empty()) {
        auto encoder = m_waiting_encoders.take_first().strong_ref();
        if (!encoder)
            continue;
        m_a_frame_is_lent = true;
        if (!encoder->lend_pending_frame())
            m_a_frame_is_lent = false;
    }
    m_is_giving_turns = false;
}

NonnullRefPtr<VideoTrackEncoder> VideoTrackEncoder::create(Media::CodecID codec, NonnullRefPtr<VideoFrameLendingQueue> lending_queue, OnFrame on_frame)
{
    return adopt_ref(*new VideoTrackEncoder(codec, move(lending_queue), move(on_frame)));
}

VideoTrackEncoder::VideoTrackEncoder(Media::CodecID codec, NonnullRefPtr<VideoFrameLendingQueue> lending_queue, OnFrame on_frame)
    : m_codec(codec)
    , m_lending_queue(move(lending_queue))
    , m_on_frame(move(on_frame))
{
}

VideoTrackEncoder::~VideoTrackEncoder() = default;

void VideoTrackEncoder::encode(Media::VideoFrame frame, MonotonicTime captured_at)
{
    if (!m_on_frame)
        return;
    if (!MediaClient::RemoteVideoEncoder::takes_picture(frame)) {
        discard_pending_frame();
        if (!m_reported_unlendable_picture) {
            dbgln("VideoTrackEncoder: Dropping pictures that can't be lent to the media server");
            m_reported_unlendable_picture = true;
        }
        return;
    }
    m_pending_frame = move(frame);
    m_pending_captured_at = captured_at;
    m_lending_queue->wait_for_turn(*this);
}

bool VideoTrackEncoder::lend_pending_frame()
{
    if (!m_pending_frame.has_value())
        return false;
    auto client = MediaClient::Client::acquire();
    if (client.is_error()) {
        if (!m_reported_connection_failure) {
            dbgln("VideoTrackEncoder: Unable to reach the media server: {}", client.error());
            m_reported_connection_failure = true;
        }
        discard_pending_frame();
        return false;
    }
    // NB: Each connection is to a new MediaServer, which has none of the encoders of the one before it.
    if (!m_remote_encoder || m_remote_encoder->has_lost_connection() || m_remote_encoder->generation() != client.value()->generation()) {
        m_remote_encoder = MediaClient::RemoteVideoEncoder::create(*client.value(), m_codec, [weak_self = make_weak_ptr()](bool is_keyframe, MonotonicTime captured_at, ByteBuffer data) {
            if (auto self = weak_self.strong_ref(); self && self->m_on_frame)
                self->m_on_frame(self->m_codec, is_keyframe, captured_at, move(data));
        });
        m_key_frame_is_wanted = true;
    }
    auto frame = m_pending_frame.release_value();
    m_remote_encoder->encode(frame, m_pending_captured_at, exchange(m_key_frame_is_wanted, false), [lending_queue = m_lending_queue] {
        lending_queue->frame_came_back();
    });
    return true;
}

void VideoTrackEncoder::discard_pending_frame()
{
    m_pending_frame.clear();
}

void VideoTrackEncoder::request_key_frame()
{
    m_key_frame_is_wanted = true;
}

void VideoTrackEncoder::stop()
{
    m_on_frame = nullptr;
    m_lending_queue->stop_waiting(*this);
    discard_pending_frame();
    m_remote_encoder = nullptr;
}

}
