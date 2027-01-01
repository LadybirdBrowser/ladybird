/*
 * Copyright (c) 2025, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/IPv4Address.h>
#include <AK/OwnPtr.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Socket.h>
#include <LibCore/TCPServer.h>
#include <LibDevTools/Connection.h>
#include <LibDevTools/DevToolsDelegate.h>
#include <LibDevTools/DevToolsHost.h>
#include <LibDevTools/DevToolsServer.h>
#include <LibURL/URL.h>

namespace DevTools {

NonnullOwnPtr<DevToolsServer> DevToolsServer::create(DevToolsDelegate& delegate)
{
    return adopt_own(*new DevToolsServer(delegate));
}

DevToolsServer::DevToolsServer(DevToolsDelegate& delegate)
    : m_delegate(delegate)
    , m_host(make<DevToolsHost>(delegate))
{
}

DevToolsServer::~DevToolsServer()
{
    stop_listening();
    revoke_weak_ptrs();
}

SessionID DevToolsServer::open_session(u64 view_id, Client client)
{
    return open_session(view_id, FFI::Framing::Messages, move(client));
}

SessionID DevToolsServer::open_session(Optional<u64> view_id, FFI::Framing framing, Client client)
{
    FFI::DevToolsSink const sink {
        .context = new Client(move(client)),
        .send = [](void* context, ReadonlyBytes packet) { static_cast<Client*>(context)->on_packet(packet); },
        .close = [](void* context, CloseReason reason) {
            auto client = adopt_own(*static_cast<Client*>(context));
            client->on_close(reason); },
    };
    return FFI::devtools_server_open_session(&m_host->server(), view_id.has_value(), view_id.value_or(0), framing, &sink);
}

void DevToolsServer::receive(SessionID session, StringView packet)
{
    FFI::devtools_server_receive(&m_host->server(), session, FFI::Framing::Messages, packet.bytes());
}

void DevToolsServer::packets_received(SessionID session, u64 total_count)
{
    FFI::devtools_server_packets_received(&m_host->server(), session, total_count);
}

void DevToolsServer::close_session(SessionID session, CloseReason reason)
{
    FFI::devtools_server_close_session(&m_host->server(), session, reason);
}

void DevToolsServer::take_over(u64 view_id)
{
    FFI::devtools_server_take_over(&m_host->server(), view_id);
}

Optional<SessionID> DevToolsServer::session_inspecting(u64 view_id) const
{
    auto session = FFI::devtools_server_claiming_session(&m_host->server(), view_id);
    return session == 0 ? Optional<SessionID> {} : session;
}

void DevToolsServer::view_closed(u64 view_id)
{
    FFI::devtools_server_view_closed(&m_host->server(), view_id);
}

void DevToolsServer::refresh_tab_list()
{
    FFI::devtools_server_refresh_tab_list(&m_host->server());
}

ErrorOr<void> DevToolsServer::listen(u16 port)
{
    VERIFY(!m_tcp_server);

    // NB: A DevTools client can run script in any tab, and the protocol has no authentication, so only the local
    //     machine may connect.
    auto address = IPv4Address { 127, 0, 0, 1 };

    auto server = TRY(Core::TCPServer::try_create());
    TRY(server->listen(address, port, Core::TCPServer::AllowAddressReuse::Yes));

    server->on_ready_to_accept = [weak_self = make_weak_ptr<DevToolsServer>()] {
        if (!weak_self)
            return;

        if (auto result = weak_self->on_new_connection(); result.is_error())
            warnln("Failed to accept DevTools client: {}", result.error());
    };
    m_tcp_server = move(server);
    return {};
}

void DevToolsServer::stop_listening()
{
    if (m_tcp_server)
        m_tcp_server->on_ready_to_accept = {};
    m_tcp_server = nullptr;

    // NB: The delegate only hears of a client that leaves by itself.
    if (auto connection = exchange(m_connection, nullptr))
        close_session(exchange(m_connected_session, 0), CloseReason::ServerClosed);
}

Optional<u16> DevToolsServer::local_port() const
{
    return m_tcp_server ? m_tcp_server->local_port() : Optional<u16> {};
}

Optional<SessionID> DevToolsServer::connected_session() const
{
    return m_connection ? m_connected_session : Optional<SessionID> {};
}

ErrorOr<void> DevToolsServer::on_new_connection()
{
    // The client must be accepted even when one is already active; a pending connection left in the listen backlog
    // would cause the accept notifier to fire in a busy loop.
    auto socket = TRY(m_tcp_server->accept());

    if (m_connection)
        return Error::from_string_literal("Only one active DevTools connection is currently allowed");

    auto connection = Connection::create(move(socket));
    m_connection = connection;

    auto session = open_session({}, FFI::Framing::Stream,
        {
            .on_packet = [connection](StringView packet) { connection->send_packet(packet.bytes()); },
            .on_close = [weak_self = make_weak_ptr<DevToolsServer>(), connection](CloseReason) {
                if (!weak_self || weak_self->m_connection != connection)
                    return;
                // NB: The bytes that ended the session may still be on their way out of the connection's socket.
                Core::deferred_invoke([connection = weak_self->m_connection.release_nonnull()] { });
                weak_self->m_connected_session = 0;
                weak_self->m_delegate.did_close_devtools_connection(); },
        });
    m_connected_session = session;

    connection->on_bytes_received = [weak_self = make_weak_ptr<DevToolsServer>(), session](ReadonlyBytes bytes) {
        if (weak_self)
            FFI::devtools_server_receive(&weak_self->m_host->server(), session, FFI::Framing::Stream, bytes);
    };
    connection->on_packets_sent = [weak_self = make_weak_ptr<DevToolsServer>(), session](u64 total_count) {
        if (weak_self)
            weak_self->packets_received(session, total_count);
    };
    connection->on_closed = [weak_self = make_weak_ptr<DevToolsServer>(), session] {
        if (weak_self)
            weak_self->close_session(session, CloseReason::ClientClosed);
    };
    return {};
}

bool DevToolsServer::has_actor(SessionID session, StringView name) const
{
    return FFI::devtools_server_has_actor(&m_host->server(), session, name.bytes());
}

size_t DevToolsServer::count_actors(SessionID session, StringView text) const
{
    return FFI::devtools_server_count_actors(&m_host->server(), session, text.bytes());
}

static void set_string(void* string, ReadonlyBytes text)
{
    *static_cast<Optional<String>*>(string) = String::from_utf8_without_validation(text);
}

Optional<String> storage_host_for_url(StringView url)
{
    Optional<String> host;
    FFI::devtools_storage_host_for_url(url.bytes(), &host, set_string);
    return host;
}

Optional<String> storage_host_for_url(URL::URL const& url)
{
    return storage_host_for_url(url.to_string());
}

Optional<String> storage_key_for_host(StringView storage_host)
{
    Optional<String> key;
    FFI::devtools_storage_key_for_host(storage_host.bytes(), &key, set_string);
    return key;
}

}
