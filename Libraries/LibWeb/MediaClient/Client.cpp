/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ByteString.h>
#include <AK/NeverDestroyed.h>
#include <LibIPC/Connection.h>
#include <LibIPC/TransportHandleFFI.h>
#include <LibWeb/MediaClient/Client.h>
#include <LibWeb/MediaClient/RemotePlaybackManager.h>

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

RustFFI::CancellableWaitStart RustFFI::media_client_begin_cancellable_wait(void* context, void (*cancel)(void* context))
{
    switch (IPC::SyncRequestCanceller::begin_wait_on_this_thread(context, cancel)) {
    case IPC::SyncRequestCanceller::WaitStart::NoCancellerInstalled:
        return RustFFI::CancellableWaitStart::NoCancellerInstalled;
    case IPC::SyncRequestCanceller::WaitStart::MayWait:
        return RustFFI::CancellableWaitStart::MayWait;
    case IPC::SyncRequestCanceller::WaitStart::AlreadyCancelled:
        return RustFFI::CancellableWaitStart::AlreadyCancelled;
    }
    VERIFY_NOT_REACHED();
}

void RustFFI::media_client_end_cancellable_wait()
{
    IPC::SyncRequestCanceller::end_wait_on_this_thread();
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

RustFFI::MediaSupport Client::query_file_media_support(StringView type, StringView subtype, Optional<StringView> codecs_parameter)
{
    return RustFFI::media_client_query_file_media_support(m_client, type.bytes(), subtype.bytes(), codecs_parameter.has_value(), codecs_parameter.value_or({}).bytes());
}

Optional<Vector<DemuxedVideoFrame>> Client::demux_video_frames(ReadonlyBytes media)
{
    Vector<DemuxedVideoFrame> frames;
    auto demuxed = RustFFI::media_client_demux_video_frames(m_client, media, &frames, [](void* frames, u8 codec_id, bool is_keyframe, AK::SharedMemoryCodec<AK::Duration>::Representation duration, ReadonlyBytes data) {
        static_cast<Vector<DemuxedVideoFrame>*>(frames)->append(DemuxedVideoFrame { static_cast<Media::CodecID>(codec_id), is_keyframe, duration_from_ffi(duration), MUST(FixedArray<u8>::create(data)) });
    });
    if (!demuxed)
        return {};
    return frames;
}

}
