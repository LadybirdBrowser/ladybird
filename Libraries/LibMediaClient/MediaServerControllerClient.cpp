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

void MediaServerControllerClient::request_audio_server_connection(IPC::ChannelEnd<AudioServerEndpoint> client)
{
    if (!on_request_audio_server_connection)
        return;
    if (auto result = on_request_audio_server_connection(move(client)); result.is_error())
        warnln("Unable to connect a MediaServer to the AudioServer: {}", result.error());
}

void MediaServerControllerClient::request_video_decoder_server_connection(IPC::ChannelEnd<VideoDecoderServerEndpoint> client, IPC::Reply<> reply)
{
    if (on_request_video_decoder_server_connection)
        on_request_video_decoder_server_connection(move(client), move(reply));
}

void MediaServerControllerClient::video_decoder_server_unresponsive()
{
    if (on_video_decoder_server_unresponsive)
        on_video_decoder_server_unresponsive();
}

void MediaServerControllerClient::request_video_decoder_capabilities(IPC::Reply<Optional<ByteBuffer>> reply)
{
    if (on_request_video_decoder_capabilities)
        on_request_video_decoder_capabilities(move(reply));
}

}
