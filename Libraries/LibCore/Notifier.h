/*
 * Copyright (c) 2018-2023, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/ThreadID.h>
#include <LibCore/Event.h>
#include <LibCore/EventReceiver.h>
#include <LibCore/Export.h>
#include <LibCore/Handle.h>

namespace Core {

enum class NotificationType : u8 {
    None = 0,
    Read = 1,
    Write = 2,
    HangUp = 4,
    Error = 8,
};

AK_ENUM_BITWISE_OPERATORS(NotificationType);

class CORE_API Notifier final : public EventReceiver {
    C_OBJECT(Notifier);

public:
    using Type = NotificationType;

    enum class Kind : u8 {
        Socket,
        Pipe,
        WaitableObject,
    };

#if defined(AK_OS_WINDOWS)
    using NativeHandle = uintptr_t;
#else
    using NativeHandle = int;
#endif

    virtual ~Notifier() override;

    void set_enabled(bool);

    Function<void()> on_activation;

    void close();

    NativeHandle native_handle() const { return m_handle; }
#if defined(AK_OS_WINDOWS)
    Kind kind() const { return m_kind; }
#else
    int fd() const { return m_handle; }
#endif
    Type type() const { return m_type; }
    void set_type(Type type);

    void event(Core::Event&) override;

    void set_owner_thread(AK::ThreadID owner_thread) { m_owner_thread = owner_thread; }
    AK::ThreadID owner_thread() const { return m_owner_thread; }

private:
    Notifier(SocketHandle const&, Type);
    Notifier(Kind, Handle const&, Type);
    Notifier(Kind, NativeHandle, Type);
#if !defined(AK_OS_WINDOWS)
    Notifier(int fd, Type);
#endif

#if defined(AK_OS_WINDOWS)
    static constexpr NativeHandle no_handle = ~static_cast<NativeHandle>(0);
#else
    static constexpr NativeHandle no_handle = -1;
#endif

    static NativeHandle handle_or_none(Kind, NativeHandle);

    AK::ThreadID m_owner_thread;
    NativeHandle m_handle { no_handle };
#if defined(AK_OS_WINDOWS)
    Kind m_kind { Kind::Socket };
#endif
    Type m_type { Type::None };
    bool m_is_enabled { false };
};

}
