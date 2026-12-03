/*
 * Copyright (c) 2026, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/System.h>
#include <LibIPC/Attachment.h>

namespace IPC {

#if defined(AK_OS_WINDOWS)

Attachment::Attachment(Attachment&& other)
    : m_object(exchange(other.m_object, Empty {}))
{
}

Attachment& Attachment::operator=(Attachment&& other)
{
    if (this != &other)
        m_object = exchange(other.m_object, Empty {});
    return *this;
}

Attachment::~Attachment() = default;

Attachment Attachment::from_handle(Core::Handle handle)
{
    Attachment attachment;
    if (handle.is_valid())
        attachment.m_object = move(handle);
    return attachment;
}

Attachment Attachment::from_socket(Core::SocketHandle socket)
{
    Attachment attachment;
    if (socket.is_valid())
        attachment.m_object = move(socket);
    return attachment;
}

ErrorOr<Attachment> Attachment::adopt_native(u64 native, u32 kind)
{
    switch (static_cast<Kind>(kind)) {
    case Kind::Handle:
        return from_handle(Core::Handle::adopt(reinterpret_cast<void*>(static_cast<uintptr_t>(native))));
    case Kind::OverlappedHandle:
        return from_handle(Core::Handle::adopt(reinterpret_cast<void*>(static_cast<uintptr_t>(native)), Core::Handle::IO::Overlapped));
    case Kind::Socket:
        return from_socket(Core::SocketHandle::adopt(static_cast<Core::SocketHandle::NativeType>(native)));
    }
    return Error::from_string_literal("Attachment of an unknown kind");
}

bool Attachment::is_valid() const
{
    return !m_object.has<Empty>();
}

Attachment::Kind Attachment::kind() const
{
    return m_object.visit(
        [](Empty) { return Kind::Handle; },
        [](Core::Handle const& handle) { return handle.is_overlapped() ? Kind::OverlappedHandle : Kind::Handle; },
        [](Core::SocketHandle const&) { return Kind::Socket; });
}

u64 Attachment::native() const
{
    return m_object.visit(
        [](Empty) -> u64 { return 0; },
        [](Core::Handle const& handle) -> u64 { return reinterpret_cast<uintptr_t>(handle.native()); },
        [](Core::SocketHandle const& socket) -> u64 { return socket.native(); });
}

u64 Attachment::release_native()
{
    auto native = m_object.visit(
        [](Empty) -> u64 { return 0; },
        [](Core::Handle& handle) -> u64 { return reinterpret_cast<uintptr_t>(handle.release()); },
        [](Core::SocketHandle& socket) -> u64 { return socket.release(); });
    m_object = Empty {};
    return native;
}

Core::Handle Attachment::release_handle()
{
    if (!m_object.has<Core::Handle>())
        return {};
    auto handle = move(m_object.get<Core::Handle>());
    m_object = Empty {};
    return handle;
}

Core::SocketHandle Attachment::release_socket()
{
    if (!m_object.has<Core::SocketHandle>())
        return {};
    auto socket = move(m_object.get<Core::SocketHandle>());
    m_object = Empty {};
    return socket;
}

ErrorOr<Attachment> Attachment::duplicate() const
{
    return m_object.visit(
        [](Empty) -> ErrorOr<Attachment> { return Error::from_errno(EBADF); },
        [](Core::Handle const& handle) -> ErrorOr<Attachment> { return from_handle(TRY(handle.duplicate())); },
        [](Core::SocketHandle const& socket) -> ErrorOr<Attachment> { return from_socket(TRY(socket.duplicate())); });
}

#else

Attachment::Attachment(Attachment&& other)
    : m_fd(exchange(other.m_fd, -1))
{
}

Attachment& Attachment::operator=(Attachment&& other)
{
    if (this != &other) {
        if (m_fd != -1)
            (void)Core::System::close(m_fd);
        m_fd = exchange(other.m_fd, -1);
    }
    return *this;
}

Attachment::~Attachment()
{
    if (m_fd != -1)
        (void)Core::System::close(m_fd);
}

Attachment Attachment::from_fd(int fd)
{
    Attachment attachment;
    attachment.m_fd = fd;
    return attachment;
}

int Attachment::to_fd()
{
    return exchange(m_fd, -1);
}

#endif

}
