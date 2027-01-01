/*
 * Copyright (c) 2025, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <AK/Debug.h>
#include <AK/Format.h>
#include <AK/GenericShorthands.h>
#include <LibCore/EventLoop.h>
#include <LibDevTools/Connection.h>
#include <errno.h>

namespace DevTools {

NonnullRefPtr<Connection> Connection::create(NonnullOwnPtr<Core::TCPSocket> socket)
{
    return adopt_ref(*new Connection(move(socket)));
}

Connection::Connection(NonnullOwnPtr<Core::TCPSocket> socket)
    : m_socket(move(socket))
    , m_write_notifier(Core::Notifier::construct(m_socket->handle(), Core::Notifier::Type::Write))
{
    (void)m_socket->set_blocking(false);

    m_socket->on_ready_to_read = [this] {
        NonnullRefPtr protect { *this };
        if (auto result = read_available_data(); result.is_error())
            close();
    };

    m_write_notifier->set_enabled(false);
    m_write_notifier->on_activation = [this] {
        NonnullRefPtr protect { *this };
        if (auto result = write_outgoing_packets(); result.is_error())
            close();
    };
}

Connection::~Connection() = default;

void Connection::close()
{
    m_is_closed = true;
    m_outgoing_packets.clear();
    m_outgoing_packet_offset = 0;
    m_write_notifier->set_enabled(false);
    m_socket->on_ready_to_read = nullptr;
    // NB: The server may be in the middle of sending a packet.
    Core::deferred_invoke([self = NonnullRefPtr { *this }] {
        if (auto on_closed = move(self->on_closed))
            on_closed();
    });
}

void Connection::send_packet(ReadonlyBytes packet)
{
    // NB: The server hears that the client is gone only later, and may answer requests until then.
    if (m_is_closed)
        return;
    NonnullRefPtr protect { *this };
    dbgln_if(DEVTOOLS_DEBUG, "\x1b[1;32m<<\x1b[0m {}", StringView { packet });

    auto was_idle = m_outgoing_packets.is_empty();
    m_outgoing_packets.enqueue(MUST(ByteBuffer::copy(packet)));
    if (!was_idle)
        return;
    if (auto result = write_outgoing_packets(); result.is_error())
        close();
}

ErrorOr<void> Connection::write_outgoing_packets()
{
    while (!m_outgoing_packets.is_empty()) {
        auto const& packet = m_outgoing_packets.head();
        auto result = m_socket->write_some(packet.bytes().slice(m_outgoing_packet_offset));
        if (result.is_error()) {
            auto error = result.release_error();
            if (error.is_errno() && first_is_one_of(error.code(), EAGAIN, EWOULDBLOCK, EINTR)) {
                m_write_notifier->set_enabled(true);
                return {};
            }
            warnln("DevTools: Failed to send a packet of {} bytes: {}", packet.size(), error);
            return error;
        }

        m_outgoing_packet_offset += result.value();
        if (m_outgoing_packet_offset == packet.size()) {
            (void)m_outgoing_packets.dequeue();
            m_outgoing_packet_offset = 0;
            ++m_sent_packet_count;
            if (on_packets_sent)
                on_packets_sent(m_sent_packet_count);
        }
    }

    m_write_notifier->set_enabled(false);
    return {};
}

ErrorOr<void> Connection::read_available_data()
{
    Array<u8, 4096> buffer;

    while (TRY(m_socket->can_read_without_blocking())) {
        auto bytes = TRY(m_socket->read_some(buffer));
        if (bytes.is_empty()) {
            if (m_socket->is_eof())
                return Error::from_string_literal("DevTools client disconnected");
            break;
        }

        dbgln_if(DEVTOOLS_DEBUG, "\x1b[1;33m>>\x1b[0m {}", StringView { bytes });
        on_bytes_received(bytes);
    }
    return {};
}

}
