/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ScopeGuard.h>
#include <LibCore/EventLoop.h>
#include <LibWebView/DBusEventLoopConnection.h>
#include <LibWebView/DesktopPortal.h>
#include <LibWebView/ScreenCastPortal.h>

#include <dbus/dbus.h>

namespace WebView {

static constexpr auto portal_bus_name = "org.freedesktop.portal.Desktop";
static constexpr auto portal_object_path = "/org/freedesktop/portal/desktop";
static constexpr auto screen_cast_interface = "org.freedesktop.portal.ScreenCast";
static constexpr auto request_interface = "org.freedesktop.portal.Request";
static constexpr auto session_interface = "org.freedesktop.portal.Session";

static constexpr u32 response_success = 0;
static constexpr u32 response_cancelled_by_user = 1;

// The kinds of source and the ways of showing the cursor, which the portal says as bits.
static constexpr u32 source_type_monitor = 1;
static constexpr u32 source_type_window = 2;
static constexpr u32 cursor_mode_hidden = 1;
static constexpr u32 cursor_mode_embedded = 2;

enum class ScreenCastPortal::Step : u8 {
    ReadingProperties,
    CreatingSession,
    SelectingSources,
    Starting,
    OpeningRemote,
    // The answer is on its way, or the choice was given up on.
    Over,
};

struct ScreenCastPortal::Choice : public RefCounted<Choice> {
    ~Choice() { forget_early_responses(); }

    void forget_early_responses()
    {
        for (auto* response : early_responses)
            dbus_message_unref(response);
        early_responses.clear();
    }

    void report_that_dialog_is_gone()
    {
        if (auto callback = move(on_dialog_gone))
            callback();
    }

    u64 id { 0 };
    u32 offered_source_types { 0 };
    bool wants_cursor { false };
    // Empty once the choice was withdrawn, or has failed while its request was open.
    Function<void(Answer)> on_answer;
    Function<void()> on_dialog_gone;
    Step step { Step::ReadingProperties };
    bool is_withdrawn { false };
    // The choice can still be withdrawn until this is delivered, even once its request is gone.
    bool has_undelivered_failure { false };

    u32 version { 0 };
    u32 source_types { 0 };
    u32 cursor_modes { 0 };
    // The request whose Response the step waits for, and the session, once the portal made it.
    ByteString request_handle;
    ByteString session_handle;
    // The Responses to no known request that came before the portal's reply said what it names the step's request.
    bool is_waiting_for_reply_to_request { false };
    Vector<DBusMessage*> early_responses;
    ScreenCapture::SurfaceKind kind { ScreenCapture::SurfaceKind::Monitor };
    u32 node_id { 0 };
    bool shows_cursor { false };
};

ScreenCastSession::ScreenCastSession(ScreenCastPortal& portal, ByteString handle)
    : m_portal(portal.make_weak_ptr())
    , m_handle(move(handle))
{
}

ScreenCastSession::~ScreenCastSession()
{
    close();
}

void ScreenCastSession::close()
{
    if (m_is_closed)
        return;
    m_is_closed = true;
    if (m_portal)
        m_portal->send_close(m_handle, session_interface);
}

void ScreenCastSession::did_close_from_desktop()
{
    if (m_is_closed)
        return;
    m_is_closed = true;
    // NB: The callback can let go of the last reference to this.
    NonnullRefPtr protected_this = *this;
    if (on_closed_by_desktop)
        on_closed_by_desktop();
}

ScreenCastPortal::ScreenCastPortal() = default;

ScreenCastPortal::~ScreenCastPortal()
{
    // The event loop can still hold the connection, and none of its replies may come to this object after now.
    if (m_event_loop_connection)
        m_event_loop_connection->close();
}

// NB: The signature of a basic type is its type code as a string.
static void append_option(DBusMessageIter& options, char const* key, int basic_type, void const* value)
{
    DBusMessageIter entry;
    DBusMessageIter variant;
    char const signature[] = { static_cast<char>(basic_type), '\0' };
    dbus_message_iter_open_container(&options, DBUS_TYPE_DICT_ENTRY, nullptr, &entry);
    dbus_message_iter_append_basic(&entry, DBUS_TYPE_STRING, &key);
    dbus_message_iter_open_container(&entry, DBUS_TYPE_VARIANT, signature, &variant);
    dbus_message_iter_append_basic(&variant, basic_type, value);
    dbus_message_iter_close_container(&entry, &variant);
    dbus_message_iter_close_container(&options, &entry);
}

static void append_string_option(DBusMessageIter& options, char const* key, ByteString const& value)
{
    auto const* characters = value.characters();
    append_option(options, key, DBUS_TYPE_STRING, &characters);
}

static void append_u32_option(DBusMessageIter& options, char const* key, u32 value)
{
    append_option(options, key, DBUS_TYPE_UINT32, &value);
}

static void append_bool_option(DBusMessageIter& options, char const* key, bool value)
{
    dbus_bool_t boolean = value ? TRUE : FALSE;
    append_option(options, key, DBUS_TYPE_BOOLEAN, &boolean);
}

static void append_object_path(DBusMessageIter& arguments, ByteString const& path)
{
    auto const* characters = path.characters();
    dbus_message_iter_append_basic(&arguments, DBUS_TYPE_OBJECT_PATH, &characters);
}

// Calls the function with the key and the value of each entry of the dictionary of variants that the iterator is at.
template<typename Callback>
static void for_each_entry(DBusMessageIter& dictionary, Callback callback)
{
    if (dbus_message_iter_get_arg_type(&dictionary) != DBUS_TYPE_ARRAY)
        return;
    DBusMessageIter entries;
    dbus_message_iter_recurse(&dictionary, &entries);
    for (; dbus_message_iter_get_arg_type(&entries) == DBUS_TYPE_DICT_ENTRY; dbus_message_iter_next(&entries)) {
        DBusMessageIter entry;
        dbus_message_iter_recurse(&entries, &entry);
        if (dbus_message_iter_get_arg_type(&entry) != DBUS_TYPE_STRING)
            continue;
        char const* key = nullptr;
        dbus_message_iter_get_basic(&entry, &key);
        if (!dbus_message_iter_next(&entry) || dbus_message_iter_get_arg_type(&entry) != DBUS_TYPE_VARIANT)
            continue;
        DBusMessageIter value;
        dbus_message_iter_recurse(&entry, &value);
        callback(StringView { key, strlen(key) }, value);
    }
}

static Optional<u32> u32_of(DBusMessageIter& value)
{
    if (dbus_message_iter_get_arg_type(&value) != DBUS_TYPE_UINT32)
        return {};
    u32 number = 0;
    dbus_message_iter_get_basic(&value, &number);
    return number;
}

// The session that the results of CreateSession name, which a portal says as a string, or as an object path.
static ByteString session_handle_of(DBusMessageIter& results)
{
    ByteString session_handle;
    for_each_entry(results, [&](StringView key, DBusMessageIter& value) {
        auto type = dbus_message_iter_get_arg_type(&value);
        if (key != "session_handle"sv || (type != DBUS_TYPE_STRING && type != DBUS_TYPE_OBJECT_PATH))
            return;
        char const* handle = nullptr;
        dbus_message_iter_get_basic(&value, &handle);
        if (dbus_validate_path(handle, nullptr))
            session_handle = handle;
    });
    return session_handle;
}

bool ScreenCastPortal::connect()
{
    if (m_connection)
        return true;

    DBusError error;
    dbus_error_init(&error);
    m_connection = dbus_bus_get_private(DBUS_BUS_SESSION, &error);
    if (!m_connection) {
        dbgln("ScreenCast: No session bus to reach the portal over: {}", error.message ? error.message : "unknown error");
        dbus_error_free(&error);
        return false;
    }
    m_event_loop_connection = DBusEventLoopConnection::adopt(m_connection);

    dbus_connection_add_filter(
        m_connection, [](DBusConnection*, DBusMessage* message, void* data) -> DBusHandlerResult {
            static_cast<ScreenCastPortal*>(data)->did_receive_signal(*message);
            return DBUS_HANDLER_RESULT_NOT_YET_HANDLED;
        },
        this, nullptr);
    auto response_match = ByteString::formatted("type='signal',sender='{}',interface='{}',member='Response'", portal_bus_name, request_interface);
    auto closed_match = ByteString::formatted("type='signal',sender='{}',interface='{}',member='Closed'", portal_bus_name, session_interface);
    dbus_bus_add_match(m_connection, response_match.characters(), nullptr);
    dbus_bus_add_match(m_connection, closed_match.characters(), nullptr);
    dbus_bus_add_match(m_connection, portal_owner_match_rule().characters(), nullptr);
    return true;
}

void ScreenCastPortal::drop_connection()
{
    if (!m_event_loop_connection)
        return;
    // This can run from the connection's own filter, which can't close it.
    Core::deferred_invoke([connection = m_event_loop_connection.release_nonnull()] {
        connection->close();
    });
    m_connection = nullptr;
    m_portal_unique_name = {};
}

void ScreenCastPortal::send_close(ByteString const& path, char const* interface)
{
    if (!m_connection || !dbus_validate_path(path.characters(), nullptr))
        return;
    auto* message = dbus_message_new_method_call(portal_bus_name, path.characters(), interface, "Close");
    dbus_connection_send(m_connection, message, nullptr);
    dbus_message_unref(message);
}

// The choice stays until the request is gone, or responds.
void ScreenCastPortal::close_request(Choice& choice)
{
    // The portal can only close a request that it has replied to, so did_reply_to_request() closes this one.
    if (!m_connection || choice.is_waiting_for_reply_to_request)
        return;
    close_portal_request(*m_event_loop_connection, choice.request_handle, [weak_this = make_weak_ptr(), choice = NonnullRefPtr { choice }] {
        if (weak_this && choice->step != Step::Over)
            weak_this->forget(*choice);
    });
}

ByteString ScreenCastPortal::next_handle_token()
{
    return ByteString::formatted("ladybird_screen_cast{}", m_next_token++);
}

ScreenCastPortal::Choice* ScreenCastPortal::find_choice(u64 choice_id) const
{
    for (auto const& choice : m_choices) {
        if (choice->id == choice_id && !choice->is_withdrawn)
            return choice.ptr();
    }
    return nullptr;
}

bool ScreenCastPortal::is_choosing(u64 choice_id) const
{
    return find_choice(choice_id) != nullptr;
}

void ScreenCastPortal::choose(u64 choice_id, ScreenCapture::SelectionOptions options, bool show_cursor, Function<void(Answer)> on_answer, Function<void()> on_dialog_gone)
{
    auto choice = adopt_ref(*new Choice);
    choice->id = choice_id;
    choice->offered_source_types = (options.offer_monitors ? source_type_monitor : 0) | (options.offer_windows ? source_type_window : 0);
    choice->wants_cursor = show_cursor;
    choice->on_answer = move(on_answer);
    choice->on_dialog_gone = move(on_dialog_gone);
    m_choices.append(choice);
    if (!connect()) {
        fail(*choice, ScreenCastFailure::NotAvailable);
        return;
    }
    read_properties(*choice);
}

void ScreenCastPortal::withdraw(u64 choice_id)
{
    auto* found_choice = find_choice(choice_id);
    if (!found_choice)
        return;
    NonnullRefPtr choice = *found_choice;
    choice->is_withdrawn = true;
    choice->on_answer = nullptr;
    switch (choice->step) {
    case Step::ReadingProperties:
        forget(*choice);
        return;
    case Step::CreatingSession:
        // The choice waits for the portal to say which session it made, to close that.
        choice->report_that_dialog_is_gone();
        return;
    case Step::SelectingSources:
    case Step::Starting:
        // Closing the session leaves a request that it started open, along with any dialog that the request shows.
        close_request(*choice);
        send_close(choice->session_handle, session_interface);
        choice->session_handle = {};
        return;
    case Step::OpeningRemote:
        send_close(choice->session_handle, session_interface);
        choice->session_handle = {};
        forget(*choice);
        return;
    case Step::Over:
        // The answer that is on its way is dropped, and the session that it holds closes with it.
        return;
    }
    VERIFY_NOT_REACHED();
}

void ScreenCastPortal::read_properties(Choice& choice)
{
    choice.step = Step::ReadingProperties;
    auto* message = dbus_message_new_method_call(portal_bus_name, portal_object_path, DBUS_INTERFACE_PROPERTIES, "GetAll");
    char const* interface = screen_cast_interface;
    dbus_message_append_args(message, DBUS_TYPE_STRING, &interface, DBUS_TYPE_INVALID);
    auto was_sent = m_event_loop_connection->send_with_reply(message, [weak_this = make_weak_ptr(), choice = NonnullRefPtr { choice }](DBusMessage& reply) {
        if (weak_this)
            weak_this->did_read_properties(*choice, reply);
    });
    dbus_message_unref(message);
    if (!was_sent)
        fail(choice, ScreenCastFailure::NotAvailable);
}

void ScreenCastPortal::did_read_properties(Choice& choice, DBusMessage& reply)
{
    if (choice.step != Step::ReadingProperties)
        return;
    // No portal answers on the bus, or the one that does has no ScreenCast interface.
    if (dbus_message_get_type(&reply) != DBUS_MESSAGE_TYPE_METHOD_RETURN) {
        fail(choice, ScreenCastFailure::NotAvailable);
        return;
    }
    if (auto const* sender = dbus_message_get_sender(&reply))
        m_portal_unique_name = sender;

    DBusMessageIter arguments;
    if (dbus_message_iter_init(&reply, &arguments)) {
        for_each_entry(arguments, [&](StringView key, DBusMessageIter& value) {
            if (key == "version"sv)
                choice.version = u32_of(value).value_or(0);
            else if (key == "AvailableSourceTypes"sv)
                choice.source_types = u32_of(value).value_or(0);
            else if (key == "AvailableCursorModes"sv)
                choice.cursor_modes = u32_of(value).value_or(0);
        });
    }
    // NB: The portal also has a virtual monitor to offer, which is no source that a page asked for.
    choice.source_types &= choice.offered_source_types;
    if (choice.source_types == 0) {
        fail(choice, ScreenCastFailure::NotAvailable);
        return;
    }

    auto session_token = next_handle_token();
    auto append_session_token = [&](DBusMessageIter& options) {
        append_string_option(options, "session_handle_token", session_token);
    };
    send_request(choice, Step::CreatingSession, "CreateSession", [](DBusMessageIter&) { }, move(append_session_token));
}

void ScreenCastPortal::send_request(Choice& choice, Step step, char const* method, Function<void(DBusMessageIter& arguments)> append_arguments, Function<void(DBusMessageIter& options)> append_options)
{
    // The portal names the request by the sender and the handle token, and its Response can come before the reply to
    // the call, so the name is worked out before the call.
    auto token = next_handle_token();
    auto sender = ByteString { dbus_bus_get_unique_name(m_connection) }.substring(1).replace("."sv, "_"sv);
    choice.step = step;
    choice.request_handle = ByteString::formatted("{}/request/{}/{}", portal_object_path, sender, token);
    choice.forget_early_responses();
    choice.is_waiting_for_reply_to_request = true;

    auto* message = dbus_message_new_method_call(portal_bus_name, portal_object_path, screen_cast_interface, method);
    DBusMessageIter arguments;
    DBusMessageIter options;
    dbus_message_iter_init_append(message, &arguments);
    append_arguments(arguments);
    dbus_message_iter_open_container(&arguments, DBUS_TYPE_ARRAY, "{sv}", &options);
    append_string_option(options, "handle_token", token);
    append_options(options);
    dbus_message_iter_close_container(&arguments, &options);

    // A portal that takes long can still show the dialog of any request but the one that makes the session.
    auto time_limit = step == Step::CreatingSession ? DBusEventLoopConnection::ReplyTimeLimit::Default : DBusEventLoopConnection::ReplyTimeLimit::None;
    auto was_sent = m_event_loop_connection->send_with_reply(message, [weak_this = make_weak_ptr(), choice = NonnullRefPtr { choice }, step](DBusMessage& reply) {
        if (weak_this)
            weak_this->did_reply_to_request(*choice, step, reply); }, time_limit);
    dbus_message_unref(message);
    if (!was_sent)
        fail(choice, ScreenCastFailure::Failed);
}

void ScreenCastPortal::did_reply_to_request(Choice& choice, Step step, DBusMessage& reply)
{
    char const* request_handle = nullptr;
    if (dbus_message_get_type(&reply) == DBUS_MESSAGE_TYPE_METHOD_RETURN)
        dbus_message_get_args(&reply, nullptr, DBUS_TYPE_OBJECT_PATH, &request_handle, DBUS_TYPE_INVALID);
    // A Response that came before the reply moved the choice on already.
    if (choice.step != step)
        return;
    choice.is_waiting_for_reply_to_request = false;
    auto early_responses = move(choice.early_responses);
    ScopeGuard unref_early_responses = [&] {
        for (auto* response : early_responses)
            dbus_message_unref(response);
    };
    if (!request_handle) {
        if (choice.on_answer)
            fail(choice, ScreenCastFailure::Failed);
        else
            forget(choice);
        return;
    }
    // A portal older than handle tokens makes up its own name for the request, and can have responded to it already.
    choice.request_handle = request_handle;
    for (auto* response : early_responses) {
        if (dbus_message_has_path(response, request_handle)) {
            did_respond(choice, *response);
            return;
        }
    }
    if (!choice.on_answer && step != Step::CreatingSession)
        close_request(choice);
}

void ScreenCastPortal::did_receive_signal(DBusMessage& message)
{
    if (dbus_message_get_type(&message) != DBUS_MESSAGE_TYPE_SIGNAL)
        return;
    if (dbus_message_is_signal(&message, DBUS_INTERFACE_LOCAL, "Disconnected")) {
        drop_connection();
        portal_is_gone();
        return;
    }
    if (auto change = portal_owner_change(message); change.has_value()) {
        did_change_portal_owner(*change);
        return;
    }

    // A signal sent straight to this connection skips the match rules, so it says nothing until it's seen to come
    // from the portal.
    auto const* sender = dbus_message_get_sender(&message);
    auto const* path = dbus_message_get_path(&message);
    if (m_portal_unique_name.is_empty() || !sender || m_portal_unique_name != sender || !path)
        return;
    StringView path_view { path, strlen(path) };

    if (dbus_message_is_signal(&message, request_interface, "Response")) {
        for (auto const& choice : m_choices) {
            if (choice->step == Step::ReadingProperties || choice->step == Step::Over || choice->request_handle != path_view)
                continue;
            NonnullRefPtr protected_choice = choice;
            did_respond(*protected_choice, message);
            return;
        }
        for (auto const& choice : m_choices) {
            if (choice->is_waiting_for_reply_to_request)
                choice->early_responses.append(dbus_message_ref(&message));
        }
        return;
    }

    if (dbus_message_is_signal(&message, session_interface, "Closed")) {
        for (auto const& choice : m_choices) {
            if (choice->step == Step::Over || choice->session_handle.is_empty() || choice->session_handle != path_view)
                continue;
            NonnullRefPtr protected_choice = choice;
            protected_choice->session_handle = {};
            if (protected_choice->step == Step::OpeningRemote) {
                fail(*protected_choice, ScreenCastFailure::Failed);
                return;
            }
            // The request goes on without the session, along with any dialog that it shows.
            protected_choice->has_undelivered_failure = true;
            Core::deferred_invoke([weak_this = make_weak_ptr(), protected_choice, on_answer = move(protected_choice->on_answer)] {
                protected_choice->has_undelivered_failure = false;
                if (weak_this && protected_choice->step == Step::Over)
                    weak_this->forget(*protected_choice);
                if (!exchange(protected_choice->is_withdrawn, true))
                    on_answer(ScreenCastFailure::Failed);
            });
            close_request(*protected_choice);
            return;
        }
        for (size_t i = 0; i < m_sessions.size(); ++i) {
            auto session = m_sessions[i].strong_ref();
            if (!session || session->m_handle != path_view)
                continue;
            m_sessions.remove(i);
            session->did_close_from_desktop();
            return;
        }
    }
}

void ScreenCastPortal::did_change_portal_owner(PortalOwnerChange const& change)
{
    if (m_portal_unique_name.is_empty() || m_portal_unique_name != change.old_owner)
        return;
    m_portal_unique_name = {};
    portal_is_gone();
}

// The portal went away, or the bus did, and every session and request with it.
void ScreenCastPortal::portal_is_gone()
{
    for (auto& choice : Vector { m_choices }) {
        if (choice->step == Step::Over)
            continue;
        choice->session_handle = {};
        if (choice->on_answer)
            fail(*choice, ScreenCastFailure::Failed);
        else
            forget(*choice);
    }
    Vector<NonnullRefPtr<ScreenCastSession>> sessions;
    for (auto const& session : m_sessions) {
        if (auto strong_session = session.strong_ref())
            sessions.append(strong_session.release_nonnull());
    }
    m_sessions.clear();
    for (auto& session : sessions)
        session->did_close_from_desktop();
}

void ScreenCastPortal::did_respond(Choice& choice, DBusMessage& response)
{
    u32 response_code = 2;
    DBusMessageIter arguments;
    DBusMessageIter results;
    bool has_results = false;
    if (dbus_message_iter_init(&response, &arguments) && dbus_message_iter_get_arg_type(&arguments) == DBUS_TYPE_UINT32) {
        dbus_message_iter_get_basic(&arguments, &response_code);
        has_results = dbus_message_iter_next(&arguments);
        results = arguments;
    }
    choice.request_handle = {};
    choice.is_waiting_for_reply_to_request = false;
    if (choice.step == Step::Starting)
        choice.report_that_dialog_is_gone();

    if (!choice.on_answer) {
        // A choice that was withdrawn while the portal made its session waits for this, to close the session.
        if (choice.step == Step::CreatingSession && response_code == response_success && has_results)
            send_close(session_handle_of(results), session_interface);
        forget(choice);
        return;
    }
    if (response_code != response_success) {
        fail(choice, response_code == response_cancelled_by_user ? ScreenCastFailure::CancelledByUser : ScreenCastFailure::Failed);
        return;
    }

    switch (choice.step) {
    case Step::CreatingSession: {
        if (has_results)
            choice.session_handle = session_handle_of(results);
        if (choice.session_handle.is_empty()) {
            fail(choice, ScreenCastFailure::Failed);
            return;
        }
        auto append_session = [&](DBusMessageIter& arguments) {
            append_object_path(arguments, choice.session_handle);
        };
        // The cursor is part of the frames where it is wanted there and the desktop can draw it there, and nowhere
        // otherwise, as with a portal that is told no mode: one before version 2 knows none.
        u32 cursor_mode = 0;
        if (choice.version >= 2)
            cursor_mode = (choice.wants_cursor && (choice.cursor_modes & cursor_mode_embedded)) ? cursor_mode_embedded : (choice.cursor_modes & cursor_mode_hidden);
        choice.shows_cursor = cursor_mode == cursor_mode_embedded;
        auto append_selection = [&](DBusMessageIter& options) {
            append_u32_option(options, "types", choice.source_types);
            append_bool_option(options, "multiple", false);
            if (cursor_mode != 0)
                append_u32_option(options, "cursor_mode", cursor_mode);
            if (choice.version >= 4)
                append_u32_option(options, "persist_mode", 0);
        };
        send_request(choice, Step::SelectingSources, "SelectSources", move(append_session), move(append_selection));
        return;
    }
    case Step::SelectingSources: {
        auto append_session_and_parent_window = [&](DBusMessageIter& arguments) {
            append_object_path(arguments, choice.session_handle);
            char const* parent_window = "";
            dbus_message_iter_append_basic(&arguments, DBUS_TYPE_STRING, &parent_window);
        };
        send_request(choice, Step::Starting, "Start", move(append_session_and_parent_window), [](DBusMessageIter&) { });
        return;
    }
    case Step::Starting:
        if (has_results)
            did_respond_to_start(choice, results);
        else
            fail(choice, ScreenCastFailure::Failed);
        return;
    case Step::ReadingProperties:
    case Step::OpeningRemote:
    case Step::Over:
        return;
    }
    VERIFY_NOT_REACHED();
}

void ScreenCastPortal::did_respond_to_start(Choice& choice, DBusMessageIter& results)
{
    Optional<u32> node_id;
    Optional<u32> source_type;
    for_each_entry(results, [&](StringView key, DBusMessageIter& value) {
        if (key != "streams"sv || dbus_message_iter_get_arg_type(&value) != DBUS_TYPE_ARRAY)
            return;
        DBusMessageIter streams;
        dbus_message_iter_recurse(&value, &streams);
        if (dbus_message_iter_get_arg_type(&streams) != DBUS_TYPE_STRUCT)
            return;
        DBusMessageIter stream;
        dbus_message_iter_recurse(&streams, &stream);
        node_id = u32_of(stream);
        if (!dbus_message_iter_next(&stream))
            return;
        for_each_entry(stream, [&](StringView key, DBusMessageIter& value) {
            if (key == "source_type"sv)
                source_type = u32_of(value);
        });
    });
    if (!node_id.has_value()) {
        fail(choice, ScreenCastFailure::Failed);
        return;
    }
    choice.node_id = *node_id;
    // A portal before version 3 says nothing of the kind of source, which is the one kind that it was asked for, where
    // it was asked for one.
    auto is_window = source_type.has_value() ? source_type == source_type_window : choice.source_types == source_type_window;
    choice.kind = is_window ? ScreenCapture::SurfaceKind::Window : ScreenCapture::SurfaceKind::Monitor;
    open_pipewire_remote(choice);
}

void ScreenCastPortal::open_pipewire_remote(Choice& choice)
{
    choice.step = Step::OpeningRemote;
    auto* message = dbus_message_new_method_call(portal_bus_name, portal_object_path, screen_cast_interface, "OpenPipeWireRemote");
    DBusMessageIter arguments;
    DBusMessageIter options;
    dbus_message_iter_init_append(message, &arguments);
    append_object_path(arguments, choice.session_handle);
    dbus_message_iter_open_container(&arguments, DBUS_TYPE_ARRAY, "{sv}", &options);
    dbus_message_iter_close_container(&arguments, &options);
    auto was_sent = m_event_loop_connection->send_with_reply(message, [weak_this = make_weak_ptr(), choice = NonnullRefPtr { choice }](DBusMessage& reply) {
        if (weak_this)
            weak_this->did_open_pipewire_remote(*choice, reply);
    });
    dbus_message_unref(message);
    if (!was_sent)
        fail(choice, ScreenCastFailure::Failed);
}

void ScreenCastPortal::did_open_pipewire_remote(Choice& choice, DBusMessage& reply)
{
    if (choice.step != Step::OpeningRemote)
        return;
    int fd = -1;
    if (dbus_message_get_type(&reply) != DBUS_MESSAGE_TYPE_METHOD_RETURN || !dbus_message_get_args(&reply, nullptr, DBUS_TYPE_UNIX_FD, &fd, DBUS_TYPE_INVALID)) {
        fail(choice, ScreenCastFailure::Failed);
        return;
    }
    auto pipewire_remote = IPC::File::adopt_fd(fd);
    auto session = adopt_ref(*new ScreenCastSession(*this, move(choice.session_handle)));
    choice.session_handle = {};
    m_sessions.append(session->make_weak_ptr());
    answer(choice, ScreenCastChoice {
                       .kind = choice.kind,
                       .node_id = choice.node_id,
                       .shows_cursor = choice.shows_cursor,
                       .pipewire_remote = move(pipewire_remote),
                       .session = move(session),
                   });
}

void ScreenCastPortal::answer(Choice& choice, Answer answer)
{
    choice.step = Step::Over;
    choice.request_handle = {};
    choice.is_waiting_for_reply_to_request = false;
    choice.forget_early_responses();
    choice.report_that_dialog_is_gone();
    // The answer comes after the call that asked, and outside of the connection's own filter and replies, as what it
    // leads to can close the connection or ask the portal again.
    Core::deferred_invoke([weak_this = make_weak_ptr(), choice = NonnullRefPtr { choice }, answer = move(answer)]() mutable {
        if (weak_this)
            weak_this->m_choices.remove_first_matching([&](auto const& other) { return other.ptr() == choice.ptr(); });
        if (choice->is_withdrawn)
            return;
        // The desktop can close the session, or go away, while the answer is on its way.
        if (!answer.is_error() && answer.value().session->is_closed())
            answer = ScreenCastFailure::Failed;
        choice->on_answer(move(answer));
    });
}

void ScreenCastPortal::fail(Choice& choice, ScreenCastFailure failure)
{
    // A session that the choice opened goes with it.
    if (!choice.session_handle.is_empty()) {
        send_close(choice.session_handle, session_interface);
        choice.session_handle = {};
    }
    answer(choice, failure);
}

void ScreenCastPortal::forget(Choice& choice)
{
    choice.step = Step::Over;
    choice.request_handle = {};
    choice.is_waiting_for_reply_to_request = false;
    choice.forget_early_responses();
    choice.report_that_dialog_is_gone();
    if (!choice.has_undelivered_failure)
        m_choices.remove_first_matching([&](auto const& other) { return other.ptr() == &choice; });
}

}
