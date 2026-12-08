/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <LibIPC/ConnectionToServer.h>
#include <LibIPC/FfiConnection.h>
#include <LibIPC/RawAttachment.h>
#include <LibWeb/MediaClient/Client.h>
#include <MediaServer/MediaClientEndpoint.h>
#include <MediaServer/MediaServerEndpoint.h>

namespace MediaClient {

// The connection of a thread to its MediaServer, which owns the transport and hands what the server sends to the client
// in Rust that it is attached to. LibIPC pins a connection to the thread that makes it, as the client is.
class ClientConnection final
    : public IPC::ConnectionToServer<MediaClientEndpoint, MediaServerEndpoint>
    , public MediaClientEndpoint {
    C_OBJECT_ABSTRACT(ClientConnection);

public:
    static void set_transport_factory(Client::TransportFactory);
    static ErrorOr<NonnullRefPtr<ClientConnection>> create_with_transport_factory();
    // What the transport factory of this thread last failed with.
    static Error last_creation_error();

    explicit ClientConnection(NonnullOwnPtr<IPC::Transport>);
    virtual ~ClientConnection() override;

    void attach(RustFFI::Client const* client) { m_client = client; }
    void detach() { m_client = nullptr; }

    bool post(ReadonlyBytes, ReadonlySpan<IPC::RawAttachment>);
    bool wait_for_message(i32 message_id, Function<void(IPC::FfiRawMessage)> const& hand_over);

private:
    virtual void die() override;

    virtual void request_audio_server_connection(u64 request_id) override;
    virtual void request_video_decoder_server_connection(u64 request_id) override;
    virtual void video_decoder_server_unresponsive() override;
    virtual ErrorOr<OwnPtr<IPC::MessageBuffer>> handle_raw(IPC::RawMessage&) override;

    RustFFI::Client const* m_client { nullptr };
};

}
