/*
 * Copyright (c) 2025, ayeteadoe <ayeteadoe@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/GenericShorthands.h>
#include <LibCore/Notifier.h>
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

ErrorOr<RequestPipe> RequestPipe::create(Kind kind)
{
    auto sockets = TRY(Core::System::socketpair(AF_LOCAL, SOCK_STREAM, 0));
    TRY(Core::System::set_socket_blocking(sockets[0].native(), false));
    TRY(Core::System::set_socket_blocking(sockets[1].native(), false));

    if (kind == Kind::Body) {
        // Increase socket buffer sizes from OS default (~8KB on macOS) to allow
        // larger writes/reads per syscall, significantly improving throughput for
        // large response bodies.
        static constexpr int buffer_size = 512 * KiB;
        (void)Core::System::setsockopt(sockets[0].native(), SOL_SOCKET, SO_RCVBUF, &buffer_size, sizeof(buffer_size));
        (void)Core::System::setsockopt(sockets[1].native(), SOL_SOCKET, SO_SNDBUF, &buffer_size, sizeof(buffer_size));
    }

    return RequestPipe(move(sockets[0]), move(sockets[1]));
}

ErrorOr<IPC::File> RequestPipe::clone_reader() const
{
    return IPC::File::adopt_socket(TRY(m_reader.duplicate()));
}

ErrorOr<IPC::File> RequestPipe::take_reader()
{
    if (!m_reader.is_valid())
        return Error::from_errno(EBADF);
    return IPC::File::adopt_socket(move(m_reader));
}

ErrorOr<size_t> RequestPipe::write(ReadonlyBytes bytes)
{
    return Core::System::send(m_writer.native(), bytes, MSG_NOSIGNAL);
}

ErrorOr<size_t> RequestPipe::transfer_file(int fd, size_t offset, size_t length)
{
    return Core::System::transfer_file_through_socket(fd, m_writer.native(), offset, length);
}

NonnullRefPtr<Core::Notifier> RequestPipe::create_writer_notifier() const
{
    return Core::Notifier::construct(m_writer, Core::NotificationType::Write);
}

NonnullRefPtr<Core::Notifier> RequestPipe::create_hang_up_notifier() const
{
    return Core::Notifier::construct(m_writer, Core::NotificationType::Read);
}

bool RequestPipe::reader_has_gone_away()
{
    u8 byte;
    auto result = Core::System::recv(m_writer.native(), { &byte, 1 }, 0);
    if (!result.is_error())
        return result.value() == 0;
    return !first_is_one_of(result.error().code(), EAGAIN, EWOULDBLOCK);
}

}
