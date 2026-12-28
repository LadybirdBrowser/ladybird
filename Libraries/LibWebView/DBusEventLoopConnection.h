/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/NonnullRefPtr.h>
#include <AK/RefCounted.h>
#include <AK/RefPtr.h>
#include <AK/Vector.h>
#include <AK/kmalloc.h>
#include <LibCore/Forward.h>
#include <LibWebView/Export.h>

struct DBusConnection;
struct DBusMessage;
struct DBusPendingCall;
struct DBusTimeout;
struct DBusWatch;

namespace WebView {

// A private libdbus connection to a message bus, with its sockets and timers on the event loop of the thread that
// made it. The filters and the pending calls of the connection run from that event loop.
class WEBVIEW_API DBusEventLoopConnection : public RefCounted<DBusEventLoopConnection> {
public:
    // Takes the reference of the caller to a private connection.
    static NonnullRefPtr<DBusEventLoopConnection> adopt(DBusConnection*);
    ~DBusEventLoopConnection();

    // The connection, or nothing after close().
    DBusConnection* connection() const { return m_connection; }

    // Sends a method call, and gives its reply, or the error that takes the place of one, to the function. Says no
    // when the call could not be sent, and the function then never runs.
    enum class ReplyTimeLimit : u8 {
        Default,
        None,
    };
    bool send_with_reply(DBusMessage*, Function<void(DBusMessage& reply)> on_reply, ReplyTimeLimit = ReplyTimeLimit::Default);

    // Closes the connection, after which none of its filters run and no call gets a reply.
    // NB: A filter or the function of a reply must not call this.
    void close();

private:
    explicit DBusEventLoopConnection(DBusConnection*);

    void dispatch();

    static unsigned add_watch(DBusWatch*, void* data);
    static void remove_watch(DBusWatch*, void* data);
    static void toggle_watch(DBusWatch*, void* data);
    static unsigned add_timeout(DBusTimeout*, void* data);
    static void remove_timeout(DBusTimeout*, void* data);
    static void toggle_timeout(DBusTimeout*, void* data);

    DBusConnection* m_connection { nullptr };
    // Whether dispatch() runs. A filter can run a nested event loop, which must not dispatch again.
    bool m_is_dispatching { false };

    // A method call that waits for its reply.
    struct PendingCall {
        AK_ALLOC_WITH_KMALLOC;
        DBusEventLoopConnection& connection;
        DBusPendingCall* pending { nullptr };
        Function<void(DBusMessage& reply)> on_reply;
    };
    Vector<NonnullOwnPtr<PendingCall>> m_pending_calls;

    struct Watch {
        DBusWatch* watch { nullptr };
        RefPtr<Core::Notifier> notifier;
    };
    Vector<Watch> m_watches;

    struct Timeout {
        DBusTimeout* timeout { nullptr };
        RefPtr<Core::Timer> timer;
    };
    Vector<Timeout> m_timeouts;
};

}
