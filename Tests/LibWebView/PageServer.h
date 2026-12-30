/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/AllOf.h>
#include <AK/ByteBuffer.h>
#include <AK/ByteString.h>
#include <AK/Function.h>
#include <AK/IPv4Address.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/Vector.h>
#include <LibCore/Socket.h>
#include <LibCore/TCPServer.h>
#include <LibURL/Parser.h>
#include <LibURL/URL.h>

namespace Test {

struct PageResponse {
    StringView status { "200 OK"sv };
    StringView content_type { "text/html"sv };
    StringView cache_control { "no-store"sv };
    StringView headers {};
    StringView body {};
    bool hold { false };
    bool hold_last_byte { false };
};

class PageServer {
public:
    explicit PageServer(Function<PageResponse(StringView path)> respond)
        : PageServer([respond = move(respond)](StringView path, StringView) { return respond(path); })
    {
    }

    explicit PageServer(Function<PageResponse(StringView path, StringView request_head)> respond)
        : m_respond(move(respond))
    {
        m_server = MUST(Core::TCPServer::try_create());
        MUST(m_server->listen(IPv4Address { 127, 0, 0, 1 }, 0));
        m_server->on_ready_to_accept = [this] {
            auto socket = MUST(m_server->accept());
            MUST(socket->set_blocking(false));
            m_connections.append(make<Connection>(move(socket)));
            auto& connection = *m_connections.last();
            connection.socket->on_ready_to_read = [this, &connection] { read_from(connection); };
        };
    }

    URL::URL url(StringView host, StringView path_and_query) const
    {
        return URL::Parser::basic_parse(ByteString::formatted("http://{}:{}{}", host, *m_server->local_port(), path_and_query)).release_value();
    }

    // Sends the responses held so far, or only those for the path.
    void send_held_responses(Optional<StringView> path = {})
    {
        for (auto& connection : m_connections) {
            if (!connection->held_response.has_value() || connection->closed)
                continue;
            if (path.has_value() && connection->path != *path)
                continue;
            MUST(connection->socket->write_until_depleted(connection->held_response->bytes()));
            connection->held_response.clear();
        }
    }

    void drop_held_responses()
    {
        for (auto& connection : m_connections) {
            if (!connection->held_response.has_value() || connection->closed)
                continue;
            connection->socket->on_ready_to_read = nullptr;
            connection->socket->close();
            connection->closed = true;
        }
    }

    bool holds_a_response() const
    {
        return any_of(m_connections, [](auto const& connection) { return connection->held_response.has_value() && !connection->closed; });
    }

    // Whether the client closed every connection whose response is held.
    bool held_requests_were_cancelled() const
    {
        return all_of(m_connections, [](auto const& connection) { return !connection->held_response.has_value() || connection->closed; });
    }

private:
    struct Connection {
        AK_ALLOC_WITH_KMALLOC;

        NonnullOwnPtr<Core::TCPSocket> socket;
        ByteBuffer data {};
        ByteString path {};
        Optional<ByteString> held_response {};
        bool closed { false };
    };

    void read_from(Connection& connection)
    {
        auto buffer = MUST(ByteBuffer::create_uninitialized(16 * KiB));
        auto received = connection.socket->read_some(buffer);
        if (received.is_error()) {
            auto code = received.error().code();
            if (code == EWOULDBLOCK || code == EINTR)
                return;
        }
        if (received.is_error() || received.value().is_empty()) {
            connection.socket->on_ready_to_read = nullptr;
            connection.closed = true;
            return;
        }
        if (connection.held_response.has_value())
            return;
        connection.data.append(received.value());

        auto data = StringView { connection.data.bytes() };
        if (!data.contains("\r\n\r\n"sv))
            return;

        auto path = data.split_view("\r\n"sv)[0].split_view(' ')[1];
        connection.path = path;
        auto response = m_respond(path, data);
        auto response_text = ByteString::formatted("HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: {}\r\n{}\r\n{}",
            response.status, response.content_type, response.body.length(), response.cache_control, response.headers, response.body);
        if (response.hold_last_byte) {
            VERIFY(!response.body.is_empty());
            auto prefix_length = response_text.length() - 1;
            connection.held_response = response_text.substring(prefix_length);
            MUST(connection.socket->write_until_depleted(response_text.bytes().trim(prefix_length)));
            return;
        }
        if (response.hold) {
            connection.held_response = move(response_text);
            return;
        }
        connection.socket->on_ready_to_read = nullptr;
        MUST(connection.socket->write_until_depleted(response_text.bytes()));
        connection.data.clear();
    }

    Function<PageResponse(StringView path, StringView request_head)> m_respond;
    RefPtr<Core::TCPServer> m_server;
    Vector<NonnullOwnPtr<Connection>> m_connections;
};

}
