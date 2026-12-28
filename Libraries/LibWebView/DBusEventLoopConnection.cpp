/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/TemporaryChange.h>
#include <AK/Time.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Notifier.h>
#include <LibCore/Timer.h>
#include <LibWebView/DBusEventLoopConnection.h>

#include <dbus/dbus.h>

namespace WebView {

NonnullRefPtr<DBusEventLoopConnection> DBusEventLoopConnection::adopt(DBusConnection* connection)
{
    VERIFY(connection);
    return adopt_ref(*new DBusEventLoopConnection(connection));
}

DBusEventLoopConnection::DBusEventLoopConnection(DBusConnection* connection)
    : m_connection(connection)
{
    dbus_connection_set_exit_on_disconnect(m_connection, FALSE);
    dbus_connection_set_watch_functions(m_connection, add_watch, remove_watch, toggle_watch, this, nullptr);
    dbus_connection_set_timeout_functions(m_connection, add_timeout, remove_timeout, toggle_timeout, this, nullptr);
    dbus_connection_set_dispatch_status_function(
        m_connection, [](DBusConnection*, DBusDispatchStatus status, void* data) {
            if (status != DBUS_DISPATCH_DATA_REMAINS)
                return;
            // NB: The connection can be closed before the event loop gets to this.
            Core::deferred_invoke([connection = NonnullRefPtr { *static_cast<DBusEventLoopConnection*>(data) }] {
                connection->dispatch();
            });
        },
        this, nullptr);
}

DBusEventLoopConnection::~DBusEventLoopConnection()
{
    close();
}

void DBusEventLoopConnection::close()
{
    if (!m_connection)
        return;
    VERIFY(!m_is_dispatching);
    dbus_connection_set_dispatch_status_function(m_connection, nullptr, nullptr, nullptr);
    dbus_connection_set_watch_functions(m_connection, nullptr, nullptr, nullptr, nullptr, nullptr);
    dbus_connection_set_timeout_functions(m_connection, nullptr, nullptr, nullptr, nullptr, nullptr);
    m_watches.clear();
    m_timeouts.clear();
    // NB: A call that waits for its reply keeps the connection alive, and a closed connection gives it no reply.
    for (auto& call : m_pending_calls) {
        dbus_pending_call_cancel(call->pending);
        dbus_pending_call_unref(call->pending);
    }
    m_pending_calls.clear();
    dbus_connection_close(m_connection);
    dbus_connection_unref(m_connection);
    m_connection = nullptr;
}

bool DBusEventLoopConnection::send_with_reply(DBusMessage* message, Function<void(DBusMessage& reply)> on_reply, ReplyTimeLimit time_limit)
{
    if (!m_connection)
        return false;
    DBusPendingCall* pending = nullptr;
    auto timeout = time_limit == ReplyTimeLimit::None ? DBUS_TIMEOUT_INFINITE : DBUS_TIMEOUT_USE_DEFAULT;
    if (!dbus_connection_send_with_reply(m_connection, message, &pending, timeout) || !pending)
        return false;
    auto call = make<PendingCall>(*this, pending, move(on_reply));
    auto notify_was_set = dbus_pending_call_set_notify(
        pending, [](DBusPendingCall* pending, void* data) {
            auto& connection = static_cast<PendingCall*>(data)->connection;
            auto index = connection.m_pending_calls.find_first_index_if([&](auto const& call) { return call.ptr() == data; });
            VERIFY(index.has_value());
            auto call = connection.m_pending_calls.take(*index);
            if (auto* reply = dbus_pending_call_steal_reply(pending)) {
                call->on_reply(*reply);
                dbus_message_unref(reply);
            }
            dbus_pending_call_unref(pending);
        },
        call.ptr(), nullptr);
    if (!notify_was_set) {
        dbus_pending_call_cancel(pending);
        dbus_pending_call_unref(pending);
        return false;
    }
    m_pending_calls.append(move(call));
    return true;
}

void DBusEventLoopConnection::dispatch()
{
    if (!m_connection)
        return;
    // NB: libdbus waits without end for the dispatch that runs to finish, also on the thread that runs it. A filter or
    //     the function of a reply can run a nested event loop, and what that one asks for is done by the dispatch
    //     that runs, when it goes on.
    if (m_is_dispatching)
        return;
    TemporaryChange change { m_is_dispatching, true };
    while (dbus_connection_dispatch(m_connection) == DBUS_DISPATCH_DATA_REMAINS) { }
}

unsigned DBusEventLoopConnection::add_watch(DBusWatch* watch, void* data)
{
    auto& connection = *static_cast<DBusEventLoopConnection*>(data);
    auto flags = dbus_watch_get_flags(watch);
    auto type = Core::Notifier::Type::None;
    if (flags & DBUS_WATCH_READABLE)
        type |= Core::Notifier::Type::Read;
    if (flags & DBUS_WATCH_WRITABLE)
        type |= Core::Notifier::Type::Write;
    auto notifier = Core::Notifier::construct(dbus_watch_get_unix_fd(watch), type);
    notifier->on_activation = [watch, &connection, flags] {
        dbus_watch_handle(watch, flags & (DBUS_WATCH_READABLE | DBUS_WATCH_WRITABLE));
        connection.dispatch();
    };
    notifier->set_enabled(dbus_watch_get_enabled(watch));
    connection.m_watches.append({ watch, move(notifier) });
    return TRUE;
}

void DBusEventLoopConnection::remove_watch(DBusWatch* watch, void* data)
{
    auto& connection = *static_cast<DBusEventLoopConnection*>(data);
    connection.m_watches.remove_all_matching([&](auto const& entry) { return entry.watch == watch; });
}

void DBusEventLoopConnection::toggle_watch(DBusWatch* watch, void* data)
{
    auto& connection = *static_cast<DBusEventLoopConnection*>(data);
    for (auto& entry : connection.m_watches) {
        if (entry.watch == watch)
            entry.notifier->set_enabled(dbus_watch_get_enabled(watch));
    }
}

unsigned DBusEventLoopConnection::add_timeout(DBusTimeout* timeout, void* data)
{
    auto& connection = *static_cast<DBusEventLoopConnection*>(data);
    auto timer = Core::Timer::create_repeating(AK::Duration::from_milliseconds(dbus_timeout_get_interval(timeout)), [timeout, &connection] {
        dbus_timeout_handle(timeout);
        connection.dispatch();
    });
    if (dbus_timeout_get_enabled(timeout))
        timer->start();
    connection.m_timeouts.append({ timeout, move(timer) });
    return TRUE;
}

void DBusEventLoopConnection::remove_timeout(DBusTimeout* timeout, void* data)
{
    auto& connection = *static_cast<DBusEventLoopConnection*>(data);
    connection.m_timeouts.remove_all_matching([&](auto const& entry) { return entry.timeout == timeout; });
}

void DBusEventLoopConnection::toggle_timeout(DBusTimeout* timeout, void* data)
{
    auto& connection = *static_cast<DBusEventLoopConnection*>(data);
    for (auto& entry : connection.m_timeouts) {
        if (entry.timeout != timeout)
            continue;
        if (dbus_timeout_get_enabled(timeout))
            entry.timer->start(AK::Duration::from_milliseconds(dbus_timeout_get_interval(timeout)));
        else
            entry.timer->stop();
    }
}

}
