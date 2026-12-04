/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/Handle.h>

#include <AK/Windows.h>

namespace Core {

static ErrorOr<HANDLE> duplicate_handle(HANDLE handle)
{
    HANDLE duplicate = nullptr;
    if (!DuplicateHandle(GetCurrentProcess(), handle, GetCurrentProcess(), &duplicate, 0, FALSE, DUPLICATE_SAME_ACCESS))
        return Error::from_windows_error();
    return duplicate;
}

Handle Handle::adopt(NativeType native, IO io)
{
    Handle handle;
    if (native != INVALID_HANDLE_VALUE) {
        handle.m_native = native;
        handle.m_io = io;
    }
    return handle;
}

Handle::NativeType Handle::release()
{
    m_io = IO::Synchronous;
    return exchange(m_native, invalid_native);
}

ErrorOr<Handle> Handle::duplicate() const
{
    if (!is_valid())
        return Error::from_windows_error(ERROR_INVALID_HANDLE);
    return adopt(TRY(duplicate_handle(m_native)), m_io);
}

void Handle::close()
{
    if (is_valid())
        CloseHandle(release());
}

SocketHandle SocketHandle::adopt(NativeType native)
{
    SocketHandle socket;
    socket.m_native = native;
    return socket;
}

SocketHandle::NativeType SocketHandle::release()
{
    return exchange(m_native, invalid_native);
}

ErrorOr<SocketHandle> SocketHandle::duplicate() const
{
    if (!is_valid())
        return Error::from_windows_error(WSAENOTSOCK);
    // NB: Winsock has a call of its own for copying a socket, which opens the process that the copy is for by its ID.
    //     A process in a sandbox may be kept from opening anything that way, itself included. A socket is a handle like
    //     any other, though, and Winsock takes up a handle to a socket that it has not seen before the first time it is
    //     used, as it does for the sockets that a process inherits or is handed.
    return adopt(reinterpret_cast<SOCKET>(TRY(duplicate_handle(reinterpret_cast<HANDLE>(m_native)))));
}

void SocketHandle::close()
{
    if (is_valid())
        closesocket(release());
}

}
