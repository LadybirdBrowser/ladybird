/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <LibIPC/ConnectionToServer.h>
#include <LibIPC/TransportHandle.h>
#include <MediaServer/MediaClientEndpoint.h>
#include <MediaServer/MediaServerEndpoint.h>

namespace MediaClient {

// The Browser's connection to a MediaServer it launched, over which it connects renderers to the server and answers
// the server's requests for connections to other services.
class MediaServerControllerClient final
    : public IPC::ConnectionToServer<MediaClientEndpoint, MediaServerEndpoint>
    , public MediaClientEndpoint {
    C_OBJECT_ABSTRACT(MediaServerControllerClient);

public:
    explicit MediaServerControllerClient(NonnullOwnPtr<IPC::Transport>);
    virtual ~MediaServerControllerClient() override;

    // A server's request for an AudioServer connection goes here.
    Function<ErrorOr<IPC::TransportHandle>()> on_request_audio_server_connection;
    // The answer may be given later, once the Browser can launch a server.
    using VideoDecoderServerConnectionAnswer = Function<void(ErrorOr<IPC::TransportHandle>)>;
    Function<void(VideoDecoderServerConnectionAnswer)> on_request_video_decoder_server_connection;
    Function<void()> on_video_decoder_server_unresponsive;

private:
    // The holder launches a new MediaServer when it next connects a client.
    virtual void die() override { }

    virtual void request_audio_server_connection(u64 request_id) override;
    virtual void request_video_decoder_server_connection(u64 request_id) override;
    virtual void video_decoder_server_unresponsive() override;
    virtual ErrorOr<OwnPtr<IPC::MessageBuffer>> handle_raw(IPC::RawMessage&) override;
};

}
