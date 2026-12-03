/*
 * Copyright (c) 2025, ayeteadoe <ayeteadoe@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/IPv4Address.h>
#include <AK/Types.h>
#include <LibCore/Notifier.h>
#include <LibCore/Socket.h>
#include <LibCore/System.h>
#include <LibCore/TCPServer.h>

#include <AK/Windows.h>

namespace Core {

ErrorOr<NonnullRefPtr<TCPServer>> TCPServer::try_create()
{
    auto socket = TRY(Core::System::socket(AF_INET, SOCK_STREAM, 0));
    TRY(Core::System::set_socket_blocking(socket.native(), false));
    int option = 1;
    TRY(Core::System::setsockopt(socket.native(), SOL_SOCKET, SO_OOBINLINE, &option, sizeof(option)));
    TRY(Core::System::set_close_on_exec(socket, true));
    return adopt_nonnull_ref_or_enomem(new (nothrow) TCPServer(move(socket)));
}

TCPServer::TCPServer(SocketHandle socket)
    : m_socket(move(socket))
{
    VERIFY(m_socket.is_valid());
}

TCPServer::~TCPServer() = default;

ErrorOr<void> TCPServer::listen(IPv4Address const& address, u16 port, AllowAddressReuse allow_address_reuse)
{
    if (m_listening)
        return Error::from_errno(EADDRINUSE);

    auto socket_address = SocketAddress(address, port);
    auto in = socket_address.to_sockaddr_in();

    if (allow_address_reuse == AllowAddressReuse::Yes) {
        int option = 1;
        TRY(Core::System::setsockopt(m_socket.native(), SOL_SOCKET, SO_REUSEADDR, &option, sizeof(option)));
    }

    TRY(Core::System::bind(m_socket.native(), (sockaddr const*)&in, sizeof(in)));
    TRY(Core::System::listen(m_socket.native(), 5));
    m_listening = true;

    m_notifier = Notifier::construct(m_socket, Notifier::Type::Read);
    m_notifier->on_activation = [this] {
        if (on_ready_to_accept)
            on_ready_to_accept();
    };
    return {};
}

ErrorOr<void> TCPServer::set_blocking(bool const blocking)
{
    // NOTE: Blocking does not seem to be supported. Error code returned is WSAEINVAL
    if (!blocking)
        return Error::from_string_literal("Core::TCPServer: WinSock2 does not support blocking");
    TRY(Core::System::set_socket_blocking(m_socket.native(), false));
    return {};
}

ErrorOr<NonnullOwnPtr<TCPSocket>> TCPServer::accept()
{
    VERIFY(m_listening);
    sockaddr_in in;
    socklen_t in_size = sizeof(in);
    auto accepted_socket = TRY(Core::System::accept(m_socket.native(), (sockaddr*)&in, &in_size));
    return TRY(TCPSocket::adopt(move(accepted_socket)));
}

Optional<IPv4Address> TCPServer::local_address() const
{
    if (!m_socket.is_valid())
        return {};

    sockaddr_in address;
    socklen_t len = sizeof(address);
    if (Core::System::getsockname(m_socket.native(), (sockaddr*)&address, &len).is_error())
        return {};

    return IPv4Address(address.sin_addr.s_addr);
}

Optional<u16> TCPServer::local_port() const
{
    if (!m_socket.is_valid())
        return {};

    sockaddr_in address;
    socklen_t len = sizeof(address);
    if (Core::System::getsockname(m_socket.native(), (sockaddr*)&address, &len).is_error())
        return {};

    return ntohs(address.sin_port);
}

}
