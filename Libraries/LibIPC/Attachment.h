/*
 * Copyright (c) 2026, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/Noncopyable.h>
#include <AK/Platform.h>

#if defined(AK_OS_MACOS) || defined(AK_OS_IOS)
#    include <LibCore/MachPort.h>
#elif defined(AK_OS_WINDOWS)
#    include <AK/Variant.h>
#    include <LibCore/Handle.h>
#endif

namespace IPC {

class Attachment {
    AK_MAKE_NONCOPYABLE(Attachment);

public:
    Attachment() = default;
    Attachment(Attachment&&);
    Attachment& operator=(Attachment&&);
    ~Attachment();

#if defined(AK_OS_WINDOWS)
    enum class Kind : u32 {
        Handle = 0,
        Socket = 1,
        OverlappedHandle = 2,
    };

    static Attachment from_handle(Core::Handle);
    static Attachment from_socket(Core::SocketHandle);
    static ErrorOr<Attachment> adopt_native(u64 native, u32 kind);

    bool is_valid() const;
    bool is_socket() const { return m_object.has<Core::SocketHandle>(); }
    Kind kind() const;
    u64 native() const;
    [[nodiscard]] u64 release_native();

    Core::Handle release_handle();
    Core::SocketHandle release_socket();
    ErrorOr<Attachment> duplicate() const;
#else
    static Attachment from_fd(int fd);
    int to_fd();
#endif
#if !defined(AK_OS_MACOS) && !defined(AK_OS_IOS) && !defined(AK_OS_WINDOWS)
    int fd() const { return m_fd; }
#endif

#if defined(AK_OS_MACOS) || defined(AK_OS_IOS)
    static Attachment from_mach_port(Core::MachPort, Core::MachPort::MessageRight);
    Core::MachPort const& mach_port() const { return m_port; }
    Core::MachPort::MessageRight message_right() const { return m_message_right; }
    Core::MachPort release_mach_port();
#endif

private:
#if defined(AK_OS_MACOS) || defined(AK_OS_IOS)
    Core::MachPort m_port;
    Core::MachPort::MessageRight m_message_right { Core::MachPort::MessageRight::MoveSend };
#elif defined(AK_OS_WINDOWS)
    Variant<Empty, Core::Handle, Core::SocketHandle> m_object;
#else
    int m_fd { -1 };
#endif
};

}
