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
    StringView headers {};
    StringView body {};
    bool hold { false };
    // How many bytes of the body the server announces, but never sends.
    size_t missing_body_bytes { 0 };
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

    // Sends the responses held so far.
    void send_held_responses()
    {
        for (auto& connection : m_connections) {
            if (!connection->held_response.has_value() || connection->closed)
                continue;
            MUST(connection->socket->write_until_depleted(connection->held_response->bytes()));
            connection->held_response.clear();
        }
    }

    // Whether the client closed every connection whose response is held, or misses a part of its body.
    bool held_requests_were_cancelled() const
    {
        return all_of(m_connections, [](auto const& connection) { return connection->closed || (!connection->held_response.has_value() && !connection->misses_body_bytes); });
    }

private:
    struct Connection {
        AK_ALLOC_WITH_KMALLOC;

        NonnullOwnPtr<Core::TCPSocket> socket;
        ByteBuffer data {};
        Optional<ByteString> held_response {};
        bool misses_body_bytes { false };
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
        if (connection.held_response.has_value() || connection.misses_body_bytes)
            return;
        connection.data.append(received.value());

        auto data = StringView { connection.data.bytes() };
        if (!data.contains("\r\n\r\n"sv))
            return;

        auto path = data.split_view("\r\n"sv)[0].split_view(' ')[1];
        auto response = m_respond(path, data);
        auto response_text = ByteString::formatted("HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\n{}\r\n{}",
            response.status, response.content_type, response.body.length() + response.missing_body_bytes, response.headers, response.body);
        if (response.hold) {
            connection.held_response = move(response_text);
            return;
        }
        if (response.missing_body_bytes > 0) {
            MUST(connection.socket->write_until_depleted(response_text.bytes()));
            connection.misses_body_bytes = true;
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
