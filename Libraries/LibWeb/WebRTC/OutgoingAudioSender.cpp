/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibIPC/Message.h>
#include <LibWeb/HTML/DedicatedWorkerThreadLink.h>
#include <LibWeb/MediaCapture/TrackMedia.h>
#include <LibWeb/WebRTC/OutgoingAudioSender.h>
#include <WebRTCClient/WebRTCClientServerEndpoint.h>

namespace Web::WebRTC {

// Opus is sent at 48 kHz, which is also its RTP clock rate.
static constexpr u32 AUDIO_CLOCK_RATE = 48'000;
static constexpr u8 OPUS_PAYLOAD_TYPE = 111;

NonnullRefPtr<OutgoingAudioSender> OutgoingAudioSender::create(u64 sender_id, NonnullRefPtr<IPC::ThreadSafeMessagePoster> helper, NonnullRefPtr<MediaCapture::AudioFrameFanout const> fanout)
{
    return adopt_ref(*new OutgoingAudioSender(sender_id, move(helper), move(fanout)));
}

OutgoingAudioSender::OutgoingAudioSender(u64 sender_id, NonnullRefPtr<IPC::ThreadSafeMessagePoster> helper, NonnullRefPtr<MediaCapture::AudioFrameFanout const> fanout)
    : m_sender_id(sender_id)
    , m_helper(move(helper))
    , m_fanout(move(fanout))
{
}

OutgoingAudioSender::~OutgoingAudioSender() = default;

void OutgoingAudioSender::set_route(Route route)
{
    MutexLocker locker(m_mutex);
    m_route = move(route);
}

void OutgoingAudioSender::set_ssrc(u32 ssrc)
{
    MutexLocker locker(m_mutex);
    m_ssrc = ssrc;
}

void OutgoingAudioSender::send_packet(u64 first_sample_index, ByteBuffer packet)
{
    MutexLocker locker(m_mutex);
    if (!m_timestamp_origin.has_value())
        m_timestamp_origin = first_sample_index;

    // https://w3c.github.io/webrtc-pc/#dom-rtcrtpsender-track
    // A disabled, muted or ended track sends nothing. Its sample clock keeps running.
    if (m_fanout->is_silenced())
        return;

    // FIXME: An SFrame transform should encrypt the packet, rather than keep it from being sent.
    if (m_route.has<Nowhere>())
        return;

    EncodedFrame frame {
        .payload = move(packet),
        .ssrc = m_ssrc,
        .payload_type = OPUS_PAYLOAD_TYPE,
        .rtp_timestamp = static_cast<u32>(first_sample_index - m_timestamp_origin.value()),
        .sequence_number = m_next_sequence_number++,
        .video = {},
    };
    if (auto const* transform = m_route.get_pointer<ToScriptTransform>())
        transform->worker->rtc_transform_encoded_frame(transform->transform_id, move(frame));
    else
        send_to_helper(frame);
}

void OutgoingAudioSender::send_transformed_frame(u64 transform_id, EncodedFrame const& frame)
{
    MutexLocker locker(m_mutex);
    auto const* transform = m_route.get_pointer<ToScriptTransform>();
    if (!transform || transform->transform_id != transform_id)
        return;
    send_to_helper(frame);
}

void OutgoingAudioSender::send_to_helper(EncodedFrame const& frame)
{
    static constexpr u32 FRAME_DURATION_MICROS = 20'000;
    auto duration_micros = duration_since_last_sent_frame_micros(m_last_sent_rtp_timestamp, frame.rtp_timestamp, AUDIO_CLOCK_RATE, FRAME_DURATION_MICROS);
    auto message = Messages::WebRTCClientServer::AudioTrackEncodedFrame::static_encode(m_sender_id, duration_micros, frame.payload.bytes());
    if (!message.is_error())
        (void)m_helper->try_post(message.value());
}

}
