/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <LibIPC/ChannelEnd.h>
#include <LibIPC/ConnectionToServer.h>
#include <MediaServer/MediaServerControlClientEndpoint.h>
#include <MediaServer/MediaServerControlEndpoint.h>

class AudioServerEndpoint;
class VideoDecoderServerEndpoint;

namespace MediaClient {

// The Browser's connection to a MediaServer it launched, over which it connects renderers to the server and answers
// the server's requests for connections to other services.
class MediaServerControllerClient final
    : public IPC::ConnectionToServer<MediaServerControlClientEndpoint, MediaServerControlEndpoint>
    , public MediaServerControlClientEndpoint {
    C_OBJECT_ABSTRACT(MediaServerControllerClient);

public:
    explicit MediaServerControllerClient(NonnullOwnPtr<IPC::Transport>);
    virtual ~MediaServerControllerClient() override;

    // A server's request for an AudioServer connection goes here.
    Function<ErrorOr<void>(IPC::ChannelEnd<AudioServerEndpoint> client)> on_request_audio_server_connection;
    // The reply may be given later, once the Browser can launch a server. Without one, the client is dropped and the
    // request is left unanswered.
    Function<void(IPC::ChannelEnd<VideoDecoderServerEndpoint> client, IPC::Reply<>)> on_request_video_decoder_server_connection;
    Function<void()> on_video_decoder_server_unresponsive;
    Function<void(IPC::Reply<Optional<ByteBuffer>>)> on_request_video_decoder_capabilities;

private:
    // The holder launches a new MediaServer when it next connects a client.
    virtual void die() override { }

    virtual void request_audio_server_connection(IPC::ChannelEnd<AudioServerEndpoint> client) override;
    virtual void request_video_decoder_server_connection(IPC::ChannelEnd<VideoDecoderServerEndpoint> client, IPC::Reply<> reply) override;
    virtual void video_decoder_server_unresponsive() override;
    virtual void request_video_decoder_capabilities(IPC::Reply<Optional<ByteBuffer>> reply) override;
};

}
