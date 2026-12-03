/*
 * Copyright (c) 2018-2020, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021, Sam Atkins <atkinssj@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/IPv4Address.h>
#include <AK/Types.h>
#include <LibCore/Notifier.h>
#include <LibCore/Socket.h>
#include <LibCore/System.h>
#include <LibCore/TCPServer.h>

namespace Core {

ErrorOr<NonnullRefPtr<TCPServer>> TCPServer::try_create()
{
#ifdef SOCK_NONBLOCK
    auto socket = TRY(Core::System::socket(AF_INET, SOCK_STREAM | SOCK_NONBLOCK | SOCK_CLOEXEC, 0));
#else
    auto socket = TRY(Core::System::socket(AF_INET, SOCK_STREAM, 0));
    int option = 1;
    TRY(Core::System::ioctl(socket.fd(), FIONBIO, &option));
    TRY(Core::System::fcntl(socket.fd(), F_SETFD, FD_CLOEXEC));
#endif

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
        TRY(Core::System::setsockopt(m_socket.fd(), SOL_SOCKET, SO_REUSEADDR, &option, sizeof(option)));
    }

    TRY(Core::System::bind(m_socket.fd(), (sockaddr const*)&in, sizeof(in)));
    TRY(Core::System::listen(m_socket.fd(), 5));
    m_listening = true;

    m_notifier = Notifier::construct(m_socket, Notifier::Type::Read);
    m_notifier->on_activation = [this] {
        if (on_ready_to_accept)
            on_ready_to_accept();
    };
    return {};
}

ErrorOr<void> TCPServer::set_blocking(bool blocking)
{
    int flags = TRY(Core::System::fcntl(m_socket.fd(), F_GETFL, 0));
    if (blocking)
        TRY(Core::System::fcntl(m_socket.fd(), F_SETFL, flags & ~O_NONBLOCK));
    else
        TRY(Core::System::fcntl(m_socket.fd(), F_SETFL, flags | O_NONBLOCK));
    return {};
}

ErrorOr<NonnullOwnPtr<TCPSocket>> TCPServer::accept()
{
    VERIFY(m_listening);
    sockaddr_in in;
    socklen_t in_size = sizeof(in);
#if !defined(AK_OS_MACOS) && !defined(AK_OS_IOS) && !defined(AK_OS_HAIKU)
    auto accepted_socket = SocketHandle::adopt(TRY(Core::System::accept4(m_socket.fd(), (sockaddr*)&in, &in_size, SOCK_NONBLOCK | SOCK_CLOEXEC)));
#else
    auto accepted_socket = TRY(Core::System::accept(m_socket.fd(), (sockaddr*)&in, &in_size));
#endif

    auto socket = TRY(TCPSocket::adopt(move(accepted_socket)));

#if defined(AK_OS_MACOS) || defined(AK_OS_IOS) || defined(AK_OS_HAIKU)
    // FIXME: Ideally, we should let the caller decide whether it wants the
    //        socket to be nonblocking or not, but there are currently places
    //        which depend on this.
    TRY(socket->set_blocking(false));
    TRY(socket->set_close_on_exec(true));
#endif

    return socket;
}

Optional<IPv4Address> TCPServer::local_address() const
{
    if (!m_socket.is_valid())
        return {};

    sockaddr_in address;
    socklen_t len = sizeof(address);
    if (getsockname(m_socket.fd(), (sockaddr*)&address, &len) != 0)
        return {};

    return IPv4Address(address.sin_addr.s_addr);
}

Optional<u16> TCPServer::local_port() const
{
    if (!m_socket.is_valid())
        return {};

    sockaddr_in address;
    socklen_t len = sizeof(address);
    if (getsockname(m_socket.fd(), (sockaddr*)&address, &len) != 0)
        return {};

    return ntohs(address.sin_port);
}

}
