/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NeverDestroyed.h>
#include <LibIPC/RawMessage.h>
#include <LibIPC/Transport.h>
#include <LibWeb/MediaClient/ClientConnection.h>

namespace MediaClient {

// A connection serves the thread that made it, so each agent has one of its own.
static thread_local NeverDestroyed<Client::TransportFactory> s_transport_factory;
static thread_local NeverDestroyed<Optional<Error>> s_last_creation_error;

void ClientConnection::set_transport_factory(Client::TransportFactory factory)
{
    *s_transport_factory = move(factory);
    if (!*s_transport_factory)
        RustFFI::media_client_forget_client_of_this_thread();
}

ErrorOr<NonnullRefPtr<ClientConnection>> ClientConnection::create_with_transport_factory()
{
    if (!*s_transport_factory)
        return Error::from_string_literal("No media server transport factory is installed");
    auto transport = TRY((*s_transport_factory)());
    return TRY(try_make_ref_counted<ClientConnection>(move(transport)));
}

Error ClientConnection::last_creation_error()
{
    if (s_last_creation_error->has_value())
        return s_last_creation_error->release_value();
    return Error::from_string_literal("The media server could not be reached");
}

ClientConnection::ClientConnection(NonnullOwnPtr<IPC::Transport> transport)
    : IPC::ConnectionToServer<MediaClientEndpoint, MediaServerEndpoint>(*this, move(transport))
{
}

ClientConnection::~ClientConnection() = default;

void ClientConnection::die()
{
    if (m_client)
        RustFFI::media_client_connection_died(m_client);
}

ErrorOr<OwnPtr<IPC::MessageBuffer>> ClientConnection::handle_raw(IPC::RawMessage& message)
{
    if (!m_client)
        return nullptr;
    auto outcome = message.hand_to_rust([&](IPC::FfiRawMessage raw_message) {
        RustFFI::media_client_handle_message(m_client, raw_message);
    });
    if (outcome.misbehavior.has_value()) {
        dbgln("MediaClient: Disconnecting the media server after {}: {}", message.message_name(), *outcome.misbehavior);
        shutdown();
    }
    return nullptr;
}

void ClientConnection::request_audio_server_connection(u64 request_id)
{
    dbgln("A MediaServer asked a non-controller for an AudioServer connection");
    async_audio_server_connection_ready(request_id, OptionalNone {});
}

void ClientConnection::request_video_decoder_server_connection(u64 request_id)
{
    dbgln("A MediaServer asked a non-controller for a VideoDecoderServer connection");
    async_video_decoder_server_connection_ready(request_id, OptionalNone {});
}

void ClientConnection::video_decoder_server_unresponsive()
{
    dbgln("A MediaServer reported an unresponsive VideoDecoderServer to a non-controller");
}

bool ClientConnection::post(ReadonlyBytes bytes, ReadonlySpan<IPC::RawAttachment> attachments)
{
    auto message = IPC::adopt_encoded_message(bytes, attachments);
    return !post_message(message).is_error();
}

bool ClientConnection::wait_for_message(i32 message_id, Function<void(IPC::FfiRawMessage)> const& hand_over)
{
    auto message = wait_for_specific_endpoint_message_impl(MediaClientEndpoint::static_magic(), message_id);
    if (!message)
        return false;
    auto outcome = static_cast<IPC::RawMessage&>(*message).hand_to_rust(hand_over);
    if (outcome.misbehavior.has_value()) {
        dbgln("MediaClient: Disconnecting the media server after {}: {}", message->message_name(), *outcome.misbehavior);
        shutdown();
        return false;
    }
    return true;
}

}

using MediaClient::ClientConnection;

// Declared in Libraries/LibMediaClient/Rust/src/connection/cpp.rs.
extern "C" {
ClientConnection* media_client_connection_create(void* error_sink, void (*write_error)(void*, ReadonlyBytes));
void media_client_connection_attach(ClientConnection*, MediaClient::RustFFI::Client const*);
void media_client_connection_release(ClientConnection*);
bool media_client_connection_is_open(ClientConnection*);
void media_client_connection_shutdown(ClientConnection*);
bool media_client_connection_post(ClientConnection*, ReadonlyBytes, ReadonlySpan<IPC::RawAttachment>);
IPC::FfiConnection media_client_connection_to_ffi(ClientConnection*);
bool media_client_connection_wait_for_message(ClientConnection*, i32 message_id, void* message_sink, void (*take_message)(void*, IPC::FfiRawMessage));
}

// Hands Rust one reference to a new connection, or null with the reason.
ClientConnection* media_client_connection_create(void* error_sink, void (*write_error)(void*, ReadonlyBytes))
{
    auto connection = ClientConnection::create_with_transport_factory();
    if (connection.is_error()) {
        auto description = ByteString::formatted("{}", connection.error());
        write_error(error_sink, description.bytes());
        *MediaClient::s_last_creation_error = connection.release_error();
        return nullptr;
    }
    return &connection.release_value().leak_ref();
}

void media_client_connection_attach(ClientConnection* connection, MediaClient::RustFFI::Client const* client)
{
    connection->attach(client);
}

// The client lets go of the connection, which reports nothing to it from now on. Closing the connection causes the
// server to exit.
void media_client_connection_release(ClientConnection* connection)
{
    connection->detach();
    connection->unref();
}

bool media_client_connection_is_open(ClientConnection* connection)
{
    return connection->is_open();
}

void media_client_connection_shutdown(ClientConnection* connection)
{
    connection->shutdown();
}

bool media_client_connection_post(ClientConnection* connection, ReadonlyBytes bytes, ReadonlySpan<IPC::RawAttachment> attachments)
{
    return connection->post(bytes, attachments);
}

IPC::FfiConnection media_client_connection_to_ffi(ClientConnection* connection)
{
    return connection->to_ffi_with_one_reference();
}

bool media_client_connection_wait_for_message(ClientConnection* connection, i32 message_id, void* message_sink, void (*take_message)(void*, IPC::FfiRawMessage))
{
    return connection->wait_for_message(message_id, [&](IPC::FfiRawMessage message) {
        take_message(message_sink, message);
    });
}
