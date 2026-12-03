/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/Handle.h>
#include <LibCore/System.h>

namespace Core {

Handle Handle::adopt(NativeType fd)
{
    Handle handle;
    handle.m_native = fd < 0 ? invalid_native : fd;
    return handle;
}

Handle::NativeType Handle::release()
{
    return exchange(m_native, invalid_native);
}

ErrorOr<Handle> Handle::duplicate() const
{
    if (!is_valid())
        return Error::from_errno(EBADF);
    return adopt(TRY(System::dup(m_native)));
}

void Handle::close()
{
    if (is_valid())
        (void)System::close(release());
}

SocketHandle SocketHandle::adopt(NativeType fd)
{
    SocketHandle socket;
    socket.m_native = fd < 0 ? invalid_native : fd;
    return socket;
}

SocketHandle::NativeType SocketHandle::release()
{
    return exchange(m_native, invalid_native);
}

ErrorOr<SocketHandle> SocketHandle::duplicate() const
{
    if (!is_valid())
        return Error::from_errno(EBADF);
    return adopt(TRY(System::dup(m_native)));
}

void SocketHandle::close()
{
    if (is_valid())
        (void)System::close(release());
}

}
