/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/System.h>
#include <LibTest/SocketPair.h>

#if defined(AK_OS_WINDOWS)
#    include <AK/Windows.h>
#    include <ws2tcpip.h>
#else
#    include <sys/socket.h>
#endif

namespace Test {

#if defined(AK_OS_WINDOWS)

static constexpr int maximum_strangers_to_turn_away = 16;

static ErrorOr<Core::SocketHandle> open_tcp_socket()
{
    auto socket = WSASocketW(AF_INET, SOCK_STREAM, IPPROTO_TCP, nullptr, 0, WSA_FLAG_OVERLAPPED | WSA_FLAG_NO_HANDLE_INHERIT);
    if (socket == INVALID_SOCKET)
        return Error::from_windows_error(WSAGetLastError());
    return Core::SocketHandle::adopt(socket);
}

static ErrorOr<sockaddr_in> local_address_of(Core::SocketHandle const& socket)
{
    sockaddr_in address {};
    int address_size = sizeof(address);
    if (::getsockname(socket.native(), reinterpret_cast<sockaddr*>(&address), &address_size) == SOCKET_ERROR)
        return Error::from_windows_error(WSAGetLastError());
    return address;
}

static ErrorOr<Core::SocketHandle> accept_connection_from(Core::SocketHandle const& listener, Core::SocketHandle const& connecting_socket)
{
    auto expected_peer = TRY(local_address_of(connecting_socket));
    for (int strangers = 0; strangers <= maximum_strangers_to_turn_away; ++strangers) {
        sockaddr_in peer {};
        int peer_size = sizeof(peer);
        auto accepted = ::accept(listener.native(), reinterpret_cast<sockaddr*>(&peer), &peer_size);
        if (accepted == INVALID_SOCKET)
            return Error::from_windows_error(WSAGetLastError());
        auto accepted_socket = Core::SocketHandle::adopt(accepted);
        if (peer_size == sizeof(peer) && peer.sin_family == expected_peer.sin_family && peer.sin_port == expected_peer.sin_port && peer.sin_addr.s_addr == expected_peer.sin_addr.s_addr) {
            TRY(Core::System::set_close_on_exec(accepted_socket, true));
            return accepted_socket;
        }
    }
    return Error::from_string_literal("Connections from other sockets kept reaching the listener");
}

ErrorOr<Array<Core::SocketHandle, 2>> create_socket_pair()
{
    auto listener = TRY(open_tcp_socket());
    sockaddr_in address {};
    address.sin_family = AF_INET;
    address.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    if (::bind(listener.native(), reinterpret_cast<sockaddr const*>(&address), sizeof(address)) == SOCKET_ERROR)
        return Error::from_windows_error(WSAGetLastError());
    auto bound_address = TRY(local_address_of(listener));
    address.sin_port = bound_address.sin_port;
    if (::listen(listener.native(), SOMAXCONN) == SOCKET_ERROR)
        return Error::from_windows_error(WSAGetLastError());

    auto connecting_socket = TRY(open_tcp_socket());
    if (::connect(connecting_socket.native(), reinterpret_cast<sockaddr const*>(&address), sizeof(address)) == SOCKET_ERROR)
        return Error::from_windows_error(WSAGetLastError());
    auto accepted_socket = TRY(accept_connection_from(listener, connecting_socket));
    return Array<Core::SocketHandle, 2> { move(connecting_socket), move(accepted_socket) };
}

#else

ErrorOr<Array<Core::SocketHandle, 2>> create_socket_pair()
{
    return Core::System::socketpair(AF_LOCAL, SOCK_STREAM, 0);
}

#endif

}
