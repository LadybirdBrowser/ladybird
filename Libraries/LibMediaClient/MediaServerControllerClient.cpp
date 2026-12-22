/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibMediaClient/MediaServerControllerClient.h>

namespace MediaClient {

MediaServerControllerClient::MediaServerControllerClient(NonnullOwnPtr<IPC::Transport> transport)
    : IPC::ConnectionToServer<MediaServerControlClientEndpoint, MediaServerControlEndpoint>(*this, move(transport))
{
}

MediaServerControllerClient::~MediaServerControllerClient() = default;

void MediaServerControllerClient::request_audio_server_connection(IPC::Reply<Optional<IPC::TransportHandle>> reply)
{
    if (!on_request_audio_server_connection) {
        reply(OptionalNone {});
        return;
    }
    auto handle = on_request_audio_server_connection();
    if (handle.is_error()) {
        warnln("Unable to connect a MediaServer to the AudioServer: {}", handle.error());
        reply(OptionalNone {});
        return;
    }
    reply(handle.release_value());
}

void MediaServerControllerClient::request_video_decoder_server_connection(IPC::Reply<Optional<IPC::TransportHandle>> reply)
{
    if (!on_request_video_decoder_server_connection) {
        reply(OptionalNone {});
        return;
    }
    on_request_video_decoder_server_connection([reply = move(reply)](ErrorOr<IPC::TransportHandle> handle) {
        if (handle.is_error()) {
            warnln("Unable to connect a MediaServer to a VideoDecoderServer: {}", handle.error());
            reply(OptionalNone {});
            return;
        }
        reply(handle.release_value());
    });
}

void MediaServerControllerClient::video_decoder_server_unresponsive()
{
    if (on_video_decoder_server_unresponsive)
        on_video_decoder_server_unresponsive();
}

}
