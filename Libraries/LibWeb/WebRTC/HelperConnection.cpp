/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/String.h>
#include <AK/Vector.h>
#include <LibWeb/WebRTC/HelperConnection.h>
#include <LibWeb/WebRTC/WebRTCAgent.h>
#include <WebRTCClient/WebRTCClientServerEndpoint.h>

namespace Web::WebRTC {

template<typename Message, typename... Arguments>
static void post(IPC::ThreadSafeMessagePoster& message_poster, Arguments&&... arguments)
{
    auto message = Message::static_encode(forward<Arguments>(arguments)...);
    if (!message.is_error())
        (void)message_poster.try_post(message.value());
}

Optional<HelperConnection> HelperConnection::existing()
{
    auto* client = WebRTCAgent::the().existing_client();
    if (!client)
        return {};
    return HelperConnection { client->message_poster() };
}

void HelperConnection::add_audio_track(u64 pc_id, u64 sender_id) const
{
    post<Messages::WebRTCClientServer::AddAudioTrack>(*m_message_poster, pc_id, sender_id);
}

void HelperConnection::add_video_track(u64 pc_id, u64 sender_id, ReadonlySpan<StringView> sendable_codecs) const
{
    Vector<String> codecs;
    codecs.ensure_capacity(sendable_codecs.size());
    for (auto codec : sendable_codecs)
        codecs.unchecked_append(MUST(String::from_utf8(codec)));
    post<Messages::WebRTCClientServer::AddVideoTrack>(*m_message_poster, pc_id, sender_id, codecs);
}

void HelperConnection::remove_track(u64 pc_id, u64 sender_id) const
{
    post<Messages::WebRTCClientServer::RemoveTrack>(*m_message_poster, pc_id, sender_id);
}

void HelperConnection::send_encoded_audio_frame(u64 sender_id, u32 duration_micros, ReadonlyBytes payload) const
{
    post<Messages::WebRTCClientServer::AudioTrackEncodedFrame>(*m_message_poster, sender_id, duration_micros, payload);
}

void HelperConnection::send_encoded_video_frame(u64 sender_id, u32 duration_micros, ReadonlyBytes payload) const
{
    post<Messages::WebRTCClientServer::VideoTrackEncodedFrame>(*m_message_poster, sender_id, duration_micros, payload);
}

void HelperConnection::request_key_frame(u64 pc_id, u64 receiver_id) const
{
    post<Messages::WebRTCClientServer::RequestKeyFrame>(*m_message_poster, pc_id, receiver_id);
}

}
