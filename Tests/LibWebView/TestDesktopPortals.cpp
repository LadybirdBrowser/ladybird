/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include <AK/Atomic.h>
#include <AK/ByteString.h>
#include <AK/NumericLimits.h>
#include <AK/RefCounted.h>
#include <AK/ScopeGuard.h>
#include <AK/Vector.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Timer.h>
#include <LibTest/TestCase.h>
#include <LibThreading/Thread.h>
#include <LibURL/Parser.h>
#include <LibWebView/DBusEventLoopConnection.h>
#include <LibWebView/DesktopPortal.h>
#include <LibWebView/GeolocationProviderPortal.h>
#include <LibWebView/PlatformAuthenticatorBackend.h>

#include <dbus/dbus.h>
#include <signal.h>
#include <spawn.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/wait.h>
#include <unistd.h>

extern char** environ;

// A session bus of the test's own, so that nothing on the machine's bus answers in place of the stand-in portal. libdbus
// reads the session bus address once, so every test shares the one bus.
static pid_t s_bus_pid = 0;

static void stop_the_session_bus()
{
    if (s_bus_pid > 0) {
        kill(s_bus_pid, SIGTERM);
        waitpid(s_bus_pid, nullptr, 0);
    }
}

static constexpr auto bus_configuration = R"(<busconfig>
  <type>session</type>
  <listen>unix:tmpdir=/tmp</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
)"sv;

static bool start_a_session_bus()
{
    static bool s_started = [] {
        char configuration_path[] = "/tmp/desktop-portal-bus-XXXXXX";
        auto configuration_fd = mkstemp(configuration_path);
        if (configuration_fd < 0)
            return false;
        // The daemon has read its configuration by the time it prints its address.
        ScopeGuard remove_configuration = [&] { unlink(configuration_path); };
        auto written = write(configuration_fd, bus_configuration.characters_without_null_termination(), bus_configuration.length());
        close(configuration_fd);
        if (written != static_cast<ssize_t>(bus_configuration.length()))
            return false;
        auto configuration_argument = ByteString::formatted("--config-file={}", configuration_path);

        int fds[2];
        if (pipe(fds) < 0)
            return false;
        posix_spawn_file_actions_t actions;
        posix_spawn_file_actions_init(&actions);
        posix_spawn_file_actions_adddup2(&actions, fds[1], STDOUT_FILENO);
        posix_spawn_file_actions_addclose(&actions, fds[0]);
        char const* arguments[] = { "dbus-daemon", configuration_argument.characters(), "--nofork", "--nopidfile", "--print-address=1", nullptr };
        auto result = posix_spawnp(&s_bus_pid, "dbus-daemon", &actions, nullptr, const_cast<char**>(arguments), environ);
        posix_spawn_file_actions_destroy(&actions);
        close(fds[1]);
        if (result != 0) {
            close(fds[0]);
            return false;
        }
        atexit(stop_the_session_bus);

        auto* output = fdopen(fds[0], "r");
        char address[1024] = {};
        auto got_address = fgets(address, sizeof(address), output) != nullptr;
        fclose(output);
        if (!got_address)
            return false;
        address[strcspn(address, "\n")] = '\0';
        setenv("DBUS_SESSION_BUS_ADDRESS", address, 1);
        return true;
    }();
    if (!s_started)
        warnln("No dbus-daemon could be started, so the desktop portals can't be stood in for: skipping the test.");
    return s_started;
}

struct StandInPortal {
    DBusConnection* connection { nullptr };
    RefPtr<WebView::DBusEventLoopConnection> event_loop_connection;

    bool has_location_interface { true };
    bool create_session_is_allowed { true };
    bool start_is_allowed { true };
    bool answers_start { true };
    bool responds_to_start_before_it_replies { false };
    bool replies_to_start { true };
    DBusMessage* unanswered_start { nullptr };
    bool replies_to_close { true };
    DBusMessage* unanswered_close { nullptr };
    char const* close_error { nullptr };
    bool still_has_the_request { false };
    u32 start_response { 0 };
    ByteString client_name;
    ByteString start_request_handle;
    size_t requests_closed { 0 };
    Vector<double> latitudes { 35.6812 };
    ByteString session_handle;
    size_t sessions_created { 0 };
    size_t sessions_closed { 0 };

    bool has_open_uri_interface { true };
    bool answers_open_uri { true };
    bool knows_handle_tokens { true };
    u32 open_uri_response { 0 };
    ByteString open_uri_request_handle;
    size_t open_uri_requests_closed { 0 };
    Vector<ByteString> opened_uris;
    Vector<ByteString> activation_tokens;

    StandInPortal()
    {
        connection = dbus_bus_get_private(DBUS_BUS_SESSION, nullptr);
        VERIFY(connection);
        event_loop_connection = WebView::DBusEventLoopConnection::adopt(connection);
        dbus_bus_request_name(connection, "org.freedesktop.portal.Desktop", DBUS_NAME_FLAG_REPLACE_EXISTING, nullptr);
        dbus_connection_add_filter(
            connection, [](DBusConnection*, DBusMessage* message, void* data) {
                return static_cast<StandInPortal*>(data)->handle(*message);
            },
            this, nullptr);
    }

    ~StandInPortal()
    {
        if (unanswered_start)
            dbus_message_unref(unanswered_start);
        if (unanswered_close)
            dbus_message_unref(unanswered_close);
        dbus_bus_release_name(connection, "org.freedesktop.portal.Desktop", nullptr);
        event_loop_connection->close();
    }

    static ByteString token_from_options(DBusMessage& message, char const* key)
    {
        DBusMessageIter arguments;
        if (!dbus_message_iter_init(&message, &arguments))
            return {};
        while (dbus_message_iter_get_arg_type(&arguments) != DBUS_TYPE_ARRAY) {
            if (!dbus_message_iter_next(&arguments))
                return {};
        }
        DBusMessageIter entries;
        dbus_message_iter_recurse(&arguments, &entries);
        for (; dbus_message_iter_get_arg_type(&entries) == DBUS_TYPE_DICT_ENTRY; dbus_message_iter_next(&entries)) {
            DBusMessageIter entry;
            DBusMessageIter variant;
            char const* name = nullptr;
            char const* value = nullptr;
            dbus_message_iter_recurse(&entries, &entry);
            dbus_message_iter_get_basic(&entry, &name);
            dbus_message_iter_next(&entry);
            dbus_message_iter_recurse(&entry, &variant);
            dbus_message_iter_get_basic(&variant, &value);
            if (StringView { name, strlen(name) } == StringView { key, strlen(key) })
                return value;
        }
        return {};
    }

    static ByteString sender_element(DBusMessage& message)
    {
        return ByteString { dbus_message_get_sender(&message) }.substring(1).replace("."sv, "_"sv);
    }

    void reply_with_path(DBusMessage& message, ByteString const& path)
    {
        auto* reply = dbus_message_new_method_return(&message);
        auto const* characters = path.characters();
        dbus_message_append_args(reply, DBUS_TYPE_OBJECT_PATH, &characters, DBUS_TYPE_INVALID);
        dbus_connection_send(connection, reply, nullptr);
        dbus_message_unref(reply);
    }

    void send_response(ByteString const& request_handle, u32 response, DBusConnection* sending_connection = nullptr)
    {
        auto* signal = dbus_message_new_signal(request_handle.characters(), "org.freedesktop.portal.Request", "Response");
        if (sending_connection)
            dbus_message_set_destination(signal, client_name.characters());
        DBusMessageIter arguments;
        DBusMessageIter results;
        dbus_message_iter_init_append(signal, &arguments);
        dbus_message_iter_append_basic(&arguments, DBUS_TYPE_UINT32, &response);
        dbus_message_iter_open_container(&arguments, DBUS_TYPE_ARRAY, "{sv}", &results);
        dbus_message_iter_close_container(&arguments, &results);
        dbus_connection_send(sending_connection ? sending_connection : connection, signal, nullptr);
        dbus_message_unref(signal);
    }

    void reply_to_start()
    {
        auto* start = exchange(unanswered_start, nullptr);
        reply_with_path(*start, start_request_handle);
        dbus_message_unref(start);
    }

    void refuse_start()
    {
        auto* start = exchange(unanswered_start, nullptr);
        auto* error = dbus_message_new_error(start, DBUS_ERROR_FAILED, "Invalid session");
        dbus_connection_send(connection, error, nullptr);
        dbus_message_unref(error);
        dbus_message_unref(start);
    }

    void reply_to_close()
    {
        auto* close = exchange(unanswered_close, nullptr);
        auto* reply = dbus_message_new_method_return(close);
        dbus_connection_send(connection, reply, nullptr);
        dbus_message_unref(reply);
        dbus_message_unref(close);
    }

    static void append_double(DBusMessageIter& location, char const* key, double value)
    {
        DBusMessageIter entry;
        DBusMessageIter variant;
        dbus_message_iter_open_container(&location, DBUS_TYPE_DICT_ENTRY, nullptr, &entry);
        dbus_message_iter_append_basic(&entry, DBUS_TYPE_STRING, &key);
        dbus_message_iter_open_container(&entry, DBUS_TYPE_VARIANT, DBUS_TYPE_DOUBLE_AS_STRING, &variant);
        dbus_message_iter_append_basic(&variant, DBUS_TYPE_DOUBLE, &value);
        dbus_message_iter_close_container(&entry, &variant);
        dbus_message_iter_close_container(&location, &entry);
    }

    void send_location(double latitude, DBusConnection* sending_connection = nullptr)
    {
        auto* signal = dbus_message_new_signal("/org/freedesktop/portal/desktop", "org.freedesktop.portal.Location", "LocationUpdated");
        // A signal from anyone else goes straight to the client, as no match rule lets it through.
        if (sending_connection)
            dbus_message_set_destination(signal, client_name.characters());
        DBusMessageIter arguments;
        DBusMessageIter location;
        auto const* session = session_handle.characters();
        dbus_message_iter_init_append(signal, &arguments);
        dbus_message_iter_append_basic(&arguments, DBUS_TYPE_OBJECT_PATH, &session);
        dbus_message_iter_open_container(&arguments, DBUS_TYPE_ARRAY, "{sv}", &location);
        append_double(location, "Latitude", latitude);
        append_double(location, "Longitude", 139.7671);
        append_double(location, "Accuracy", 25.0);
        append_double(location, "Altitude", NumericLimits<double>::lowest());
        append_double(location, "Speed", -1.0);
        append_double(location, "Heading", 90.0);
        dbus_message_iter_close_container(&arguments, &location);
        dbus_connection_send(sending_connection ? sending_connection : connection, signal, nullptr);
        dbus_message_unref(signal);
    }

    void close_session_from_the_portal()
    {
        auto* signal = dbus_message_new_signal(session_handle.characters(), "org.freedesktop.portal.Session", "Closed");
        DBusMessageIter arguments;
        DBusMessageIter details;
        dbus_message_iter_init_append(signal, &arguments);
        dbus_message_iter_open_container(&arguments, DBUS_TYPE_ARRAY, "{sv}", &details);
        dbus_message_iter_close_container(&arguments, &details);
        dbus_connection_send(connection, signal, nullptr);
        dbus_message_unref(signal);
    }

    DBusHandlerResult handle(DBusMessage& message)
    {
        if (dbus_message_is_method_call(&message, "org.freedesktop.portal.Location", "CreateSession")) {
            if (!has_location_interface) {
                auto* error = dbus_message_new_error(&message, DBUS_ERROR_UNKNOWN_METHOD, "No such interface");
                dbus_connection_send(connection, error, nullptr);
                dbus_message_unref(error);
                return DBUS_HANDLER_RESULT_HANDLED;
            }
            if (!create_session_is_allowed) {
                auto* error = dbus_message_new_error(&message, "org.freedesktop.portal.Error.NotAllowed", "Location services are disabled");
                dbus_connection_send(connection, error, nullptr);
                dbus_message_unref(error);
                return DBUS_HANDLER_RESULT_HANDLED;
            }
            ++sessions_created;
            client_name = dbus_message_get_sender(&message);
            session_handle = ByteString::formatted("/org/freedesktop/portal/desktop/session/{}/{}", sender_element(message), token_from_options(message, "session_handle_token"));
            reply_with_path(message, session_handle);
            return DBUS_HANDLER_RESULT_HANDLED;
        }
        if (dbus_message_is_method_call(&message, "org.freedesktop.portal.Location", "Start")) {
            if (!start_is_allowed) {
                auto* error = dbus_message_new_error(&message, "org.freedesktop.portal.Error.NotAllowed", "Location services are disabled");
                dbus_connection_send(connection, error, nullptr);
                dbus_message_unref(error);
                return DBUS_HANDLER_RESULT_HANDLED;
            }
            auto request_handle = ByteString::formatted("/org/freedesktop/portal/desktop/request/{}/{}", sender_element(message), token_from_options(message, "handle_token"));
            start_request_handle = request_handle;
            if (!replies_to_start) {
                unanswered_start = dbus_message_ref(&message);
                return DBUS_HANDLER_RESULT_HANDLED;
            }
            if (answers_start && responds_to_start_before_it_replies)
                send_response(request_handle, start_response);
            reply_with_path(message, request_handle);
            if (!answers_start)
                return DBUS_HANDLER_RESULT_HANDLED;
            if (!responds_to_start_before_it_replies)
                send_response(request_handle, start_response);
            if (start_response == 0) {
                for (auto latitude : latitudes)
                    send_location(latitude);
            }
            return DBUS_HANDLER_RESULT_HANDLED;
        }
        if (dbus_message_is_method_call(&message, "org.freedesktop.portal.OpenURI", "OpenURI")) {
            if (!has_open_uri_interface) {
                auto* error = dbus_message_new_error(&message, DBUS_ERROR_UNKNOWN_METHOD, "No such interface");
                dbus_connection_send(connection, error, nullptr);
                dbus_message_unref(error);
                return DBUS_HANDLER_RESULT_HANDLED;
            }
            char const* parent_window = nullptr;
            char const* uri = nullptr;
            dbus_message_get_args(&message, nullptr, DBUS_TYPE_STRING, &parent_window, DBUS_TYPE_STRING, &uri, DBUS_TYPE_INVALID);
            opened_uris.append(uri);
            activation_tokens.append(token_from_options(message, "activation_token"));
            client_name = dbus_message_get_sender(&message);
            auto request_handle = ByteString::formatted("/org/freedesktop/portal/desktop/request/{}/{}", sender_element(message), token_from_options(message, "handle_token"));
            if (!knows_handle_tokens)
                request_handle = "/org/freedesktop/portal/desktop/request/1"sv;
            open_uri_request_handle = request_handle;
            if (answers_open_uri)
                send_response(request_handle, open_uri_response);
            reply_with_path(message, request_handle);
            return DBUS_HANDLER_RESULT_HANDLED;
        }
        if (dbus_message_is_method_call(&message, "org.freedesktop.portal.Request", "Close")) {
            if (start_request_handle == dbus_message_get_path(&message))
                ++requests_closed;
            if (open_uri_request_handle == dbus_message_get_path(&message))
                ++open_uri_requests_closed;
            if (!replies_to_close) {
                unanswered_close = dbus_message_ref(&message);
                return DBUS_HANDLER_RESULT_HANDLED;
            }
            if (close_error) {
                auto* error = dbus_message_new_error(&message, close_error, "The request isn't closed");
                dbus_connection_send(connection, error, nullptr);
                dbus_message_unref(error);
                return DBUS_HANDLER_RESULT_HANDLED;
            }
            auto* reply = dbus_message_new_method_return(&message);
            dbus_connection_send(connection, reply, nullptr);
            dbus_message_unref(reply);
            return DBUS_HANDLER_RESULT_HANDLED;
        }
        // Without an answer here, libdbus replies that there is no such object.
        if (still_has_the_request && dbus_message_is_method_call(&message, DBUS_INTERFACE_PROPERTIES, "GetAll")) {
            auto* reply = dbus_message_new_method_return(&message);
            DBusMessageIter arguments;
            DBusMessageIter properties;
            dbus_message_iter_init_append(reply, &arguments);
            dbus_message_iter_open_container(&arguments, DBUS_TYPE_ARRAY, "{sv}", &properties);
            dbus_message_iter_close_container(&arguments, &properties);
            dbus_connection_send(connection, reply, nullptr);
            dbus_message_unref(reply);
            return DBUS_HANDLER_RESULT_HANDLED;
        }
        if (dbus_message_is_method_call(&message, "org.freedesktop.portal.Session", "Close")) {
            if (session_handle == dbus_message_get_path(&message))
                ++sessions_closed;
            auto* reply = dbus_message_new_method_return(&message);
            dbus_connection_send(connection, reply, nullptr);
            dbus_message_unref(reply);
            return DBUS_HANDLER_RESULT_HANDLED;
        }
        return DBUS_HANDLER_RESULT_NOT_YET_HANDLED;
    }
};

// The bus passes on each connection's messages in order, so once it answers a call, it has passed on everything sent
// before the call.
static void wait_until_the_bus_has_passed_on(DBusConnection* connection)
{
    auto* call = dbus_message_new_method_call(DBUS_SERVICE_DBUS, DBUS_PATH_DBUS, DBUS_INTERFACE_DBUS, "GetId");
    auto* reply = dbus_connection_send_with_reply_and_block(connection, call, DBUS_TIMEOUT_USE_DEFAULT, nullptr);
    dbus_message_unref(call);
    VERIFY(reply);
    dbus_message_unref(reply);
}

static bool spin_until(Function<bool()> condition, AK::Duration timeout = AK::Duration::from_seconds(5))
{
    bool timed_out = false;
    auto timer = Core::Timer::create_single_shot(timeout, [&] { timed_out = true; });
    timer->start();
    Core::EventLoop::current().spin_until([&] { return timed_out || condition(); });
    return !timed_out;
}

TEST_CASE(a_current_position_comes_from_the_portal_and_its_session_is_closed_after)
{
    if (!start_a_session_bus())
        return;
    Core::EventLoop loop;
    StandInPortal portal;
    auto provider = MUST(WebView::GeolocationProviderPortal::create());

    Optional<Core::GeolocationCoordinates> coordinates;
    EXPECT(!provider->request_current_position([&](auto position) { coordinates = position; }, [](auto) { FAIL("unexpected error"); }).is_error());
    EXPECT(spin_until([&] { return coordinates.has_value() && portal.sessions_closed == 1; }));

    EXPECT_EQ(coordinates->latitude, 35.6812);
    EXPECT_EQ(coordinates->longitude, 139.7671);
    EXPECT_EQ(coordinates->accuracy, 25.0);
    EXPECT(!coordinates->altitude.has_value());
    EXPECT(!coordinates->speed.has_value());
    EXPECT_EQ(coordinates->heading, 90.0);
}

TEST_CASE(a_portal_that_responds_before_it_replies_still_asked_the_user)
{
    if (!start_a_session_bus())
        return;
    Core::EventLoop loop;
    StandInPortal portal;
    portal.responds_to_start_before_it_replies = true;
    Vector<bool> prompt_changes;
    auto provider = MUST(WebView::GeolocationProviderPortal::create());
    provider->on_system_prompt_change = [&](bool is_asking_user) { prompt_changes.append(is_asking_user); };
    Optional<double> latitude;
    EXPECT(!provider->request_current_position([&](auto position) { latitude = position.latitude; }, [](auto) { FAIL("unexpected error"); }).is_error());
    EXPECT(spin_until([&] { return latitude.has_value(); }));
    EXPECT_EQ(prompt_changes, (Vector { true, false }));
}

TEST_CASE(a_request_the_user_refuses_at_the_portal_is_denied)
{
    if (!start_a_session_bus())
        return;
    Core::EventLoop loop;
    StandInPortal portal;
    portal.start_response = 1;
    auto provider = MUST(WebView::GeolocationProviderPortal::create());

    Optional<Core::GeolocationError> error;
    EXPECT(!provider->request_current_position([](auto) { FAIL("unexpected position"); }, [&](auto failure) { error = failure; }).is_error());
    EXPECT(spin_until([&] { return error.has_value(); }));
    EXPECT_EQ(error->type, Core::GeolocationError::Type::PermissionDenied);
}

TEST_CASE(a_portal_without_the_location_interface_has_no_position)
{
    if (!start_a_session_bus())
        return;
    Core::EventLoop loop;
    StandInPortal portal;
    portal.has_location_interface = false;
    auto provider = MUST(WebView::GeolocationProviderPortal::create());

    Optional<Core::GeolocationError> error;
    EXPECT(!provider->start_watching_position([](auto) { FAIL("unexpected position"); }, [&](auto failure) { error = failure; }).is_error());
    EXPECT(spin_until([&] { return error.has_value(); }));
    EXPECT_EQ(error->type, Core::GeolocationError::Type::PositionUnavailable);
}

TEST_CASE(watchers_share_one_session_until_the_last_one_stops)
{
    if (!start_a_session_bus())
        return;
    Core::EventLoop loop;
    StandInPortal portal;
    portal.latitudes = { 35.6812, 35.6813 };
    auto provider = MUST(WebView::GeolocationProviderPortal::create());

    Vector<double> first_latitudes;
    auto first = provider->start_watching_position([&](auto position) { first_latitudes.append(position.latitude); }, [](auto) { FAIL("unexpected error"); });
    EXPECT(!first.is_error());
    EXPECT(spin_until([&] { return first_latitudes.size() == 2; }));
    EXPECT_EQ(first_latitudes[1], 35.6813);

    Optional<double> second_latitude;
    auto second = provider->start_watching_position([&](auto position) { second_latitude = position.latitude; }, [](auto) { FAIL("unexpected error"); });
    EXPECT(!second.is_error());
    EXPECT(spin_until([&] { return second_latitude.has_value(); }));
    EXPECT_EQ(*second_latitude, 35.6813);
    EXPECT_EQ(portal.sessions_created, 1u);

    provider->stop_watching_position(first.value());
    second_latitude.clear();
    portal.send_location(35.6814);
    EXPECT(spin_until([&] { return second_latitude.has_value(); }));
    EXPECT_EQ(*second_latitude, 35.6814);
    EXPECT_EQ(first_latitudes.size(), 2u);
    EXPECT_EQ(portal.sessions_closed, 0u);

    provider->stop_watching_position(second.value());
    EXPECT(spin_until([&] { return portal.sessions_closed == 1; }));
}

TEST_CASE(a_watcher_that_stops_before_the_last_position_reaches_it_gets_nothing)
{
    if (!start_a_session_bus())
        return;
    Core::EventLoop loop;
    StandInPortal portal;
    auto provider = MUST(WebView::GeolocationProviderPortal::create());

    size_t positions = 0;
    auto first = provider->start_watching_position([&](auto) { ++positions; }, [](auto) { FAIL("unexpected error"); });
    EXPECT(!first.is_error());
    EXPECT(spin_until([&] { return positions == 1; }));

    auto second = provider->start_watching_position([](auto) { FAIL("unexpected position"); }, [](auto) { FAIL("unexpected error"); });
    EXPECT(!second.is_error());
    provider->stop_watching_position(second.value());
    for (int i = 0; i < 5; ++i)
        Core::EventLoop::current().pump(Core::EventLoop::WaitMode::PollForEvents);

    provider->stop_watching_position(first.value());
    EXPECT(spin_until([&] { return portal.sessions_closed == 1; }));
}

TEST_CASE(a_desktop_that_turns_location_off_denies_the_request)
{
    if (!start_a_session_bus())
        return;
    Core::EventLoop loop;
    StandInPortal portal;
    portal.create_session_is_allowed = false;
    portal.start_is_allowed = false;
    auto provider = MUST(WebView::GeolocationProviderPortal::create());

    Optional<Core::GeolocationError> error;
    EXPECT(!provider->request_current_position([](auto) { FAIL("unexpected position"); }, [&](auto failure) { error = failure; }).is_error());
    EXPECT(spin_until([&] { return error.has_value(); }));
    EXPECT_EQ(error->type, Core::GeolocationError::Type::PermissionDenied);

    Optional<Core::GeolocationError> watch_error;
    EXPECT(!provider->start_watching_position([](auto) { FAIL("unexpected position"); }, [&](auto failure) { watch_error = failure; }).is_error());
    EXPECT(spin_until([&] { return watch_error.has_value(); }));
    EXPECT_EQ(watch_error->type, Core::GeolocationError::Type::PermissionDenied);
    EXPECT_EQ(portal.sessions_created, 0u);
}

TEST_CASE(a_desktop_that_turns_location_off_after_the_session_is_made_denies_the_request)
{
    if (!start_a_session_bus())
        return;
    Core::EventLoop loop;
    StandInPortal portal;
    portal.start_is_allowed = false;
    auto provider = MUST(WebView::GeolocationProviderPortal::create());

    Optional<Core::GeolocationError> error;
    EXPECT(!provider->request_current_position([](auto) { FAIL("unexpected position"); }, [&](auto failure) { error = failure; }).is_error());
    EXPECT(spin_until([&] { return error.has_value(); }));
    EXPECT_EQ(error->type, Core::GeolocationError::Type::PermissionDenied);
}

TEST_CASE(a_session_the_portal_ends_reports_an_error_and_its_watchers_get_the_next_session)
{
    if (!start_a_session_bus())
        return;
    Core::EventLoop loop;
    StandInPortal portal;
    Vector<bool> prompt_changes;
    auto provider = MUST(WebView::GeolocationProviderPortal::create());
    provider->on_system_prompt_change = [&](bool is_asking_user) { prompt_changes.append(is_asking_user); };
    size_t positions = 0;
    Optional<Core::GeolocationError> error;
    EXPECT(!provider->start_watching_position([&](auto) { ++positions; }, [&](auto failure) { error = failure; }).is_error());
    EXPECT(spin_until([&] { return positions == 1; }));

    portal.close_session_from_the_portal();
    EXPECT(spin_until([&] { return error.has_value() && positions == 2; }));
    EXPECT_EQ(error->type, Core::GeolocationError::Type::PositionUnavailable);
    EXPECT_EQ(portal.sessions_created, 2u);
    EXPECT_EQ(portal.sessions_closed, 0u);
    // The user answers a portal only once, however many sessions it starts.
    EXPECT_EQ(prompt_changes, (Vector { true, false }));
}

TEST_CASE(a_session_the_portal_ends_before_any_position_is_not_started_again_right_away)
{
    if (!start_a_session_bus())
        return;
    Core::EventLoop loop;
    StandInPortal portal;
    portal.latitudes.clear();
    auto provider = MUST(WebView::GeolocationProviderPortal::create());

    size_t watched_positions = 0;
    Optional<Core::GeolocationError> error;
    EXPECT(!provider->start_watching_position([&](auto) { ++watched_positions; }, [&](auto failure) { error = failure; }).is_error());
    EXPECT(spin_until([&] { return !portal.session_handle.is_empty(); }));

    portal.close_session_from_the_portal();
    EXPECT(spin_until([&] { return error.has_value(); }));
    EXPECT(!spin_until([&] { return portal.sessions_created > 1; }, AK::Duration::from_milliseconds(500)));

    portal.latitudes.append(35.6812);
    Optional<Core::GeolocationCoordinates> coordinates;
    EXPECT(!provider->request_current_position([&](auto position) { coordinates = position; }, [](auto) { FAIL("unexpected error"); }).is_error());
    EXPECT(spin_until([&] { return coordinates.has_value() && watched_positions == 1; }));
    EXPECT_EQ(portal.sessions_created, 2u);
}

TEST_CASE(a_start_the_portal_fails_is_tried_again_for_watchers)
{
    if (!start_a_session_bus())
        return;
    Core::EventLoop loop;
    StandInPortal portal;
    portal.start_response = 2;
    auto provider = MUST(WebView::GeolocationProviderPortal::create());
    provider->set_first_retry_delay_for_testing(AK::Duration::from_milliseconds(50));

    size_t errors = 0;
    Optional<double> latitude;
    EXPECT(!provider->start_watching_position([&](auto position) { latitude = position.latitude; }, [&](auto failure) {
        EXPECT_EQ(failure.type, Core::GeolocationError::Type::PositionUnavailable);
        if (++errors == 2)
            portal.start_response = 0; }).is_error());
    EXPECT(spin_until([&] { return latitude.has_value(); }));
    EXPECT_EQ(errors, 2u);
    EXPECT_EQ(portal.sessions_created, 3u);
}

TEST_CASE(a_watcher_waits_with_another_try_that_could_ask_the_user)
{
    if (!start_a_session_bus())
        return;
    Core::EventLoop loop;
    StandInPortal portal;
    portal.start_response = 2;
    size_t prompts = 0;
    bool may_ask = false;
    auto provider = MUST(WebView::GeolocationProviderPortal::create());
    provider->set_first_retry_delay_for_testing(AK::Duration::from_milliseconds(50));
    provider->on_system_prompt_change = [&](bool is_asking_user) { prompts += is_asking_user ? 1 : 0; };
    provider->may_ask_user_unprompted = [&] { return may_ask; };

    size_t positions = 0;
    size_t errors = 0;
    EXPECT(!provider->start_watching_position([&](auto) { ++positions; }, [&](auto) { ++errors; }).is_error());
    EXPECT(spin_until([&] { return errors == 1; }));
    EXPECT(!spin_until([&] { return portal.sessions_created > 1; }, AK::Duration::from_milliseconds(300)));
    EXPECT_EQ(prompts, 1u);

    portal.start_response = 0;
    may_ask = true;
    EXPECT(spin_until([&] { return positions == 1; }));
    EXPECT_EQ(prompts, 2u);

    // The user has answered this portal, so another session asks nothing.
    may_ask = false;
    portal.close_session_from_the_portal();
    EXPECT(spin_until([&] { return positions == 2; }));
    EXPECT_EQ(prompts, 2u);
}

TEST_CASE(a_watcher_that_waits_to_ask_the_next_portal_does_not_wait_out_an_earlier_delay)
{
    if (!start_a_session_bus())
        return;
    Core::EventLoop loop;
    Optional<StandInPortal> portal;
    portal.emplace();
    portal->start_response = 2;
    bool may_ask = false;
    auto provider = MUST(WebView::GeolocationProviderPortal::create());
    provider->set_first_retry_delay_for_testing(AK::Duration::from_seconds(300));
    provider->may_ask_user_unprompted = [&] { return may_ask; };

    bool has_position = false;
    size_t errors = 0;
    EXPECT(!provider->start_watching_position([&](auto) { has_position = true; }, [&](auto) { ++errors; }).is_error());
    EXPECT(spin_until([&] { return errors == 1; }));

    provider->set_first_retry_delay_for_testing(AK::Duration::from_milliseconds(50));
    portal.clear();
    portal.emplace();
    EXPECT(!spin_until([&] { return portal->sessions_created > 0; }, AK::Duration::from_milliseconds(300)));
    may_ask = true;
    EXPECT(spin_until([&] { return has_position; }));
}

TEST_CASE(another_try_that_may_no_longer_ask_the_user_once_it_has_a_session_waits)
{
    if (!start_a_session_bus())
        return;
    Core::EventLoop loop;
    StandInPortal portal;
    portal.start_response = 2;
    size_t prompts = 0;
    size_t sessions_that_may_ask = 1;
    auto provider = MUST(WebView::GeolocationProviderPortal::create());
    provider->set_first_retry_delay_for_testing(AK::Duration::from_milliseconds(50));
    provider->on_system_prompt_change = [&](bool is_asking_user) { prompts += is_asking_user ? 1 : 0; };
    provider->may_ask_user_unprompted = [&] { return portal.sessions_created <= sessions_that_may_ask; };

    size_t positions = 0;
    size_t errors = 0;
    EXPECT(!provider->start_watching_position([&](auto) { ++positions; }, [&](auto) { ++errors; }).is_error());
    EXPECT(spin_until([&] { return portal.sessions_created == 2 && portal.sessions_closed == 2; }));
    EXPECT(!spin_until([&] { return portal.sessions_created > 2; }, AK::Duration::from_milliseconds(300)));
    EXPECT_EQ(prompts, 1u);
    EXPECT_EQ(errors, 1u);

    portal.start_response = 0;
    sessions_that_may_ask = 3;
    EXPECT(spin_until([&] { return positions == 1; }));
    EXPECT_EQ(prompts, 2u);
}

TEST_CASE(a_page_that_asks_while_another_try_gets_its_session_does_not_wait)
{
    if (!start_a_session_bus())
        return;
    Core::EventLoop loop;
    StandInPortal portal;
    portal.start_response = 2;
    IGNORE_USE_IN_ESCAPING_LAMBDA bool has_position = false;
    IGNORE_USE_IN_ESCAPING_LAMBDA auto provider = MUST(WebView::GeolocationProviderPortal::create());
    provider->set_first_retry_delay_for_testing(AK::Duration::from_milliseconds(50));
    provider->may_ask_user_unprompted = [&] {
        if (portal.sessions_created != 1)
            return false;
        portal.start_response = 0;
        Core::deferred_invoke([&] {
            EXPECT(!provider->request_current_position([&](auto) { has_position = true; }, [](auto) { FAIL("unexpected error"); }).is_error());
        });
        return true;
    };

    EXPECT(!provider->start_watching_position([](auto) { }, [](auto) { }).is_error());
    EXPECT(spin_until([&] { return has_position; }));
    EXPECT_EQ(portal.sessions_created, 2u);
}

TEST_CASE(an_answer_to_a_request_being_closed_lets_the_next_try_start)
{
    if (!start_a_session_bus())
        return;
    // The user can allow the request or refuse it, and the portal remembers either.
    for (u32 response : { 0u, 1u }) {
        Core::EventLoop loop;
        StandInPortal portal;
        portal.answers_start = false;
        portal.replies_to_close = false;
        auto provider = MUST(WebView::GeolocationProviderPortal::create());
        provider->set_first_retry_delay_for_testing(AK::Duration::from_milliseconds(50));
        provider->may_ask_user_unprompted = [] { return false; };
        bool has_position = false;
        bool was_denied = false;
        EXPECT(!provider->start_watching_position([&](auto) { has_position = true; }, [&](auto error) { was_denied = error.type == Core::GeolocationError::Type::PermissionDenied; }).is_error());
        EXPECT(spin_until([&] { return !portal.start_request_handle.is_empty(); }));

        portal.close_session_from_the_portal();
        EXPECT(spin_until([&] { return portal.unanswered_close != nullptr; }));
        EXPECT(!spin_until([&] { return portal.sessions_created > 1; }, AK::Duration::from_milliseconds(300)));

        portal.answers_start = true;
        portal.start_response = response;
        portal.send_response(portal.start_request_handle, response);
        EXPECT(spin_until([&] { return has_position || was_denied; }));
        EXPECT_EQ(has_position, response == 0);
        EXPECT_EQ(portal.sessions_created, 2u);
    }
}

TEST_CASE(a_portal_that_goes_away_reports_an_error_and_its_watchers_get_a_session_from_the_next_one)
{
    if (!start_a_session_bus())
        return;
    Core::EventLoop loop;
    Optional<StandInPortal> portal;
    portal.emplace();
    Vector<bool> prompt_changes;
    auto provider = MUST(WebView::GeolocationProviderPortal::create());
    provider->on_system_prompt_change = [&](bool is_asking_user) { prompt_changes.append(is_asking_user); };
    Vector<double> latitudes;
    Optional<Core::GeolocationError> error;
    EXPECT(!provider->start_watching_position([&](auto position) { latitudes.append(position.latitude); }, [&](auto failure) { error = failure; }).is_error());
    EXPECT(spin_until([&] { return latitudes.size() == 1; }));

    portal.clear();
    EXPECT(spin_until([&] { return error.has_value(); }));
    EXPECT_EQ(error->type, Core::GeolocationError::Type::PositionUnavailable);

    portal.emplace();
    portal->latitudes = { 35.6815 };
    EXPECT(spin_until([&] { return latitudes.size() == 2; }));
    EXPECT_EQ(latitudes[1], 35.6815);
    EXPECT_EQ(portal->sessions_created, 1u);
    // The next portal can ask the user again.
    EXPECT_EQ(prompt_changes, (Vector { true, false, true, false }));
}

TEST_CASE(a_position_from_anyone_but_the_portal_is_ignored)
{
    if (!start_a_session_bus())
        return;
    Core::EventLoop loop;
    StandInPortal portal;
    auto provider = MUST(WebView::GeolocationProviderPortal::create());

    Vector<double> latitudes;
    EXPECT(!provider->start_watching_position([&](auto position) { latitudes.append(position.latitude); }, [](auto) { FAIL("unexpected error"); }).is_error());
    EXPECT(spin_until([&] { return latitudes.size() == 1; }));

    auto* other_connection = dbus_bus_get_private(DBUS_BUS_SESSION, nullptr);
    VERIFY(other_connection);
    portal.send_location(1.0, other_connection);
    wait_until_the_bus_has_passed_on(other_connection);
    portal.send_location(35.6815);
    EXPECT(spin_until([&] { return latitudes.size() == 2; }));
    EXPECT_EQ(latitudes[1], 35.6815);
    dbus_connection_close(other_connection);
    dbus_connection_unref(other_connection);
}

TEST_CASE(giving_up_while_the_portal_asks_the_user_closes_the_request)
{
    if (!start_a_session_bus())
        return;
    Core::EventLoop loop;
    StandInPortal portal;
    portal.answers_start = false;
    Optional<bool> is_asking_user;
    auto provider = MUST(WebView::GeolocationProviderPortal::create());
    provider->on_system_prompt_change = [&](bool is_asking) { is_asking_user = is_asking; };
    auto request = provider->request_current_position([](auto) { FAIL("unexpected position"); }, [](auto) { FAIL("unexpected error"); });
    EXPECT(!request.is_error());
    EXPECT(spin_until([&] { return !portal.start_request_handle.is_empty() && is_asking_user == true; }));

    provider->cancel_current_position_request(request.value());
    EXPECT(spin_until([&] { return portal.requests_closed == 1 && portal.sessions_closed == 1; }));
    EXPECT(spin_until([&] { return is_asking_user == false; }));
}

TEST_CASE(a_dialog_that_the_portal_keeps_open_after_a_request_is_given_up_still_asks_the_user)
{
    if (!start_a_session_bus())
        return;
    Core::EventLoop loop;
    StandInPortal portal;
    portal.answers_start = false;
    portal.replies_to_close = false;
    Vector<bool> prompt_changes;
    auto provider = MUST(WebView::GeolocationProviderPortal::create());
    provider->on_system_prompt_change = [&](bool is_asking_user) { prompt_changes.append(is_asking_user); };
    auto request = provider->request_current_position([](auto) { FAIL("unexpected position"); }, [](auto) { FAIL("unexpected error"); });
    EXPECT(!request.is_error());
    EXPECT(spin_until([&] { return !portal.start_request_handle.is_empty(); }));

    provider->cancel_current_position_request(request.value());
    EXPECT(spin_until([&] { return portal.unanswered_close && portal.sessions_closed == 1; }));
    wait_until_the_bus_has_passed_on(portal.connection);
    EXPECT_EQ(prompt_changes, (Vector { true }));

    portal.reply_to_close();
    EXPECT(spin_until([&] { return prompt_changes.size() == 2; }));
    EXPECT_EQ(prompt_changes, (Vector { true, false }));
}

TEST_CASE(a_request_given_up_before_the_portal_replies_is_closed_once_it_does)
{
    if (!start_a_session_bus())
        return;
    Core::EventLoop loop;
    StandInPortal portal;
    portal.answers_start = false;
    portal.replies_to_start = false;
    Vector<bool> prompt_changes;
    auto provider = MUST(WebView::GeolocationProviderPortal::create());
    provider->on_system_prompt_change = [&](bool is_asking_user) { prompt_changes.append(is_asking_user); };
    auto request = provider->request_current_position([](auto) { FAIL("unexpected position"); }, [](auto) { FAIL("unexpected error"); });
    EXPECT(!request.is_error());
    EXPECT(spin_until([&] { return portal.unanswered_start != nullptr; }));

    provider->cancel_current_position_request(request.value());
    EXPECT(spin_until([&] { return portal.sessions_closed == 1; }));
    EXPECT_EQ(portal.requests_closed, 0u);
    EXPECT_EQ(prompt_changes, (Vector { true }));

    portal.reply_to_start();
    EXPECT(spin_until([&] { return prompt_changes.size() == 2; }));
    EXPECT_EQ(portal.requests_closed, 1u);
    EXPECT_EQ(prompt_changes, (Vector { true, false }));
}

TEST_CASE(a_location_dialog_that_the_portal_fails_to_close_asks_the_user_until_the_response)
{
    if (!start_a_session_bus())
        return;
    Core::EventLoop loop;
    for (auto const* close_error : { DBUS_ERROR_TIMEOUT, DBUS_ERROR_UNKNOWN_METHOD }) {
        StandInPortal portal;
        portal.answers_start = false;
        portal.close_error = close_error;
        portal.still_has_the_request = true;
        Vector<bool> prompt_changes;
        auto provider = MUST(WebView::GeolocationProviderPortal::create());

        provider->on_system_prompt_change = [&](bool is_asking_user) { prompt_changes.append(is_asking_user); };
        auto request = provider->request_current_position([](auto) { FAIL("unexpected position"); }, [](auto) { FAIL("unexpected error"); });
        EXPECT(!request.is_error());
        EXPECT(spin_until([&] { return !portal.start_request_handle.is_empty(); }));
        provider->cancel_current_position_request(request.value());
        EXPECT(spin_until([&] { return portal.requests_closed == 1; }));
        EXPECT(!spin_until([&] { return prompt_changes.size() > 1; }, AK::Duration::from_milliseconds(200)));

        portal.send_response(portal.start_request_handle, 1);
        EXPECT(spin_until([&] { return prompt_changes.size() == 2; }));
        EXPECT_EQ(prompt_changes, (Vector { true, false }));
    }
}

TEST_CASE(a_location_request_that_the_portal_no_longer_knows_asks_nobody)
{
    if (!start_a_session_bus())
        return;
    Core::EventLoop loop;
    StandInPortal portal;
    portal.answers_start = false;
    portal.close_error = DBUS_ERROR_UNKNOWN_METHOD;
    Vector<bool> prompt_changes;
    auto provider = MUST(WebView::GeolocationProviderPortal::create());

    provider->on_system_prompt_change = [&](bool is_asking_user) { prompt_changes.append(is_asking_user); };
    auto request = provider->request_current_position([](auto) { FAIL("unexpected position"); }, [](auto) { FAIL("unexpected error"); });
    EXPECT(!request.is_error());
    EXPECT(spin_until([&] { return !portal.start_request_handle.is_empty(); }));
    provider->cancel_current_position_request(request.value());
    EXPECT(spin_until([&] { return prompt_changes.size() == 2; }));
    EXPECT_EQ(prompt_changes, (Vector { true, false }));
}

TEST_CASE(a_request_given_up_before_the_portal_replies_asks_nobody_once_it_responds)
{
    if (!start_a_session_bus())
        return;
    Core::EventLoop loop;
    StandInPortal portal;
    portal.replies_to_start = false;
    Vector<bool> prompt_changes;
    auto provider = MUST(WebView::GeolocationProviderPortal::create());

    provider->on_system_prompt_change = [&](bool is_asking_user) { prompt_changes.append(is_asking_user); };
    auto request = provider->request_current_position([](auto) { FAIL("unexpected position"); }, [](auto) { FAIL("unexpected error"); });
    EXPECT(!request.is_error());
    EXPECT(spin_until([&] { return portal.unanswered_start != nullptr; }));
    provider->cancel_current_position_request(request.value());

    portal.send_response(portal.start_request_handle, 0);
    EXPECT(spin_until([&] { return prompt_changes.size() == 2; }));
    portal.reply_to_start();
    EXPECT(spin_until([&] { return portal.requests_closed == 1; }));
    EXPECT_EQ(prompt_changes, (Vector { true, false }));
}

TEST_CASE(a_start_that_the_portal_refuses_after_the_request_is_given_up_asks_nobody)
{
    if (!start_a_session_bus())
        return;
    Core::EventLoop loop;
    StandInPortal portal;
    portal.replies_to_start = false;
    Vector<bool> prompt_changes;
    auto provider = MUST(WebView::GeolocationProviderPortal::create());
    provider->on_system_prompt_change = [&](bool is_asking_user) { prompt_changes.append(is_asking_user); };
    auto request = provider->request_current_position([](auto) { FAIL("unexpected position"); }, [](auto) { FAIL("unexpected error"); });
    EXPECT(!request.is_error());
    EXPECT(spin_until([&] { return portal.unanswered_start != nullptr; }));
    provider->cancel_current_position_request(request.value());
    EXPECT(spin_until([&] { return portal.sessions_closed == 1; }));
    EXPECT_EQ(prompt_changes, (Vector { true }));

    portal.refuse_start();
    EXPECT(spin_until([&] { return prompt_changes.size() == 2; }));
    EXPECT_EQ(prompt_changes, (Vector { true, false }));
    EXPECT_EQ(portal.requests_closed, 0u);
}

TEST_CASE(a_session_that_the_portal_ends_while_it_asks_the_user_still_asks_until_its_request_is_closed)
{
    if (!start_a_session_bus())
        return;
    Core::EventLoop loop;
    StandInPortal portal;
    portal.answers_start = false;
    portal.replies_to_close = false;
    Vector<bool> prompt_changes;
    auto provider = MUST(WebView::GeolocationProviderPortal::create());
    provider->on_system_prompt_change = [&](bool is_asking_user) { prompt_changes.append(is_asking_user); };
    Optional<Core::GeolocationError> error;
    EXPECT(!provider->request_current_position([](auto) { FAIL("unexpected position"); }, [&](auto failure) { error = failure; }).is_error());
    EXPECT(spin_until([&] { return !portal.start_request_handle.is_empty(); }));

    portal.close_session_from_the_portal();
    EXPECT(spin_until([&] { return error.has_value() && portal.unanswered_close != nullptr; }));
    EXPECT_EQ(prompt_changes, (Vector { true }));

    portal.reply_to_close();
    EXPECT(spin_until([&] { return prompt_changes.size() == 2; }));
    EXPECT_EQ(prompt_changes, (Vector { true, false }));
}

TEST_CASE(an_answer_to_a_later_request_says_nothing_about_one_that_was_given_up)
{
    if (!start_a_session_bus())
        return;
    Core::EventLoop loop;
    StandInPortal portal;
    portal.replies_to_start = false;
    portal.replies_to_close = false;
    Vector<bool> prompt_changes;
    auto provider = MUST(WebView::GeolocationProviderPortal::create());
    provider->on_system_prompt_change = [&](bool is_asking_user) { prompt_changes.append(is_asking_user); };
    auto given_up = provider->request_current_position([](auto) { FAIL("unexpected position"); }, [](auto) { FAIL("unexpected error"); });
    EXPECT(!given_up.is_error());
    EXPECT(spin_until([&] { return portal.unanswered_start != nullptr; }));
    auto given_up_request_handle = portal.start_request_handle;
    provider->cancel_current_position_request(given_up.value());

    portal.replies_to_start = true;
    Optional<Core::GeolocationCoordinates> coordinates;
    EXPECT(!provider->request_current_position([&](auto position) { coordinates = position; }, [](auto) { FAIL("unexpected error"); }).is_error());
    EXPECT(spin_until([&] { return coordinates.has_value(); }));
    EXPECT_EQ(prompt_changes, (Vector { true }));

    portal.start_request_handle = given_up_request_handle;
    portal.reply_to_start();
    EXPECT(spin_until([&] { return portal.unanswered_close != nullptr; }));
    EXPECT_EQ(portal.requests_closed, 1u);
    EXPECT_EQ(prompt_changes, (Vector { true }));

    portal.reply_to_close();
    EXPECT(spin_until([&] { return prompt_changes.size() == 2; }));
    EXPECT_EQ(prompt_changes, (Vector { true, false }));
}

TEST_CASE(a_portal_that_goes_away_takes_the_requests_being_closed_with_it)
{
    if (!start_a_session_bus())
        return;
    Core::EventLoop loop;
    Optional<StandInPortal> portal;
    portal.emplace();
    portal->replies_to_start = false;
    Vector<bool> prompt_changes;
    auto provider = MUST(WebView::GeolocationProviderPortal::create());
    provider->on_system_prompt_change = [&](bool is_asking_user) { prompt_changes.append(is_asking_user); };
    auto request = provider->request_current_position([](auto) { FAIL("unexpected position"); }, [](auto) { FAIL("unexpected error"); });
    EXPECT(!request.is_error());
    EXPECT(spin_until([&] { return portal->unanswered_start != nullptr; }));
    provider->cancel_current_position_request(request.value());
    EXPECT(spin_until([&] { return portal->sessions_closed == 1; }));
    EXPECT_EQ(prompt_changes, (Vector { true }));

    portal.clear();
    EXPECT(spin_until([&] { return prompt_changes.size() == 2; }));
    EXPECT_EQ(prompt_changes, (Vector { true, false }));
}

static Optional<bool> open_through_the_portal(StringView url, Optional<String> activation_token = {})
{
    Optional<bool> taken;
    WebView::open_uri_through_portal(URL::Parser::basic_parse(url).release_value(), activation_token, [&](bool result) { taken = result; });
    if (!spin_until([&] { return taken.has_value(); }))
        return {};
    // Lets the request close its connection before the test's event loop goes away.
    Core::EventLoop::current().pump(Core::EventLoop::WaitMode::PollForEvents);
    return taken;
}

TEST_CASE(an_external_url_goes_to_the_open_uri_portal_with_the_activation_token)
{
    if (!start_a_session_bus())
        return;
    Core::EventLoop loop;
    StandInPortal portal;

    EXPECT_EQ(open_through_the_portal("magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567"sv, "activation-token"_string), true);
    EXPECT_EQ(portal.opened_uris.size(), 1u);
    EXPECT_EQ(portal.opened_uris[0], "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567"sv);
    EXPECT_EQ(portal.activation_tokens[0], "activation-token"sv);

    EXPECT_EQ(open_through_the_portal("mailto:someone@example.com"sv), true);
    EXPECT_EQ(portal.opened_uris.size(), 2u);
    EXPECT(portal.activation_tokens[1].is_empty());
}

TEST_CASE(a_user_who_dismisses_the_desktops_choice_of_application_has_answered)
{
    if (!start_a_session_bus())
        return;
    Core::EventLoop loop;
    StandInPortal portal;
    portal.open_uri_response = 1;

    EXPECT_EQ(open_through_the_portal("mailto:someone@example.com"sv), true);
}

TEST_CASE(a_choice_of_application_that_nobody_makes_is_closed)
{
    if (!start_a_session_bus())
        return;
    Core::EventLoop loop;
    StandInPortal portal;
    portal.answers_open_uri = false;

    Optional<bool> taken;
    WebView::open_uri_through_portal(URL::Parser::basic_parse("mailto:someone@example.com"sv).release_value(), {}, [&](bool result) { taken = result; }, AK::Duration::from_milliseconds(300));
    EXPECT(spin_until([&] { return !portal.open_uri_request_handle.is_empty(); }));
    EXPECT(!taken.has_value());
    EXPECT(spin_until([&] { return taken.has_value() && portal.open_uri_requests_closed == 1; }));
    EXPECT_EQ(taken, true);
}

TEST_CASE(a_choice_of_application_stays_open_until_the_portal_has_closed_it)
{
    if (!start_a_session_bus())
        return;
    Core::EventLoop loop;
    for (auto const* close_error : { static_cast<char const*>(nullptr), DBUS_ERROR_TIMEOUT, DBUS_ERROR_UNKNOWN_METHOD }) {
        StandInPortal portal;
        portal.answers_open_uri = false;
        portal.replies_to_close = close_error != nullptr;
        portal.close_error = close_error;
        portal.still_has_the_request = true;

        Optional<bool> taken;
        WebView::open_uri_through_portal(URL::Parser::basic_parse("mailto:someone@example.com"sv).release_value(), {}, [&](bool result) { taken = result; }, AK::Duration::from_milliseconds(300));
        EXPECT(spin_until([&] { return portal.open_uri_requests_closed == 1; }));
        EXPECT(!spin_until([&] { return taken.has_value(); }, AK::Duration::from_milliseconds(200)));

        portal.send_response(portal.open_uri_request_handle, 0);
        EXPECT(spin_until([&] { return taken.has_value(); }));
        EXPECT_EQ(taken, true);
        Core::EventLoop::current().pump(Core::EventLoop::WaitMode::PollForEvents);
    }
}

TEST_CASE(a_choice_of_application_that_the_portal_no_longer_knows_is_over)
{
    if (!start_a_session_bus())
        return;
    Core::EventLoop loop;
    StandInPortal portal;
    portal.answers_open_uri = false;
    portal.close_error = DBUS_ERROR_UNKNOWN_METHOD;

    Optional<bool> taken;
    WebView::open_uri_through_portal(URL::Parser::basic_parse("mailto:someone@example.com"sv).release_value(), {}, [&](bool result) { taken = result; }, AK::Duration::from_milliseconds(300));
    EXPECT(spin_until([&] { return taken.has_value(); }));
    EXPECT_EQ(taken, true);
    Core::EventLoop::current().pump(Core::EventLoop::WaitMode::PollForEvents);
}

TEST_CASE(an_external_url_the_desktop_cant_open_is_not_taken)
{
    if (!start_a_session_bus())
        return;
    Core::EventLoop loop;
    StandInPortal portal;
    portal.open_uri_response = 2;

    EXPECT_EQ(open_through_the_portal("magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567"sv), false);
}

TEST_CASE(a_portal_that_names_the_request_itself_still_answers_it)
{
    if (!start_a_session_bus())
        return;
    Core::EventLoop loop;
    StandInPortal portal;
    portal.knows_handle_tokens = false;
    portal.open_uri_response = 2;

    EXPECT_EQ(open_through_the_portal("magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567"sv), false);
}

TEST_CASE(a_portal_without_the_open_uri_interface_takes_no_url)
{
    if (!start_a_session_bus())
        return;
    Core::EventLoop loop;
    StandInPortal portal;
    portal.has_open_uri_interface = false;

    EXPECT_EQ(open_through_the_portal("mailto:someone@example.com"sv), false);
}

TEST_CASE(a_response_from_anyone_but_the_portal_is_ignored)
{
    if (!start_a_session_bus())
        return;
    Core::EventLoop loop;
    StandInPortal portal;
    portal.answers_open_uri = false;

    Optional<bool> taken;
    WebView::open_uri_through_portal(URL::Parser::basic_parse("mailto:someone@example.com"sv).release_value(), {}, [&](bool result) { taken = result; });
    EXPECT(spin_until([&] { return !portal.open_uri_request_handle.is_empty(); }));

    auto* other_connection = dbus_bus_get_private(DBUS_BUS_SESSION, nullptr);
    VERIFY(other_connection);
    portal.send_response(portal.open_uri_request_handle, 0, other_connection);
    wait_until_the_bus_has_passed_on(other_connection);
    portal.send_response(portal.open_uri_request_handle, 2);
    EXPECT(spin_until([&] { return taken.has_value(); }));
    EXPECT_EQ(*taken, false);
    Core::EventLoop::current().pump(Core::EventLoop::WaitMode::PollForEvents);
    dbus_connection_close(other_connection);
    dbus_connection_unref(other_connection);
}

TEST_CASE(a_portal_that_goes_away_before_it_answers_takes_no_url)
{
    if (!start_a_session_bus())
        return;
    Core::EventLoop loop;
    Optional<StandInPortal> portal;
    portal.emplace();
    portal->answers_open_uri = false;

    Optional<bool> taken;
    WebView::open_uri_through_portal(URL::Parser::basic_parse("mailto:someone@example.com"sv).release_value(), {}, [&](bool result) { taken = result; });
    EXPECT(spin_until([&] { return !portal->open_uri_request_handle.is_empty(); }));

    portal.clear();
    EXPECT(spin_until([&] { return taken.has_value(); }));
    EXPECT_EQ(taken.value_or(true), false);
    Core::EventLoop::current().pump(Core::EventLoop::WaitMode::PollForEvents);
}

// A keyring that is locked. It answers on a thread of its own, since the browser's calls to a keyring block.
struct StandInKeyring {
    static constexpr auto collection_path = "/org/freedesktop/secrets/collection/login";
    static constexpr auto session_path = "/org/freedesktop/secrets/session/1";
    static constexpr auto prompt_path = "/org/freedesktop/secrets/prompt/1";

    DBusConnection* connection { nullptr };
    RefPtr<Threading::Thread> thread;
    Atomic<bool> is_over { false };
    Atomic<size_t> prompts_shown { 0 };

    StandInKeyring()
    {
        connection = dbus_bus_get_private(DBUS_BUS_SESSION, nullptr);
        VERIFY(connection);
        dbus_connection_set_exit_on_disconnect(connection, FALSE);
        dbus_connection_add_filter(
            connection, [](DBusConnection*, DBusMessage* message, void* data) {
                return static_cast<StandInKeyring*>(data)->handle(*message);
            },
            this, nullptr);
        dbus_bus_request_name(connection, "org.freedesktop.secrets", DBUS_NAME_FLAG_REPLACE_EXISTING, nullptr);
        thread = Threading::Thread::construct("Stand-in keyring"sv, [this] -> intptr_t {
            while (!is_over)
                dbus_connection_read_write_dispatch(connection, 20);
            return 0;
        });
        thread->start();
    }

    ~StandInKeyring()
    {
        is_over = true;
        (void)thread->join();
        dbus_connection_close(connection);
        dbus_connection_unref(connection);
    }

    void dismiss_prompt()
    {
        auto* signal = dbus_message_new_signal(prompt_path, "org.freedesktop.Secret.Prompt", "Completed");
        DBusMessageIter arguments;
        dbus_message_iter_init_append(signal, &arguments);
        dbus_bool_t was_dismissed = TRUE;
        dbus_message_iter_append_basic(&arguments, DBUS_TYPE_BOOLEAN, &was_dismissed);
        append_empty_string_variant(arguments);
        dbus_connection_send(connection, signal, nullptr);
        dbus_message_unref(signal);
    }

private:
    static void append_empty_string_variant(DBusMessageIter& arguments)
    {
        DBusMessageIter variant;
        char const* empty = "";
        dbus_message_iter_open_container(&arguments, DBUS_TYPE_VARIANT, DBUS_TYPE_STRING_AS_STRING, &variant);
        dbus_message_iter_append_basic(&variant, DBUS_TYPE_STRING, &empty);
        dbus_message_iter_close_container(&arguments, &variant);
    }

    DBusHandlerResult handle(DBusMessage& message)
    {
        if (dbus_message_get_type(&message) != DBUS_MESSAGE_TYPE_METHOD_CALL)
            return DBUS_HANDLER_RESULT_NOT_YET_HANDLED;

        auto* reply = dbus_message_new_method_return(&message);
        DBusMessageIter arguments;
        dbus_message_iter_init_append(reply, &arguments);
        if (dbus_message_has_member(&message, "ReadAlias")) {
            dbus_message_iter_append_basic(&arguments, DBUS_TYPE_OBJECT_PATH, &collection_path);
        } else if (dbus_message_has_member(&message, "OpenSession")) {
            append_empty_string_variant(arguments);
            dbus_message_iter_append_basic(&arguments, DBUS_TYPE_OBJECT_PATH, &session_path);
        } else if (dbus_message_has_member(&message, "Unlock")) {
            DBusMessageIter unlocked;
            dbus_message_iter_open_container(&arguments, DBUS_TYPE_ARRAY, DBUS_TYPE_OBJECT_PATH_AS_STRING, &unlocked);
            dbus_message_iter_close_container(&arguments, &unlocked);
            dbus_message_iter_append_basic(&arguments, DBUS_TYPE_OBJECT_PATH, &prompt_path);
        } else if (dbus_message_has_member(&message, "Prompt")) {
            ++prompts_shown;
        }
        dbus_connection_send(connection, reply, nullptr);
        dbus_message_unref(reply);
        return DBUS_HANDLER_RESULT_HANDLED;
    }
};

class SystemPromptCountingApplication : public Test::HeadlessApplication {
    WEB_VIEW_APPLICATION(SystemPromptCountingApplication)

public:
    explicit SystemPromptCountingApplication(Optional<ByteString> ladybird_binary_path)
        : Test::HeadlessApplication(move(ladybird_binary_path))
    {
    }

    virtual void did_open_system_prompt() override { ++open_system_prompts; }
    virtual void did_close_system_prompt() override { --open_system_prompts; }

    size_t open_system_prompts { 0 };
};

TEST_CASE(the_prompt_of_the_keyring_is_open_until_it_is_gone)
{
    if (!start_a_session_bus())
        return;
    Test::HeadlessTestEnvironment environment { "TestKeyringPrompt"sv };
    auto application = TRY_OR_FAIL(environment.create_application<SystemPromptCountingApplication>());
    Optional<StandInKeyring> keyring;
    keyring.emplace();
    auto backend = WebView::PlatformAuthenticatorBackend::create();
    backend->set_storage_time_limit_for_testing(AK::Duration::from_milliseconds(300));

    size_t answers = 0;
    auto open_storage = [&] {
        backend->open_storage(WebView::PlatformAuthenticatorBackend::StorageOpener::User, [&] { ++answers; });
    };
    open_storage();
    EXPECT_EQ(application->open_system_prompts, 1u);
    EXPECT(spin_until([&] { return answers == 1 && keyring->prompts_shown == 1; }));
    EXPECT_EQ(application->open_system_prompts, 1u);

    // A prompt that is still open is the one that the next request waits for.
    open_storage();
    EXPECT(spin_until([&] { return answers == 2; }));
    EXPECT_EQ(keyring->prompts_shown.load(), 1u);
    EXPECT_EQ(application->open_system_prompts, 1u);

    keyring->dismiss_prompt();
    EXPECT(spin_until([&] { return application->open_system_prompts == 0; }));

    // The prompt goes with the keyring.
    open_storage();
    EXPECT(spin_until([&] { return keyring->prompts_shown == 2; }));
    EXPECT_EQ(application->open_system_prompts, 1u);
    keyring.clear();
    EXPECT(spin_until([&] { return application->open_system_prompts == 0; }));
    EXPECT(spin_until([&] { return answers == 3; }));
}
