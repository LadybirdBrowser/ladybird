/*
 * Copyright (c) 2025, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteBuffer.h>
#include <AK/Error.h>
#include <AK/Function.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Queue.h>
#include <AK/RefCounted.h>
#include <AK/Span.h>
#include <LibCore/Notifier.h>
#include <LibCore/Socket.h>
#include <LibDevTools/Forward.h>

namespace DevTools {

// Moves the bytes of packets between a client and the server.
class Connection : public RefCounted<Connection> {
public:
    static NonnullRefPtr<Connection> create(NonnullOwnPtr<Core::TCPSocket>);
    ~Connection();

    Function<void(ReadonlyBytes)> on_bytes_received;
    // Tells how many packets the client was sent in all.
    Function<void(u64 total_count)> on_packets_sent;
    // The client is gone. This is called once.
    Function<void()> on_closed;

    void send_packet(ReadonlyBytes);

private:
    explicit Connection(NonnullOwnPtr<Core::TCPSocket>);

    ErrorOr<void> read_available_data();
    ErrorOr<void> write_outgoing_packets();
    void close();

    NonnullOwnPtr<Core::TCPSocket> m_socket;
    NonnullRefPtr<Core::Notifier> m_write_notifier;

    Queue<ByteBuffer> m_outgoing_packets;
    size_t m_outgoing_packet_offset { 0 };
    u64 m_sent_packet_count { 0 };
    bool m_is_closed { false };
};

}
