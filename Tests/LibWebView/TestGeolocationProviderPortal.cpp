/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ByteString.h>
#include <AK/NumericLimits.h>
#include <AK/Vector.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Timer.h>
#include <LibTest/TestCase.h>
#include <LibWebView/DBusEventLoopConnection.h>
#include <LibWebView/GeolocationProviderPortal.h>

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

// A bus with no more to it than the tests need, so that it starts the same wherever they run.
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
        char configuration_path[] = "/tmp/geolocation-portal-bus-XXXXXX";
        auto configuration_fd = mkstemp(configuration_path);
        if (configuration_fd < 0)
            return false;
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
        unlink(configuration_path);
        if (!got_address)
            return false;
        address[strcspn(address, "\n")] = '\0';
        setenv("DBUS_SESSION_BUS_ADDRESS", address, 1);
        return true;
    }();
    if (!s_started)
        warnln("No dbus-daemon could be started, so the location portal can't be stood in for: skipping the test.");
    return s_started;
}

struct StandInPortal {
    DBusConnection* connection { nullptr };
    RefPtr<WebView::DBusEventLoopConnection> event_loop_connection;

    bool has_location_interface { true };
    u32 start_response { 0 };
    Vector<double> latitudes { 35.6812 };
    ByteString session_handle;
    size_t sessions_created { 0 };
    size_t sessions_closed { 0 };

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
        dbus_bus_release_name(connection, "org.freedesktop.portal.Desktop", nullptr);
        event_loop_connection->close();
    }

    static ByteString token_from_options(DBusMessage& message, char const* key)
    {
        DBusMessageIter arguments;
        dbus_message_iter_init(&message, &arguments);
        while (dbus_message_iter_get_arg_type(&arguments) != DBUS_TYPE_ARRAY)
            dbus_message_iter_next(&arguments);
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

    void send_response(ByteString const& request_handle)
    {
        auto* signal = dbus_message_new_signal(request_handle.characters(), "org.freedesktop.portal.Request", "Response");
        DBusMessageIter arguments;
        DBusMessageIter results;
        dbus_message_iter_init_append(signal, &arguments);
        dbus_message_iter_append_basic(&arguments, DBUS_TYPE_UINT32, &start_response);
        dbus_message_iter_open_container(&arguments, DBUS_TYPE_ARRAY, "{sv}", &results);
        dbus_message_iter_close_container(&arguments, &results);
        dbus_connection_send(connection, signal, nullptr);
        dbus_message_unref(signal);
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

    void send_location(double latitude)
    {
        auto* signal = dbus_message_new_signal("/org/freedesktop/portal/desktop", "org.freedesktop.portal.Location", "LocationUpdated");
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
            ++sessions_created;
            session_handle = ByteString::formatted("/org/freedesktop/portal/desktop/session/{}/{}", sender_element(message), token_from_options(message, "session_handle_token"));
            reply_with_path(message, session_handle);
            return DBUS_HANDLER_RESULT_HANDLED;
        }
        if (dbus_message_is_method_call(&message, "org.freedesktop.portal.Location", "Start")) {
            auto request_handle = ByteString::formatted("/org/freedesktop/portal/desktop/request/{}/{}", sender_element(message), token_from_options(message, "handle_token"));
            reply_with_path(message, request_handle);
            send_response(request_handle);
            if (start_response == 0) {
                for (auto latitude : latitudes)
                    send_location(latitude);
            }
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

static bool spin_until(Function<bool()> condition)
{
    bool timed_out = false;
    auto timer = Core::Timer::create_single_shot(AK::Duration::from_seconds(5), [&] { timed_out = true; });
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

    // A watcher that joins a running session starts from its last position.
    Optional<double> second_latitude;
    auto second = provider->start_watching_position([&](auto position) { second_latitude = position.latitude; }, [](auto) { FAIL("unexpected error"); });
    EXPECT(!second.is_error());
    EXPECT(spin_until([&] { return second_latitude.has_value(); }));
    EXPECT_EQ(*second_latitude, 35.6813);
    EXPECT_EQ(portal.sessions_created, 1u);

    provider->stop_watching_position(first.value());
    provider->stop_watching_position(second.value());
    EXPECT(spin_until([&] { return portal.sessions_closed == 1; }));
}
