/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibMediaClient/MediaServerControllerClient.h>

namespace MediaClient {

MediaServerControllerClient::MediaServerControllerClient(NonnullOwnPtr<IPC::Transport> transport)
    : IPC::ConnectionToServer<MediaClientEndpoint, MediaServerEndpoint>(*this, move(transport))
{
}

MediaServerControllerClient::~MediaServerControllerClient() = default;

void MediaServerControllerClient::request_audio_server_connection(u64 request_id)
{
    if (!on_request_audio_server_connection) {
        async_audio_server_connection_ready(request_id, OptionalNone {});
        return;
    }
    auto handle = on_request_audio_server_connection();
    if (handle.is_error()) {
        warnln("Unable to connect a MediaServer to the AudioServer: {}", handle.error());
        async_audio_server_connection_ready(request_id, OptionalNone {});
        return;
    }
    async_audio_server_connection_ready(request_id, handle.release_value());
}

void MediaServerControllerClient::request_video_decoder_server_connection(u64 request_id)
{
    if (!on_request_video_decoder_server_connection) {
        async_video_decoder_server_connection_ready(request_id, OptionalNone {});
        return;
    }
    on_request_video_decoder_server_connection([self = NonnullRefPtr(*this), request_id](ErrorOr<IPC::TransportHandle> handle) {
        if (!self->is_open())
            return;
        if (handle.is_error()) {
            warnln("Unable to connect a MediaServer to a VideoDecoderServer: {}", handle.error());
            self->async_video_decoder_server_connection_ready(request_id, OptionalNone {});
            return;
        }
        self->async_video_decoder_server_connection_ready(request_id, handle.release_value());
    });
}

void MediaServerControllerClient::video_decoder_server_unresponsive()
{
    if (on_video_decoder_server_unresponsive)
        on_video_decoder_server_unresponsive();
}

// The server tells only its renderers of their media, which they receive in Rust.
ErrorOr<OwnPtr<IPC::MessageBuffer>> MediaServerControllerClient::handle_raw(IPC::RawMessage& message)
{
    dbgln("A MediaServer sent its controller a renderer's message: {}", message.message_name());
    return nullptr;
}

}
