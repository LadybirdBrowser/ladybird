/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ByteString.h>
#include <AK/NeverDestroyed.h>
#include <AK/SharedMemoryValue.h>
#include <LibIPC/TransportHandleFFI.h>
#include <LibWeb/MediaClient/Client.h>

namespace MediaClient {

// A connection serves the thread that made it, so each agent has one of its own.
static thread_local NeverDestroyed<Client::ServerConnector> s_server_connector;

void Client::set_server_connector(ServerConnector connector)
{
    *s_server_connector = move(connector);
    if (!*s_server_connector)
        RustFFI::media_client_forget_client_of_this_thread();
}

bool RustFFI::media_client_connect_to_server(LadybirdIPCTransportHandle client)
{
    IPC::ChannelEnd<MediaServerEndpoint> end { IPC::transport_handle_from_ffi(client) };
    if (!*s_server_connector)
        return false;
    (*s_server_connector)(move(end));
    return true;
}

ErrorOr<NonnullRefPtr<Client>, ByteString> Client::acquire()
{
    ByteString error;
    auto const* client = RustFFI::media_client_acquire(&error, [](void* error_sink, ReadonlyBytes description) {
        *static_cast<ByteString*>(error_sink) = ByteString(description);
    });
    if (!client)
        return error;
    return adopt_ref(*new Client(client));
}

Client::Client(RustFFI::Client const* client)
    : m_client(client)
{
}

Client::~Client()
{
    RustFFI::media_client_release(m_client);
}

u64 Client::generation() const
{
    return RustFFI::media_client_generation(m_client);
}

bool Client::did_server_start() const
{
    return RustFFI::media_client_did_server_start(m_client);
}

void Client::shutdown()
{
    RustFFI::media_client_shutdown(m_client);
}

Optional<Vector<DemuxedVideoFrame>> Client::demux_video_frames(ReadonlyBytes media)
{
    Vector<DemuxedVideoFrame> frames;
    auto demuxed = RustFFI::media_client_demux_video_frames(m_client, media, &frames, [](void* frames, u8 codec_id, bool is_keyframe, AK::SharedMemoryCodec<AK::Duration>::Representation duration, ReadonlyBytes data) {
        auto decoded_duration = AK::SharedMemoryCodec<AK::Duration>::decode(duration).value_or(AK::Duration::zero());
        static_cast<Vector<DemuxedVideoFrame>*>(frames)->append(DemuxedVideoFrame { static_cast<Media::CodecID>(codec_id), is_keyframe, decoded_duration, MUST(FixedArray<u8>::create(data)) });
    });
    if (!demuxed)
        return {};
    return frames;
}

}
