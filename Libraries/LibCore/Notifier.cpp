/*
 * Copyright (c) 2018-2023, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Badge.h>
#include <LibCore/Event.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Notifier.h>

namespace Core {

Notifier::NativeHandle Notifier::handle_or_none([[maybe_unused]] Kind kind, NativeHandle handle)
{
#if defined(AK_OS_WINDOWS)
    if (kind != Kind::Socket && handle == 0)
        return no_handle;
#else
    if (handle < 0)
        return no_handle;
#endif
    return handle;
}

Notifier::Notifier(SocketHandle const& socket, Type type)
    : Notifier(Kind::Socket, socket.native(), type)
{
}

Notifier::Notifier(Kind kind, Handle const& handle, Type type)
    : m_handle(handle_or_none(kind, bit_cast<NativeHandle>(handle.native())))
#if defined(AK_OS_WINDOWS)
    , m_kind(kind)
#endif
    , m_type(type)
{
    VERIFY(kind != Kind::Socket);
#if defined(AK_OS_WINDOWS)
    VERIFY(kind != Kind::Pipe || !handle.is_valid() || handle.is_overlapped());
#endif
    set_enabled(true);
}

Notifier::Notifier([[maybe_unused]] Kind kind, NativeHandle handle, Type type)
    : m_handle(handle_or_none(kind, handle))
#if defined(AK_OS_WINDOWS)
    , m_kind(kind)
#endif
    , m_type(type)
{
    set_enabled(true);
}

#if !defined(AK_OS_WINDOWS)
Notifier::Notifier(int fd, Type type)
    : Notifier(Kind::Socket, fd, type)
{
}
#endif

Notifier::~Notifier()
{
    set_enabled(false);
}

void Notifier::set_enabled(bool enabled)
{
    if (m_handle == no_handle)
        return;
    if (enabled == m_is_enabled)
        return;
    m_is_enabled = enabled;
    if (enabled)
        Core::EventLoop::register_notifier({}, *this);
    else
        Core::EventLoop::unregister_notifier({}, *this);
}

void Notifier::close()
{
    if (m_handle == no_handle)
        return;
    set_enabled(false);
    m_handle = no_handle;
}

void Notifier::set_type(Type type)
{
    if (m_is_enabled) {
        // FIXME: Directly communicate intent to the EventLoop.
        set_enabled(false);
        m_type = type;
        set_enabled(true);
    } else {
        m_type = type;
    }
}

void Notifier::event(Core::Event& event)
{
    if (event.type() == Core::Event::NotifierActivation) {
        if (on_activation)
            on_activation();
        return;
    }
    EventReceiver::event(event);
}

}
