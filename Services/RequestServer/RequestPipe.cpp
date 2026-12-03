/*
 * Copyright (c) 2025, ayeteadoe <ayeteadoe@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/SocketAddress.h>
#include <LibCore/System.h>
#include <RequestServer/RequestPipe.h>

#if defined(AK_OS_WINDOWS)
#    include <AK/Windows.h>
#endif

namespace RequestServer {

RequestPipe::RequestPipe(Core::SocketHandle reader, Core::SocketHandle writer)
    : m_reader(move(reader))
    , m_writer(move(writer))
{
    VERIFY(m_reader.is_valid());
    VERIFY(m_writer.is_valid());
}

RequestPipe::RequestPipe(RequestPipe&& other) = default;
RequestPipe& RequestPipe::operator=(RequestPipe&& other) = default;
RequestPipe::~RequestPipe() = default;

ErrorOr<RequestPipe> RequestPipe::create()
{
    auto sockets = TRY(Core::System::socketpair(AF_LOCAL, SOCK_STREAM, 0));
    TRY(Core::System::set_socket_blocking(sockets[0].native(), false));
    TRY(Core::System::set_socket_blocking(sockets[1].native(), false));

    // Increase socket buffer sizes from OS default (~8KB on macOS) to allow
    // larger writes/reads per syscall, significantly improving throughput for
    // large response bodies.
    static constexpr int buffer_size = 512 * KiB;
    (void)Core::System::setsockopt(sockets[0].native(), SOL_SOCKET, SO_RCVBUF, &buffer_size, sizeof(buffer_size));
    (void)Core::System::setsockopt(sockets[1].native(), SOL_SOCKET, SO_SNDBUF, &buffer_size, sizeof(buffer_size));

    return RequestPipe(move(sockets[0]), move(sockets[1]));
}

ErrorOr<size_t> RequestPipe::write(ReadonlyBytes bytes)
{
    return Core::System::send(m_writer.native(), bytes, MSG_NOSIGNAL);
}

}
