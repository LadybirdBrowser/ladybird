/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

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
    StringView content_type { "text/html"sv };
    StringView headers {};
    StringView body {};
    bool hold { false };
};

class PageServer {
public:
    explicit PageServer(Function<PageResponse(StringView path)> respond)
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

private:
    struct Connection {
        AK_ALLOC_WITH_KMALLOC;

        NonnullOwnPtr<Core::TCPSocket> socket;
        ByteBuffer data {};
    };

    void read_from(Connection& connection)
    {
        auto buffer = MUST(ByteBuffer::create_uninitialized(16 * KiB));
        auto received = connection.socket->read_some(buffer);
        if (received.is_error() || received.value().is_empty()) {
            connection.socket->on_ready_to_read = nullptr;
            return;
        }
        connection.data.append(received.value());

        auto data = StringView { connection.data.bytes() };
        if (!data.contains("\r\n\r\n"sv))
            return;

        auto path = data.split_view("\r\n"sv)[0].split_view(' ')[1];
        auto response = m_respond(path);
        connection.socket->on_ready_to_read = nullptr;
        if (response.hold)
            return;
        auto response_text = ByteString::formatted("HTTP/1.1 200 OK\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\n{}\r\n{}",
            response.content_type, response.body.length(), response.headers, response.body);
        MUST(connection.socket->write_until_depleted(response_text.bytes()));
        connection.data.clear();
    }

    Function<PageResponse(StringView path)> m_respond;
    RefPtr<Core::TCPServer> m_server;
    Vector<NonnullOwnPtr<Connection>> m_connections;
};

}
