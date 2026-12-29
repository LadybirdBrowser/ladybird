/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NumericLimits.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Timer.h>
#include <LibWebView/DBusEventLoopConnection.h>
#include <LibWebView/DesktopPortal.h>
#include <LibWebView/GeolocationProviderPortal.h>

#include <dbus/dbus.h>
#include <math.h>

namespace WebView {

static constexpr auto portal_bus_name = "org.freedesktop.portal.Desktop";
static constexpr auto portal_object_path = "/org/freedesktop/portal/desktop";
static constexpr auto location_interface = "org.freedesktop.portal.Location";
static constexpr auto request_interface = "org.freedesktop.portal.Request";
static constexpr auto session_interface = "org.freedesktop.portal.Session";

static constexpr u32 response_success = 0;
static constexpr u32 response_cancelled_by_user = 1;

bool GeolocationProviderPortal::should_be_used()
{
    return is_in_an_app_sandbox();
}

void GeolocationProviderPortal::install()
{
    Core::GeolocationProvider::set_provider_functions(
        []() -> ErrorOr<NonnullOwnPtr<Core::GeolocationProvider>> { return TRY(create()); },
        [] { return true; });
}

ErrorOr<NonnullOwnPtr<GeolocationProviderPortal>> GeolocationProviderPortal::create()
{
    return adopt_nonnull_own_or_enomem(new (nothrow) GeolocationProviderPortal());
}

GeolocationProviderPortal::~GeolocationProviderPortal()
{
    for (auto& watcher : m_watchers)
        watcher.value->awaits_last_position = false;
    close_session();
    m_start_requests_being_closed.clear();
    report_system_prompt();
    // The event loop can still hold the connection, and none of its replies may come to this object after now.
    if (m_event_loop_connection)
        m_event_loop_connection->close();
}

static Core::GeolocationError position_unavailable(StringView message)
{
    return { Core::GeolocationError::Type::PositionUnavailable, MUST(String::from_utf8(message)) };
}

// The bus is reached only once a page wants a position, so that a provider made just to ask whether there is one
// starts nothing.
bool GeolocationProviderPortal::connect()
{
    if (m_connection)
        return true;

    DBusError error;
    dbus_error_init(&error);
    m_connection = dbus_bus_get_private(DBUS_BUS_SESSION, &error);
    if (!m_connection) {
        dbgln("Geolocation: No session bus to reach the location portal over: {}", error.message ? error.message : "unknown error");
        dbus_error_free(&error);
        return false;
    }
    m_event_loop_connection = DBusEventLoopConnection::adopt(m_connection);

    dbus_connection_add_filter(
        m_connection, [](DBusConnection*, DBusMessage* message, void* data) -> DBusHandlerResult {
            static_cast<GeolocationProviderPortal*>(data)->did_receive_signal(*message);
            return DBUS_HANDLER_RESULT_NOT_YET_HANDLED;
        },
        this, nullptr);
    auto request_match = ByteString::formatted("type='signal',sender='{}',interface='{}',member='Response'", portal_bus_name, request_interface);
    auto location_match = ByteString::formatted("type='signal',sender='{}',interface='{}',member='LocationUpdated'", portal_bus_name, location_interface);
    auto session_match = ByteString::formatted("type='signal',sender='{}',interface='{}',member='Closed'", portal_bus_name, session_interface);
    auto owner_match = portal_owner_match_rule();
    dbus_bus_add_match(m_connection, request_match.characters(), nullptr);
    dbus_bus_add_match(m_connection, location_match.characters(), nullptr);
    dbus_bus_add_match(m_connection, session_match.characters(), nullptr);
    dbus_bus_add_match(m_connection, owner_match.characters(), nullptr);
    return true;
}

void GeolocationProviderPortal::drop_connection()
{
    if (!m_event_loop_connection)
        return;
    // This can run from the connection's own filter, which can't close it.
    Core::deferred_invoke([connection = m_event_loop_connection.release_nonnull()] {
        connection->close();
    });
    m_connection = nullptr;
    m_portal_unique_name = {};
    m_start_requests_being_closed.clear();
    report_system_prompt();
}

static void append_string_option(DBusMessageIter& options, char const* key, ByteString const& value)
{
    DBusMessageIter entry;
    DBusMessageIter variant;
    auto const* characters = value.characters();
    dbus_message_iter_open_container(&options, DBUS_TYPE_DICT_ENTRY, nullptr, &entry);
    dbus_message_iter_append_basic(&entry, DBUS_TYPE_STRING, &key);
    dbus_message_iter_open_container(&entry, DBUS_TYPE_VARIANT, DBUS_TYPE_STRING_AS_STRING, &variant);
    dbus_message_iter_append_basic(&variant, DBUS_TYPE_STRING, &characters);
    dbus_message_iter_close_container(&entry, &variant);
    dbus_message_iter_close_container(&options, &entry);
}

static Optional<ByteString> object_path_from_reply(DBusMessage& reply)
{
    if (dbus_message_get_type(&reply) != DBUS_MESSAGE_TYPE_METHOD_RETURN)
        return {};
    char const* path = nullptr;
    if (!dbus_message_get_args(&reply, nullptr, DBUS_TYPE_OBJECT_PATH, &path, DBUS_TYPE_INVALID))
        return {};
    return ByteString { path };
}

void GeolocationProviderPortal::set_may_be_asking_user(bool may_be_asking_user)
{
    m_may_be_asking_user = may_be_asking_user;
    report_system_prompt();
}

void GeolocationProviderPortal::report_system_prompt()
{
    auto may_be_open = m_may_be_asking_user || !m_start_requests_being_closed.is_empty();
    if (exchange(m_has_reported_system_prompt, may_be_open) != may_be_open && on_system_prompt_change)
        on_system_prompt_change(may_be_open);
}

void GeolocationProviderPortal::close_start_request(ByteString const& request_handle, bool may_be_asking_user)
{
    if (may_be_asking_user)
        m_start_requests_being_closed.set(request_handle);
    close_portal_request(*m_event_loop_connection, request_handle, [this, request_handle] {
        m_start_requests_being_closed.remove(request_handle);
        report_system_prompt();
    });
    report_system_prompt();
}

bool GeolocationProviderPortal::start_session()
{
    VERIFY(m_session_state == SessionState::Closed);
    m_session_state = SessionState::Starting;

    auto* message = dbus_message_new_method_call(portal_bus_name, portal_object_path, location_interface, "CreateSession");
    DBusMessageIter arguments;
    DBusMessageIter options;
    dbus_message_iter_init_append(message, &arguments);
    dbus_message_iter_open_container(&arguments, DBUS_TYPE_ARRAY, "{sv}", &options);
    append_string_option(options, "session_handle_token", ByteString::formatted("ladybird{}", m_next_token++));
    dbus_message_iter_close_container(&arguments, &options);

    auto was_sent = m_event_loop_connection->send_with_reply(message, [this, session_generation = m_session_generation](DBusMessage& reply) {
        did_create_session(session_generation, reply);
    });
    dbus_message_unref(message);
    if (!was_sent)
        m_session_state = SessionState::Closed;
    return was_sent;
}

void GeolocationProviderPortal::did_create_session(u64 session_generation, DBusMessage& reply)
{
    auto session_handle = object_path_from_reply(reply);

    if (session_generation != m_session_generation) {
        if (session_handle.has_value()) {
            auto* message = dbus_message_new_method_call(portal_bus_name, session_handle->characters(), session_interface, "Close");
            dbus_connection_send(m_connection, message, nullptr);
            dbus_message_unref(message);
        }
        return;
    }

    if (dbus_message_is_error(&reply, "org.freedesktop.portal.Error.NotAllowed")) {
        fail({ Core::GeolocationError::Type::PermissionDenied, "Location access is turned off on this desktop"_string });
        return;
    }
    if (!session_handle.has_value()) {
        fail(position_unavailable("The location portal couldn't make a session"sv));
        return;
    }
    m_session_handle = session_handle.release_value();
    if (auto const* sender = dbus_message_get_sender(&reply))
        m_portal_unique_name = sender;

    if (m_session_is_retry && put_off_retry_that_may_ask_user())
        return;

    // The portal names the request by the sender and the handle token, and its Response can come before the reply to
    // Start, so the name is worked out before Start is called.
    auto request_token = ByteString::formatted("ladybird{}", m_next_token++);
    auto sender = ByteString { dbus_bus_get_unique_name(m_connection) }.substring(1).replace("."sv, "_"sv);
    m_start_request_handle = ByteString::formatted("{}/request/{}/{}", portal_object_path, sender, request_token);

    auto* message = dbus_message_new_method_call(portal_bus_name, portal_object_path, location_interface, "Start");
    auto const* session_handle_characters = m_session_handle.characters();
    char const* parent_window = "";
    dbus_message_append_args(message, DBUS_TYPE_OBJECT_PATH, &session_handle_characters, DBUS_TYPE_STRING, &parent_window, DBUS_TYPE_INVALID);
    DBusMessageIter arguments;
    DBusMessageIter options;
    dbus_message_iter_init_append(message, &arguments);
    dbus_message_iter_open_container(&arguments, DBUS_TYPE_ARRAY, "{sv}", &options);
    append_string_option(options, "handle_token", request_token);
    dbus_message_iter_close_container(&arguments, &options);

    if (!m_has_answer_of_user)
        set_may_be_asking_user(true);
    m_start_has_reply = false;
    // A portal that takes long can still show its dialog, and only its reply says which request to close.
    auto was_sent = m_event_loop_connection->send_with_reply(message, [this, session_generation = m_session_generation, predicted_request_handle = m_start_request_handle](DBusMessage& reply) { did_start_session(session_generation, predicted_request_handle, reply); }, DBusEventLoopConnection::ReplyTimeLimit::None);
    dbus_message_unref(message);
    if (!was_sent) {
        m_start_request_handle = {};
        fail(position_unavailable("The location portal couldn't be reached"sv));
    }
}

void GeolocationProviderPortal::did_start_session(u64 session_generation, ByteString const& predicted_request_handle, DBusMessage& reply)
{
    if (session_generation != m_session_generation) {
        // A request that outlived its session leaves any dialog it shows open until it's closed, and closing the
        // session left that to this reply.
        auto may_be_asking_user = m_start_requests_being_closed.remove(predicted_request_handle);
        if (auto request_handle = object_path_from_reply(reply); request_handle.has_value() && m_connection)
            close_start_request(*request_handle, may_be_asking_user);
        report_system_prompt();
        return;
    }

    m_start_has_reply = true;
    if (dbus_message_is_error(&reply, "org.freedesktop.portal.Error.NotAllowed")) {
        m_start_request_handle = {};
        fail({ Core::GeolocationError::Type::PermissionDenied, "Location access is turned off on this desktop"_string });
        return;
    }
    auto request_handle = object_path_from_reply(reply);
    if (!request_handle.has_value()) {
        m_start_request_handle = {};
        fail(position_unavailable("The location portal couldn't start a session"sv));
        return;
    }
    // A portal older than handle tokens makes up its own name for the request.
    m_start_request_handle = request_handle.release_value();
}

void GeolocationProviderPortal::did_receive_signal(DBusMessage& message)
{
    if (dbus_message_get_type(&message) != DBUS_MESSAGE_TYPE_SIGNAL)
        return;
    if (dbus_message_is_signal(&message, DBUS_INTERFACE_LOCAL, "Disconnected")) {
        m_session_handle = {};
        m_start_request_handle = {};
        m_has_answer_of_user = false;
        drop_connection();
        fail(position_unavailable("The session bus went away"sv));
        return;
    }
    if (auto change = portal_owner_change(message); change.has_value()) {
        did_change_portal_owner(*change);
        return;
    }

    // A signal sent straight to this connection skips the match rules, so it says nothing until it's seen to come
    // from the portal.
    auto const* sender = dbus_message_get_sender(&message);
    if (m_portal_unique_name.is_empty() || !sender || m_portal_unique_name != sender)
        return;

    auto const* path = dbus_message_get_path(&message);
    if (dbus_message_is_signal(&message, request_interface, "Response")) {
        if (!path)
            return;
        if (m_session_state == SessionState::Starting && m_start_request_handle == path)
            did_respond_to_start(message);
        else if (m_start_requests_being_closed.remove(path))
            did_respond_to_closing_start(message);
        return;
    }
    if (dbus_message_is_signal(&message, session_interface, "Closed")) {
        if (path && !m_session_handle.is_empty() && m_session_handle == path)
            did_close_session_from_portal();
        return;
    }
    if (dbus_message_is_signal(&message, location_interface, "LocationUpdated"))
        did_update_location(message);
}

void GeolocationProviderPortal::did_close_session_from_portal()
{
    m_session_handle = {};
    // A session that never gave a position is only started again after a delay, so a portal that ends every session
    // doesn't get asked again and again.
    auto had_a_position = m_last_coordinates.has_value();
    fail(position_unavailable("The location portal ended the session"sv));
    if (had_a_position)
        restart_session_for_watchers();
}

void GeolocationProviderPortal::did_change_portal_owner(PortalOwnerChange const& change)
{
    if (!m_portal_unique_name.is_empty() && m_portal_unique_name == change.old_owner) {
        m_session_handle = {};
        m_start_request_handle = {};
        m_portal_unique_name = {};
        m_has_answer_of_user = false;
        m_start_requests_being_closed.clear();
        report_system_prompt();
        fail(position_unavailable("The location portal went away"sv));
    }
    if (!change.new_owner.is_empty())
        restart_session_for_watchers();
}

void GeolocationProviderPortal::restart_session_for_watchers()
{
    if (m_session_state != SessionState::Closed || m_watchers.is_empty())
        return;
    if (put_off_retry_that_may_ask_user())
        return;
    m_session_is_retry = true;
    if (!connect() || !start_session())
        fail(position_unavailable("The location portal couldn't be reached"sv));
}

bool GeolocationProviderPortal::put_off_retry_that_may_ask_user()
{
    if (m_has_answer_of_user || !may_ask_user_unprompted || may_ask_user_unprompted())
        return false;
    close_session();
    if (m_retry_timer)
        m_retry_timer->stop();
    m_retry_delay = m_first_retry_delay;
    retry_later_for_watchers();
    return true;
}

void GeolocationProviderPortal::retry_later_for_watchers()
{
    if (m_watchers.is_empty() || (m_retry_timer && m_retry_timer->is_active()))
        return;
    auto delay = m_retry_delay;
    m_retry_delay = min(m_retry_delay + m_retry_delay, AK::Duration::from_seconds(300));
    m_retry_timer = Core::Timer::create_single_shot(delay, [this, weak_this = make_weak_ptr()] {
        if (weak_this)
            restart_session_for_watchers();
    });
    m_retry_timer->start();
}

void GeolocationProviderPortal::remember_answer_of_user(u32 response)
{
    if (response == response_success || response == response_cancelled_by_user)
        m_has_answer_of_user = true;
}

void GeolocationProviderPortal::did_respond_to_closing_start(DBusMessage& message)
{
    u32 response = 0;
    if (dbus_message_get_args(&message, nullptr, DBUS_TYPE_UINT32, &response, DBUS_TYPE_INVALID))
        remember_answer_of_user(response);
    report_system_prompt();
}

void GeolocationProviderPortal::did_respond_to_start(DBusMessage& message)
{
    u32 response = 0;
    if (!dbus_message_get_args(&message, nullptr, DBUS_TYPE_UINT32, &response, DBUS_TYPE_INVALID)) {
        fail(position_unavailable("The location portal gave an unreadable response"sv));
        return;
    }

    m_start_request_handle = {};
    remember_answer_of_user(response);
    set_may_be_asking_user(false);
    if (response == response_success) {
        m_session_state = SessionState::Started;
        if (auto coordinates = m_last_coordinates; coordinates.has_value())
            deliver(*coordinates);
        return;
    }
    if (response == response_cancelled_by_user) {
        fail({ Core::GeolocationError::Type::PermissionDenied, "The user didn't allow the location request"_string });
        return;
    }
    fail(position_unavailable("The location portal couldn't start a session"sv));
}

static Optional<double> double_from_variant(DBusMessageIter& variant)
{
    if (dbus_message_iter_get_arg_type(&variant) != DBUS_TYPE_DOUBLE)
        return {};
    double value = 0;
    dbus_message_iter_get_basic(&variant, &value);
    return value;
}

void GeolocationProviderPortal::did_update_location(DBusMessage& message)
{
    DBusMessageIter arguments;
    if (!dbus_message_iter_init(&message, &arguments) || dbus_message_iter_get_arg_type(&arguments) != DBUS_TYPE_OBJECT_PATH)
        return;
    char const* session_handle = nullptr;
    dbus_message_iter_get_basic(&arguments, &session_handle);
    if (m_session_handle.is_empty() || m_session_handle != session_handle)
        return;
    if (!dbus_message_iter_next(&arguments) || dbus_message_iter_get_arg_type(&arguments) != DBUS_TYPE_ARRAY)
        return;

    Optional<double> latitude;
    Optional<double> longitude;
    Core::GeolocationCoordinates coordinates;

    DBusMessageIter entries;
    dbus_message_iter_recurse(&arguments, &entries);
    for (; dbus_message_iter_get_arg_type(&entries) == DBUS_TYPE_DICT_ENTRY; dbus_message_iter_next(&entries)) {
        DBusMessageIter entry;
        dbus_message_iter_recurse(&entries, &entry);
        if (dbus_message_iter_get_arg_type(&entry) != DBUS_TYPE_STRING)
            continue;
        char const* key_characters = nullptr;
        dbus_message_iter_get_basic(&entry, &key_characters);
        StringView key { key_characters, strlen(key_characters) };
        if (!dbus_message_iter_next(&entry) || dbus_message_iter_get_arg_type(&entry) != DBUS_TYPE_VARIANT)
            continue;
        DBusMessageIter variant;
        dbus_message_iter_recurse(&entry, &variant);
        auto value = double_from_variant(variant);
        if (!value.has_value())
            continue;

        // The location service marks an altitude it doesn't know as the lowest double, and a speed or a heading it
        // doesn't know as -1.
        if (key == "Latitude"sv)
            latitude = value;
        else if (key == "Longitude"sv)
            longitude = value;
        else if (key == "Accuracy"sv)
            coordinates.accuracy = *value;
        else if (key == "Altitude"sv && *value > NumericLimits<double>::lowest())
            coordinates.altitude = value;
        else if (key == "Speed"sv && *value >= 0)
            coordinates.speed = value;
        else if (key == "Heading"sv && *value >= 0)
            coordinates.heading = value;
    }
    if (!latitude.has_value() || !longitude.has_value())
        return;
    if (!isfinite(*latitude) || fabs(*latitude) > 90 || !isfinite(*longitude) || fabs(*longitude) > 180 || !isfinite(coordinates.accuracy) || coordinates.accuracy < 0)
        return;
    coordinates.latitude = *latitude;
    coordinates.longitude = *longitude;
    m_last_coordinates = coordinates;
    if (m_session_state == SessionState::Started)
        deliver(coordinates);
}

void GeolocationProviderPortal::deliver(Core::GeolocationCoordinates const& coordinates)
{
    m_retry_delay = m_first_retry_delay;
    if (m_retry_timer)
        m_retry_timer->stop();
    // A callback can cancel any request or stop any watcher, and the ones it starts wait for the next position.
    auto request_ids = m_current_position_requests.keys();
    auto watch_ids = m_watchers.keys();
    for (auto request_id : request_ids) {
        if (auto request = m_current_position_requests.take(request_id); request.has_value())
            (*request)->on_success(coordinates);
    }
    for (auto watch_id : watch_ids) {
        auto watcher = m_watchers.get(watch_id);
        if (!watcher.has_value())
            continue;
        NonnullRefPtr protected_watcher = **watcher;
        protected_watcher->awaits_last_position = false;
        protected_watcher->on_success(coordinates);
    }
    close_session_if_unused();
}

ErrorOr<Core::GeolocationProvider::RequestId, Core::GeolocationError> GeolocationProviderPortal::request_current_position(SuccessCallback on_success, ErrorCallback on_error)
{
    if (!connect())
        return position_unavailable("The location portal couldn't be reached"sv);

    auto request_id = m_next_request_id++;
    m_current_position_requests.set(request_id, adopt_ref(*new PositionRequest(move(on_success), move(on_error))));
    m_session_is_retry = false;

    if (m_session_state == SessionState::Closed) {
        if (!start_session()) {
            m_current_position_requests.remove(request_id);
            auto error = position_unavailable("The location portal couldn't be reached"sv);
            fail(error);
            return error;
        }
    } else if (m_session_state == SessionState::Started && m_last_coordinates.has_value()) {
        // A session that runs keeps the position current, so its last one is the current position.
        Core::deferred_invoke([this, weak_this = make_weak_ptr(), request_id, coordinates = *m_last_coordinates] {
            if (!weak_this)
                return;
            auto request = m_current_position_requests.take(request_id);
            if (!request.has_value())
                return;
            (*request)->on_success(coordinates);
            close_session_if_unused();
        });
    }
    return request_id;
}

void GeolocationProviderPortal::cancel_current_position_request(RequestId request_id)
{
    m_current_position_requests.remove(request_id);
    close_session_if_unused();
}

ErrorOr<Core::GeolocationProvider::WatchId, Core::GeolocationError> GeolocationProviderPortal::start_watching_position(SuccessCallback on_success, ErrorCallback on_error)
{
    auto watch_id = m_next_watch_id++;
    auto watcher = adopt_ref(*new PositionRequest(move(on_success), move(on_error)));
    m_watchers.set(watch_id, watcher);
    m_session_is_retry = false;

    if (m_session_state == SessionState::Closed) {
        if (!connect() || !start_session()) {
            // The watch stays, for a later session to report to, so its caller has to know its ID before its error.
            Core::deferred_invoke([this, weak_this = make_weak_ptr(), watch_id] {
                if (!weak_this)
                    return;
                if (auto watcher = m_watchers.get(watch_id); watcher.has_value()) {
                    NonnullRefPtr protected_watcher = **watcher;
                    protected_watcher->on_error(position_unavailable("The location portal couldn't be reached"sv));
                }
            });
            retry_later_for_watchers();
        }
    } else if (m_session_state == SessionState::Started && m_last_coordinates.has_value()) {
        // A position that comes in first takes the place of this one.
        watcher->awaits_last_position = true;
        Core::deferred_invoke([watcher = move(watcher), coordinates = *m_last_coordinates] {
            if (!watcher->awaits_last_position)
                return;
            watcher->awaits_last_position = false;
            watcher->on_success(coordinates);
        });
    }
    return watch_id;
}

void GeolocationProviderPortal::stop_watching_position(WatchId watch_id)
{
    if (auto watcher = m_watchers.take(watch_id); watcher.has_value())
        (*watcher)->awaits_last_position = false;
    close_session_if_unused();
}

void GeolocationProviderPortal::close_session_if_unused()
{
    if (!is_wanted())
        close_session();
}

void GeolocationProviderPortal::close_session()
{
    if (m_session_state == SessionState::Closed)
        return;
    // Closing the session leaves a request it started open, along with any dialog the request shows.
    if (m_connection && m_session_state == SessionState::Starting && !m_start_request_handle.is_empty()) {
        if (m_start_has_reply)
            close_start_request(m_start_request_handle, m_may_be_asking_user);
        else if (m_may_be_asking_user)
            m_start_requests_being_closed.set(m_start_request_handle);
    }
    if (m_connection && !m_session_handle.is_empty()) {
        auto* message = dbus_message_new_method_call(portal_bus_name, m_session_handle.characters(), session_interface, "Close");
        dbus_connection_send(m_connection, message, nullptr);
        dbus_message_unref(message);
    }
    m_session_state = SessionState::Closed;
    set_may_be_asking_user(false);
    ++m_session_generation;
    m_session_handle = {};
    m_start_request_handle = {};
    m_last_coordinates.clear();
}

void GeolocationProviderPortal::fail(Core::GeolocationError error)
{
    auto current_position_requests = move(m_current_position_requests);
    auto watch_ids = m_watchers.keys();
    for (auto& watcher : m_watchers)
        watcher.value->awaits_last_position = false;
    close_session();
    for (auto& request : current_position_requests)
        request.value->on_error(error);
    for (auto watch_id : watch_ids) {
        auto watcher = m_watchers.get(watch_id);
        if (!watcher.has_value())
            continue;
        NonnullRefPtr protected_watcher = **watcher;
        // Only a refusal ends a watch: Any other failure leaves the watcher for the next session to report to.
        if (error.type == Core::GeolocationError::Type::PermissionDenied)
            m_watchers.remove(watch_id);
        protected_watcher->on_error(error);
    }
    if (error.type != Core::GeolocationError::Type::PermissionDenied)
        retry_later_for_watchers();
}

}
