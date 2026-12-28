/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ByteString.h>
#include <AK/NonnullRefPtr.h>
#include <AK/RefCounted.h>
#include <AK/Vector.h>
#include <LibCore/Environment.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Timer.h>
#include <LibFileSystem/FileSystem.h>
#include <LibURL/URL.h>
#include <LibWebView/DBusEventLoopConnection.h>
#include <LibWebView/DesktopPortal.h>

#include <dbus/dbus.h>

namespace WebView {

static constexpr auto portal_bus_name = "org.freedesktop.portal.Desktop";
static constexpr auto portal_object_path = "/org/freedesktop/portal/desktop";
static constexpr auto open_uri_interface = "org.freedesktop.portal.OpenURI";
static constexpr auto request_interface = "org.freedesktop.portal.Request";

static constexpr u32 response_success = 0;
static constexpr u32 response_cancelled_by_user = 1;

bool is_in_an_app_sandbox()
{
    return FileSystem::exists("/.flatpak-info"sv) || Core::Environment::has("SNAP"sv);
}

ByteString portal_owner_match_rule()
{
    return ByteString::formatted("type='signal',sender='{}',interface='{}',member='NameOwnerChanged',arg0='{}'", DBUS_SERVICE_DBUS, DBUS_INTERFACE_DBUS, portal_bus_name);
}

Optional<PortalOwnerChange> portal_owner_change(DBusMessage& message)
{
    if (!dbus_message_is_signal(&message, DBUS_INTERFACE_DBUS, "NameOwnerChanged"))
        return {};
    // Only the bus itself can send as its own name.
    auto const* sender = dbus_message_get_sender(&message);
    if (!sender || StringView { sender, strlen(sender) } != DBUS_SERVICE_DBUS)
        return {};
    char const* name = nullptr;
    char const* old_owner = nullptr;
    char const* new_owner = nullptr;
    if (!dbus_message_get_args(&message, nullptr, DBUS_TYPE_STRING, &name, DBUS_TYPE_STRING, &old_owner, DBUS_TYPE_STRING, &new_owner, DBUS_TYPE_INVALID))
        return {};
    if (StringView { name, strlen(name) } != portal_bus_name)
        return {};
    return PortalOwnerChange { old_owner, new_owner };
}

static bool is_unknown_object_error(DBusMessage& reply)
{
    return dbus_message_is_error(&reply, DBUS_ERROR_UNKNOWN_OBJECT)
        || dbus_message_is_error(&reply, DBUS_ERROR_UNKNOWN_INTERFACE)
        || dbus_message_is_error(&reply, DBUS_ERROR_UNKNOWN_METHOD);
}

void close_portal_request(DBusEventLoopConnection& connection, ByteString const& request_handle, Function<void()> on_gone)
{
    auto* message = dbus_message_new_method_call(portal_bus_name, request_handle.characters(), request_interface, "Close");
    // A portal that went away took the request with it, so the bus needn't start another one for this.
    dbus_message_set_auto_start(message, false);
    auto did_reply_to_close = [&connection, request_handle, on_gone = move(on_gone)](DBusMessage& reply) mutable {
        if (dbus_message_get_type(&reply) == DBUS_MESSAGE_TYPE_METHOD_RETURN) {
            on_gone();
            return;
        }
        if (!is_unknown_object_error(reply))
            return;
        // The portal passes on the errors of the program that shows the dialog, so this one doesn't say which of the two
        // doesn't know the request. The portal itself answers for the properties of its objects.
        auto* message = dbus_message_new_method_call(portal_bus_name, request_handle.characters(), DBUS_INTERFACE_PROPERTIES, "GetAll");
        dbus_message_set_auto_start(message, false);
        char const* interface = request_interface;
        dbus_message_append_args(message, DBUS_TYPE_STRING, &interface, DBUS_TYPE_INVALID);
        (void)connection.send_with_reply(
            message, [on_gone = move(on_gone)](DBusMessage& reply) {
                if (is_unknown_object_error(reply))
                    on_gone();
            },
            DBusEventLoopConnection::ReplyTimeLimit::None);
        dbus_message_unref(message);
    };
    (void)connection.send_with_reply(message, move(did_reply_to_close), DBusEventLoopConnection::ReplyTimeLimit::None);
    dbus_message_unref(message);
}

namespace {

struct OpenURIRequest : public RefCounted<OpenURIRequest> {
    RefPtr<DBusEventLoopConnection> connection;
    ByteString request_handle;
    ByteString portal_unique_name;
    struct EarlyResponse {
        ByteString path;
        ByteString sender;
        u32 response { 0 };
    };
    Vector<EarlyResponse> early_responses;
    Function<void(bool)> on_complete;
    RefPtr<Core::Timer> time_limit;
    bool is_complete { false };
};

}

static Vector<NonnullRefPtr<OpenURIRequest>>& live_requests()
{
    static auto* requests = new Vector<NonnullRefPtr<OpenURIRequest>>;
    return *requests;
}

static bool was_taken(u32 response)
{
    return response == response_success || response == response_cancelled_by_user;
}

static void complete(OpenURIRequest& request, bool taken)
{
    if (request.is_complete)
        return;
    request.is_complete = true;
    request.time_limit->stop();

    // The connection can't be closed from its own filter or reply, and a callback that spins an event loop would close
    // it there, so the callback and the close both run after them.
    Core::deferred_invoke([request = NonnullRefPtr { request }, taken] {
        request->on_complete(taken);
        request->connection->close();
        live_requests().remove_first_matching([&](auto const& live_request) { return live_request.ptr() == request.ptr(); });
    });
}

static void close_unanswered(OpenURIRequest& request)
{
    // A request that the portal doesn't close goes on until its Response, or until the portal or the bus goes away.
    close_portal_request(*request.connection, request.request_handle, [&request] { complete(request, true); });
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

static DBusHandlerResult did_receive_message(DBusConnection*, DBusMessage* message, void* data)
{
    auto& request = *static_cast<OpenURIRequest*>(data);
    if (dbus_message_is_signal(message, DBUS_INTERFACE_LOCAL, "Disconnected")) {
        complete(request, false);
        return DBUS_HANDLER_RESULT_HANDLED;
    }
    if (auto change = portal_owner_change(*message); change.has_value()) {
        if (!request.portal_unique_name.is_empty() && change->old_owner == request.portal_unique_name)
            complete(request, false);
        return DBUS_HANDLER_RESULT_HANDLED;
    }
    if (!dbus_message_is_signal(message, request_interface, "Response"))
        return DBUS_HANDLER_RESULT_NOT_YET_HANDLED;
    auto const* path = dbus_message_get_path(message);
    auto const* sender = dbus_message_get_sender(message);
    if (!path || !sender)
        return DBUS_HANDLER_RESULT_NOT_YET_HANDLED;

    u32 response = 0;
    if (!dbus_message_get_args(message, nullptr, DBUS_TYPE_UINT32, &response, DBUS_TYPE_INVALID))
        return DBUS_HANDLER_RESULT_NOT_YET_HANDLED;

    // A signal sent straight to this connection skips the match rule, so only the portal's own response counts.
    // One that comes before the reply waits for it to say which sender the portal is, and which request is ours.
    if (request.portal_unique_name.is_empty()) {
        request.early_responses.append({ path, sender, response });
        return DBUS_HANDLER_RESULT_HANDLED;
    }
    if (request.request_handle != path || request.portal_unique_name != sender)
        return DBUS_HANDLER_RESULT_NOT_YET_HANDLED;
    complete(request, was_taken(response));
    return DBUS_HANDLER_RESULT_HANDLED;
}

void open_uri_through_portal(URL::URL const& url, Optional<String> const& activation_token, Function<void(bool)> on_complete, AK::Duration time_limit)
{
    DBusError error;
    dbus_error_init(&error);
    auto* connection = dbus_bus_get_private(DBUS_BUS_SESSION, &error);
    if (!connection) {
        warnln("No session bus to reach the OpenURI portal over: {}", error.message ? error.message : "unknown error");
        dbus_error_free(&error);
        on_complete(false);
        return;
    }

    auto request = adopt_ref(*new OpenURIRequest);
    request->connection = DBusEventLoopConnection::adopt(connection);
    request->on_complete = move(on_complete);
    // The request goes only once it's complete, and it stops its timer then.
    request->time_limit = Core::Timer::create_single_shot(time_limit, [&request = *request] { close_unanswered(request); });
    request->time_limit->start();
    live_requests().append(request);

    dbus_connection_add_filter(connection, did_receive_message, request.ptr(), nullptr);
    auto response_match = ByteString::formatted("type='signal',sender='{}',interface='{}',member='Response'", portal_bus_name, request_interface);
    dbus_bus_add_match(connection, response_match.characters(), nullptr);
    dbus_bus_add_match(connection, portal_owner_match_rule().characters(), nullptr);

    // The portal names the request by the sender and the handle token, and its Response can come before the reply to
    // OpenURI, so the name is worked out before the call.
    static u64 s_next_token = 0;
    auto token = ByteString::formatted("ladybird_open_uri{}", s_next_token++);
    auto sender = ByteString { dbus_bus_get_unique_name(connection) }.substring(1).replace("."sv, "_"sv);
    request->request_handle = ByteString::formatted("{}/request/{}/{}", portal_object_path, sender, token);

    auto serialized_url = url.serialize().to_byte_string();
    auto const* uri = serialized_url.characters();
    char const* parent_window = "";
    auto* message = dbus_message_new_method_call(portal_bus_name, portal_object_path, open_uri_interface, "OpenURI");
    dbus_message_append_args(message, DBUS_TYPE_STRING, &parent_window, DBUS_TYPE_STRING, &uri, DBUS_TYPE_INVALID);
    DBusMessageIter arguments;
    DBusMessageIter options;
    dbus_message_iter_init_append(message, &arguments);
    dbus_message_iter_open_container(&arguments, DBUS_TYPE_ARRAY, "{sv}", &options);
    append_string_option(options, "handle_token", token);
    if (activation_token.has_value() && !activation_token->is_empty())
        append_string_option(options, "activation_token", activation_token->to_byte_string());
    dbus_message_iter_close_container(&arguments, &options);

    auto was_sent = request->connection->send_with_reply(message, [request](DBusMessage& reply) {
        if (dbus_message_get_type(&reply) != DBUS_MESSAGE_TYPE_METHOD_RETURN) {
            auto const* error_name = dbus_message_get_error_name(&reply);
            warnln("The OpenURI portal refused the URL: {}", error_name ? error_name : "unknown error");
            complete(*request, false);
            return;
        }
        // A portal older than handle tokens makes up its own name for the request.
        char const* request_handle = nullptr;
        if (!dbus_message_get_args(&reply, nullptr, DBUS_TYPE_OBJECT_PATH, &request_handle, DBUS_TYPE_INVALID)) {
            complete(*request, false);
            return;
        }
        request->request_handle = request_handle;
        if (auto const* sender = dbus_message_get_sender(&reply))
            request->portal_unique_name = sender;
        for (auto const& early_response : request->early_responses) {
            if (early_response.path == request->request_handle && early_response.sender == request->portal_unique_name) {
                complete(*request, was_taken(early_response.response));
                return;
            }
        }
        request->early_responses.clear();
    });
    dbus_message_unref(message);
    if (!was_sent)
        complete(*request, false);
}

}
