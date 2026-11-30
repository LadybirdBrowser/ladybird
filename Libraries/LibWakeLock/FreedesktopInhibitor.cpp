/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWakeLock/FreedesktopInhibitor.h>

#include <AK/Atomic.h>
#include <AK/ConditionVariable.h>
#include <AK/HashTable.h>
#include <AK/Mutex.h>
#include <AK/Vector.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Notifier.h>
#include <LibCore/Timer.h>
#include <LibThreading/Thread.h>

#include <dbus/dbus.h>

namespace WakeLock::Freedesktop {

static constexpr auto application_name = "Ladybird";

static constexpr auto portal_request_interface_name = "org.freedesktop.portal.Request";

namespace {

void dispatch(DBusConnection* connection)
{
    while (dbus_connection_dispatch(connection) == DBUS_DISPATCH_DATA_REMAINS) { }
}

// Set once the session bus can't be reached, or has gone away, for the rest of the process's life.
Atomic<bool> s_bus_unavailable { false };

// Everything below is only used on the bus thread.
DBusConnection* s_connection { nullptr };

Vector<NonnullRefPtr<Inhibition>>& live_inhibitions()
{
    static auto* inhibitions = new Vector<NonnullRefPtr<Inhibition>>;
    return *inhibitions;
}

DBusHandlerResult filter_bus_signals(DBusConnection*, DBusMessage* message, void*)
{
    if (dbus_message_is_signal(message, DBUS_INTERFACE_LOCAL, "Disconnected")) {
        s_bus_unavailable = true;
        live_inhibitions().clear();
        Core::EventLoop::current().quit(0);
    } else if (dbus_message_is_signal(message, DBUS_INTERFACE_DBUS, "NameOwnerChanged")) {
        char const* name = nullptr;
        char const* old_owner = nullptr;
        char const* new_owner = nullptr;
        if (dbus_message_get_args(message, nullptr, DBUS_TYPE_STRING, &name, DBUS_TYPE_STRING, &old_owner, DBUS_TYPE_STRING, &new_owner, DBUS_TYPE_INVALID)) {
            for (auto& inhibition : Vector { live_inhibitions() })
                inhibition->did_change_name_owner(StringView { name, strlen(name) }, StringView { old_owner, strlen(old_owner) }, StringView { new_owner, strlen(new_owner) });
        }
    } else if (dbus_message_is_signal(message, portal_request_interface_name, "Response")) {
        // NB: The portal addresses this to us, so it arrives without a match rule.
        auto const* sender = dbus_message_get_sender(message);
        auto const* request_handle = dbus_message_get_path(message);
        u32 response = 0;
        if (sender && request_handle && dbus_message_get_args(message, nullptr, DBUS_TYPE_UINT32, &response, DBUS_TYPE_INVALID)) {
            for (auto& inhibition : Vector { live_inhibitions() })
                inhibition->did_receive_portal_response(StringView { sender, strlen(sender) }, StringView { request_handle, strlen(request_handle) }, response);
        }
    }
    return DBUS_HANDLER_RESULT_NOT_YET_HANDLED;
}

// Inhibitions are held on a connection that lives as long as the process, so the desktop lifts any left at exit.
DBusConnection* connect_to_session_bus()
{
    DBusError error;
    dbus_error_init(&error);
    auto* connection = dbus_bus_get_private(DBUS_BUS_SESSION, &error);
    if (!connection) {
        dbgln("WakeLock: No session bus to reach the desktop over: {}", error.message ? error.message : "unknown error");
        dbus_error_free(&error);
        return nullptr;
    }
    dbus_connection_set_exit_on_disconnect(connection, FALSE);

    // Each watch and timeout keeps its notifier or timer as its data, which libdbus drops along with it.
    dbus_connection_set_watch_functions(
        connection,
        [](DBusWatch* watch, void* connection) -> unsigned {
            auto type = (dbus_watch_get_flags(watch) & DBUS_WATCH_READABLE) ? Core::Notifier::Type::Read : Core::Notifier::Type::Write;
            auto notifier = Core::Notifier::construct(dbus_watch_get_unix_fd(watch), type);
            notifier->on_activation = [watch, connection] {
                dbus_watch_handle(watch, dbus_watch_get_flags(watch));
                dispatch(static_cast<DBusConnection*>(connection));
            };
            notifier->set_enabled(dbus_watch_get_enabled(watch));
            dbus_watch_set_data(watch, &notifier.leak_ref(), [](void* notifier) { static_cast<Core::Notifier*>(notifier)->unref(); });
            return TRUE;
        },
        [](DBusWatch* watch, void*) { dbus_watch_set_data(watch, nullptr, nullptr); },
        [](DBusWatch* watch, void*) {
            if (auto* notifier = static_cast<Core::Notifier*>(dbus_watch_get_data(watch)))
                notifier->set_enabled(dbus_watch_get_enabled(watch));
        },
        connection, nullptr);
    dbus_connection_set_timeout_functions(
        connection,
        [](DBusTimeout* timeout, void* connection) -> unsigned {
            auto timer = Core::Timer::create_repeating(AK::Duration::from_milliseconds(dbus_timeout_get_interval(timeout)), [timeout, connection] {
                dbus_timeout_handle(timeout);
                dispatch(static_cast<DBusConnection*>(connection));
            });
            if (dbus_timeout_get_enabled(timeout))
                timer->start();
            dbus_timeout_set_data(timeout, &timer.leak_ref(), [](void* timer) { static_cast<Core::Timer*>(timer)->unref(); });
            return TRUE;
        },
        [](DBusTimeout* timeout, void*) { dbus_timeout_set_data(timeout, nullptr, nullptr); },
        [](DBusTimeout* timeout, void*) {
            auto* timer = static_cast<Core::Timer*>(dbus_timeout_get_data(timeout));
            if (!timer)
                return;
            if (dbus_timeout_get_enabled(timeout))
                timer->start(AK::Duration::from_milliseconds(dbus_timeout_get_interval(timeout)));
            else
                timer->stop();
        },
        connection, nullptr);
    dbus_connection_set_dispatch_status_function(
        connection, [](DBusConnection* connection, DBusDispatchStatus status, void*) {
            if (status == DBUS_DISPATCH_DATA_REMAINS)
                Core::deferred_invoke([connection] { dispatch(connection); });
        },
        nullptr, nullptr);
    dbus_connection_add_filter(connection, filter_bus_signals, nullptr, nullptr);
    return connection;
}

// Tells us when a service's name gains or loses its owner, so that inhibitions can be asked for again.
void watch_owner_of(char const* bus_name)
{
    static auto* watched_names = new HashTable<ByteString>;
    if (watched_names->set(bus_name) != HashSetResult::InsertedNewEntry)
        return;
    auto rule = ByteString::formatted("type='signal',sender='{}',interface='{}',member='NameOwnerChanged',arg0='{}'", DBUS_SERVICE_DBUS, DBUS_INTERFACE_DBUS, bus_name);
    // NB: Without an error to fill in, this doesn't wait for the bus to answer.
    dbus_bus_add_match(s_connection, rule.characters(), nullptr);
}

// The session bus is only reached from a thread of its own, so that connecting to it never holds up a lock's owner.
class BusThread {
public:
    AK_ALLOC_WITH_KMALLOC;

    static BusThread& the()
    {
        static auto* thread = new BusThread;
        return *thread;
    }

    bool post(Function<void()> function) { return m_event_loop->deferred_invoke(move(function)); }

private:
    BusThread()
        : m_thread(Threading::Thread::construct("Wake lock D-Bus"sv, [this] { return run(); }))
    {
        m_thread->start();
        MutexLocker locker(m_mutex);
        m_started.wait_while([&] { return !m_event_loop; });
    }

    intptr_t run()
    {
        Core::EventLoop event_loop;
        {
            MutexLocker locker(m_mutex);
            m_event_loop = Core::EventLoop::current_weak();
            m_started.broadcast();
        }
        s_connection = connect_to_session_bus();
        if (!s_connection) {
            s_bus_unavailable = true;
            return 1;
        }
        return event_loop.exec();
    }

    NonnullRefPtr<Threading::Thread> m_thread;
    Mutex m_mutex;
    ConditionVariable m_started { m_mutex };
    RefPtr<Core::WeakEventLoopReference> m_event_loop;
};

void append_string_option(DBusMessageIter& options, char const* key, char const* value)
{
    DBusMessageIter entry;
    DBusMessageIter variant;
    dbus_message_iter_open_container(&options, DBUS_TYPE_DICT_ENTRY, nullptr, &entry);
    dbus_message_iter_append_basic(&entry, DBUS_TYPE_STRING, static_cast<void const*>(&key));
    dbus_message_iter_open_container(&entry, DBUS_TYPE_VARIANT, "s", &variant);
    dbus_message_iter_append_basic(&variant, DBUS_TYPE_STRING, static_cast<void const*>(&value));
    dbus_message_iter_close_container(&entry, &variant);
    dbus_message_iter_close_container(&options, &entry);
}

DBusMessage* create_inhibit_message(InhibitService const& service, ByteString const& reason)
{
    auto* message = dbus_message_new_method_call(service.bus_name, service.object_path, service.interface_name, "Inhibit");
    auto const* reason_string = reason.characters();

    switch (service.call) {
    case InhibitCall::ApplicationNameAndReason:
        dbus_message_append_args(message, DBUS_TYPE_STRING, &application_name, DBUS_TYPE_STRING, &reason_string, DBUS_TYPE_INVALID);
        break;
    case InhibitCall::GnomeSessionManager: {
        u32 toplevel_xid = 0;
        dbus_message_append_args(message, DBUS_TYPE_STRING, &application_name, DBUS_TYPE_UINT32, &toplevel_xid, DBUS_TYPE_STRING, &reason_string, DBUS_TYPE_UINT32, &service.flags, DBUS_TYPE_INVALID);
        break;
    }
    case InhibitCall::Portal: {
        char const* window = "";

        // Each inhibition needs a request handle of its own, which the portal derives from this token.
        static u64 next_handle_token = 0;
        auto handle_token = ByteString::formatted("ladybird_wake_lock_{}", next_handle_token++);

        DBusMessageIter arguments;
        dbus_message_iter_init_append(message, &arguments);
        dbus_message_iter_append_basic(&arguments, DBUS_TYPE_STRING, static_cast<void const*>(&window));
        dbus_message_iter_append_basic(&arguments, DBUS_TYPE_UINT32, &service.flags);

        DBusMessageIter options;
        dbus_message_iter_open_container(&arguments, DBUS_TYPE_ARRAY, "{sv}", &options);
        append_string_option(options, "reason", reason_string);
        append_string_option(options, "handle_token", handle_token.characters());
        dbus_message_iter_close_container(&arguments, &options);
        break;
    }
    }
    return message;
}

}

NonnullRefPtr<Inhibition> Inhibition::acquire(ReadonlySpan<InhibitService> services, StringView reason)
{
    // The portal reports a failing backend only later, through Request.Response, so no service can follow it.
    for (auto const& service : services.slice(0, services.size() - 1))
        VERIFY(service.call != InhibitCall::Portal);

    // Without a session bus, the inhibition is never asked for.
    auto inhibition = adopt_ref(*new Inhibition(services, reason));
    if (!s_bus_unavailable)
        BusThread::the().post([inhibition] { inhibition->start(); });
    return inhibition;
}

Inhibition::Inhibition(ReadonlySpan<InhibitService> services, ByteString reason)
    : m_services(services)
    , m_reason(move(reason))
{
}

void Inhibition::release()
{
    BusThread::the().post([inhibition = NonnullRefPtr { *this }] { inhibition->stop(); });
}

void Inhibition::start()
{
    // The bus may have gone away while this was queued.
    if (s_bus_unavailable)
        return;
    for (auto const& service : m_services)
        watch_owner_of(service.bus_name);
    live_inhibitions().append(*this);
    ask_next_service();
}

void Inhibition::stop()
{
    m_released = true;
    live_inhibitions().remove_first_matching([&](auto const& inhibition) { return inhibition.ptr() == this; });
    if (m_holding_service_index.has_value())
        lift();
}

void Inhibition::did_change_name_owner(StringView name, StringView old_owner, StringView new_owner)
{
    if (!any_of(m_services, [&](auto const& service) { return name == service.bus_name; }))
        return;

    if (m_holding_service_index.has_value()) {
        // The inhibition went away with the process that held it.
        if (old_owner == m_holder_bus_name) {
            m_holding_service_index.clear();
            ask_services_from_the_first();
        }
        return;
    }

    if (new_owner.is_empty())
        return;
    if (m_awaiting_reply) {
        m_ask_again_after_reply = true;
        return;
    }
    ask_services_from_the_first();
}

// The portal hands back its request before the desktop has taken the inhibition, and reports a failure only after.
void Inhibition::did_receive_portal_response(StringView sender, StringView request_handle, u32 response)
{
    if (response == 0 || !m_holding_service_index.has_value())
        return;
    if (m_services[*m_holding_service_index].call != InhibitCall::Portal || sender != m_holder_bus_name || request_handle != m_portal_request_handle)
        return;
    lift();
    ask_next_service();
}

void Inhibition::ask_services_from_the_first()
{
    m_next_service_index = 0;
    ask_next_service();
}

void Inhibition::ask_next_service()
{
    if (m_next_service_index == m_services.size()) {
        if (exchange(m_ask_again_after_reply, false)) {
            ask_services_from_the_first();
            return;
        }
        dbgln("WakeLock: No service on the session bus took the inhibition for \"{}\" yet", m_reason);
        return;
    }
    auto service_index = m_next_service_index++;

    auto* message = create_inhibit_message(m_services[service_index], m_reason);
    DBusPendingCall* pending = nullptr;
    dbus_connection_send_with_reply(s_connection, message, &pending, DBUS_TIMEOUT_USE_DEFAULT);
    dbus_message_unref(message);
    // A connection that has closed hands back no pending call.
    if (!pending)
        return;
    m_awaiting_reply = true;

    struct Context {
        AK_ALLOC_WITH_KMALLOC;
        NonnullRefPtr<Inhibition> inhibition;
        size_t service_index;
    };
    dbus_pending_call_set_notify(
        pending, [](DBusPendingCall* pending, void* data) {
            auto& context = *static_cast<Context*>(data);
            auto* reply = dbus_pending_call_steal_reply(pending);
            context.inhibition->did_receive_reply(context.service_index, reply);
            dbus_message_unref(reply); },
        new Context { *this, service_index }, [](void* data) { delete static_cast<Context*>(data); });
    dbus_pending_call_unref(pending);
}

void Inhibition::did_receive_reply(size_t service_index, DBusMessage* reply)
{
    m_awaiting_reply = false;

    bool inhibited = false;
    if (dbus_message_get_type(reply) == DBUS_MESSAGE_TYPE_METHOD_RETURN) {
        if (m_services[service_index].call == InhibitCall::Portal) {
            char const* handle = nullptr;
            inhibited = dbus_message_get_args(reply, nullptr, DBUS_TYPE_OBJECT_PATH, &handle, DBUS_TYPE_INVALID);
            if (inhibited)
                m_portal_request_handle = handle;
        } else {
            inhibited = dbus_message_get_args(reply, nullptr, DBUS_TYPE_UINT32, &m_cookie, DBUS_TYPE_INVALID);
        }
    }

    if (!inhibited) {
        if (!m_released)
            ask_next_service();
        return;
    }

    m_ask_again_after_reply = false;
    m_holding_service_index = service_index;
    m_holder_bus_name = dbus_message_get_sender(reply);
    if (m_released)
        lift();
}

void Inhibition::lift()
{
    auto const& service = m_services[m_holding_service_index.release_value()];

    DBusMessage* message = nullptr;
    switch (service.call) {
    case InhibitCall::ApplicationNameAndReason:
        message = dbus_message_new_method_call(m_holder_bus_name.characters(), service.object_path, service.interface_name, "UnInhibit");
        dbus_message_append_args(message, DBUS_TYPE_UINT32, &m_cookie, DBUS_TYPE_INVALID);
        break;
    case InhibitCall::GnomeSessionManager:
        message = dbus_message_new_method_call(m_holder_bus_name.characters(), service.object_path, service.interface_name, "Uninhibit");
        dbus_message_append_args(message, DBUS_TYPE_UINT32, &m_cookie, DBUS_TYPE_INVALID);
        break;
    case InhibitCall::Portal:
        message = dbus_message_new_method_call(m_holder_bus_name.characters(), m_portal_request_handle.characters(), portal_request_interface_name, "Close");
        break;
    }

    dbus_message_set_no_reply(message, TRUE);
    dbus_connection_send(s_connection, message, nullptr);
    dbus_message_unref(message);
}

}
