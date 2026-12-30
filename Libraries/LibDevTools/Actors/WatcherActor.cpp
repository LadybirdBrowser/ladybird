/*
 * Copyright (c) 2025, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Debug.h>
#include <AK/JsonObject.h>
#include <LibCore/EventLoop.h>
#include <LibDevTools/Actors/AccessibilityActor.h>
#include <LibDevTools/Actors/BlackboxingActor.h>
#include <LibDevTools/Actors/BreakpointListActor.h>
#include <LibDevTools/Actors/CSSPropertiesActor.h>
#include <LibDevTools/Actors/ConsoleActor.h>
#include <LibDevTools/Actors/CookiesActor.h>
#include <LibDevTools/Actors/FrameActor.h>
#include <LibDevTools/Actors/IndexedDBActor.h>
#include <LibDevTools/Actors/InspectorActor.h>
#include <LibDevTools/Actors/NetworkParentActor.h>
#include <LibDevTools/Actors/StorageActor.h>
#include <LibDevTools/Actors/StyleSheetsActor.h>
#include <LibDevTools/Actors/TabActor.h>
#include <LibDevTools/Actors/TargetConfigurationActor.h>
#include <LibDevTools/Actors/ThreadActor.h>
#include <LibDevTools/Actors/ThreadConfigurationActor.h>
#include <LibDevTools/Actors/WatcherActor.h>
#include <LibDevTools/DevToolsDelegate.h>
#include <LibDevTools/DevToolsServer.h>

namespace DevTools {

NonnullRefPtr<WatcherActor> WatcherActor::create(DevToolsServer& devtools, String name, WeakPtr<TabActor> tab)
{
    return adopt_ref(*new WatcherActor(devtools, move(name), move(tab)));
}

WatcherActor::WatcherActor(DevToolsServer& devtools, String name, WeakPtr<TabActor> tab)
    : Actor(devtools, move(name))
    , m_tab(move(tab))
{
}

WatcherActor::~WatcherActor()
{
    connection_closed();
}

void WatcherActor::connection_closed()
{
    if (exchange(m_connection_closed, true))
        return;

    stop_watching_source_resources();
    stop_watching_thread_state_resources();

    if (m_is_watching_frame_targets) {
        if (auto tab = m_tab.strong_ref())
            devtools().delegate().did_disconnect_devtools_client(tab->description());
        m_is_watching_frame_targets = false;
    }
}

void WatcherActor::handle_message(Message const& message)
{
    JsonObject response;

    if (message.type == "getBlackboxingActor"sv) {
        response.set("blackboxing"sv, blackboxing_actor().name());
        send_response(message, move(response));
        return;
    }

    if (message.type == "getBreakpointListActor"sv) {
        response.set("breakpointList"sv, breakpoint_list_actor().name());
        send_response(message, move(response));
        return;
    }

    if (message.type == "getNetworkParentActor"sv) {
        if (!m_network_parent) {
            m_network_parent = devtools().register_actor<NetworkParentActor>();
            add_child_actor(*m_network_parent);
        }

        response.set("network"sv, m_network_parent->name());
        send_response(message, move(response));
        return;
    }

    if (message.type == "getParentBrowsingContextID"sv) {
        auto browsing_context_id = get_required_parameter<u64>(message, "browsingContextID"sv);
        if (!browsing_context_id.has_value())
            return;

        response.set("browsingContextID"sv, *browsing_context_id);
        send_response(message, move(response));
        return;
    }

    if (message.type == "getTargetConfigurationActor"sv) {
        if (!m_target_configuration) {
            m_target_configuration = devtools().register_actor<TargetConfigurationActor>();
            add_child_actor(*m_target_configuration);
        }

        response.set("configuration"sv, m_target_configuration->serialize_configuration());
        send_response(message, move(response));
        return;
    }

    if (message.type == "getThreadConfigurationActor"sv) {
        if (!m_thread_configuration) {
            m_thread_configuration = devtools().register_actor<ThreadConfigurationActor>(m_tab);
            add_child_actor(*m_thread_configuration);
        }

        response.set("configuration"sv, m_thread_configuration->serialize_configuration());
        send_response(message, move(response));
        return;
    }
    if (message.type == "watchResources"sv) {
        auto resource_types = get_required_parameter<JsonArray>(message, "resourceTypes"sv);
        if (!resource_types.has_value())
            return;

        bool should_send_cookie_resources = false;
        bool should_send_indexed_db_resources = false;
        bool should_send_local_storage_resources = false;
        bool should_send_session_storage_resources = false;
        bool should_send_source_resources = false;
        bool should_send_console_messages = false;
        bool should_send_console_errors = false;
        if constexpr (DEVTOOLS_DEBUG) {
            for (auto const& resource_type : resource_types->values()) {
                if (!resource_type.is_string())
                    continue;
                if (!first_is_one_of(resource_type.as_string(),
                        "console-message"sv,
                        "cookies"sv,
                        "document-event"sv,
                        "error-message"sv,
                        "indexed-db"sv,
                        "jstracer-state"sv,
                        "jstracer-trace"sv,
                        "local-storage"sv,
                        "session-storage"sv,
                        "source"sv,
                        "thread-state"sv))
                    dbgln("Unrecognized `watchResources` resource type: '{}'", resource_type.as_string());
            }
        }
        for (auto const& resource_type : resource_types->values()) {
            if (!resource_type.is_string())
                continue;
            if (resource_type.as_string() == "cookies"sv) {
                m_is_watching_cookie_resources = true;
                should_send_cookie_resources = true;
            } else if (resource_type.as_string() == "indexed-db"sv) {
                m_is_watching_indexed_db_resources = true;
                should_send_indexed_db_resources = true;
            } else if (resource_type.as_string() == "local-storage"sv) {
                m_is_watching_local_storage_resources = true;
                should_send_local_storage_resources = true;
            } else if (resource_type.as_string() == "session-storage"sv) {
                m_is_watching_session_storage_resources = true;
                should_send_session_storage_resources = true;
            } else if (resource_type.as_string() == "source"sv) {
                start_watching_source_resources();
                should_send_source_resources = true;
            } else if (resource_type.as_string() == "console-message"sv) {
                should_send_console_messages = !m_is_watching_console_messages;
                m_is_watching_console_messages = true;
            } else if (resource_type.as_string() == "error-message"sv) {
                should_send_console_errors = !m_is_watching_console_errors;
                m_is_watching_console_errors = true;
            } else if (resource_type.as_string() == "thread-state"sv) {
                start_watching_thread_state_resources();
            } else if (first_is_one_of(resource_type.as_string(),
                           "document-event"sv,
                           "jstracer-state"sv,
                           "jstracer-trace"sv)) {
                // These resource types are part of Firefox's Debugger startup sequence. Ladybird either sends them from
                // FrameActor when they happen, or does not produce them yet, so watching them only needs to opt out of
                // Firefox's legacy listeners.
            }
        }

        send_response(message, move(response));
        // The page sends what it output before, and then each new message or error, to the frame target's listener.
        if (m_target.strong_ref() && (should_send_console_messages || should_send_console_errors))
            start_sending_console_output(should_send_console_messages, should_send_console_errors);
        if (should_send_cookie_resources)
            send_cookies_resource_available_message();
        if (should_send_indexed_db_resources)
            send_indexed_db_resource_available_message();
        if (should_send_local_storage_resources)
            send_storage_resource_available_message(local_storage_actor());
        if (should_send_session_storage_resources)
            send_storage_resource_available_message(session_storage_actor());
        if (should_send_source_resources)
            send_source_resource_available_message();
        return;
    }

    if (message.type == "watchTargets"sv) {
        auto target_type = get_required_parameter<String>(message, "targetType"sv);
        if (!target_type.has_value())
            return;

        if (target_type == "frame"sv) {
            if (!m_is_watching_frame_targets) {
                if (auto tab = m_tab.strong_ref())
                    devtools().delegate().did_connect_devtools_client(tab->description());
                m_is_watching_frame_targets = true;
            }

            auto current_target = m_target.strong_ref();
            auto& target = current_target ? *current_target : create_frame_target();

            send_response(message, move(response));

            send_frame_target_available_message(target);
            target.send_frame_update_message();
            return;
        }
    }

    send_unrecognized_packet_type_error(message);
}

BlackboxingActor& WatcherActor::blackboxing_actor()
{
    if (auto actor = m_blackboxing.strong_ref())
        return *actor;

    m_blackboxing = devtools().register_actor<BlackboxingActor>(make_weak_ptr<WatcherActor>());
    add_child_actor(*m_blackboxing);
    return *m_blackboxing;
}

BreakpointListActor& WatcherActor::breakpoint_list_actor()
{
    if (auto actor = m_breakpoint_list.strong_ref())
        return *actor;

    m_breakpoint_list = devtools().register_actor<BreakpointListActor>(m_tab);
    add_child_actor(*m_breakpoint_list);
    return *m_breakpoint_list;
}

JsonObject WatcherActor::serialize_description() const
{
    JsonObject resources;
    resources.set("Cache"sv, false);
    resources.set("console-message"sv, true);
    resources.set("cookies"sv, true);
    resources.set("css-change"sv, false);
    resources.set("css-message"sv, false);
    resources.set("css-registered-properties"sv, false);
    resources.set("document-event"sv, true);
    resources.set("error-message"sv, true);
    resources.set("extension-storage"sv, false);
    resources.set("indexed-db"sv, true);
    resources.set("jstracer-state"sv, true);
    resources.set("jstracer-trace"sv, true);
    resources.set("last-private-context-exit"sv, false);
    resources.set("local-storage"sv, true);
    resources.set("network-event"sv, true);
    resources.set("network-event-stacktrace"sv, false);
    resources.set("platform-message"sv, false);
    resources.set("reflow"sv, false);
    resources.set("server-sent-event"sv, false);
    resources.set("session-storage"sv, true);
    resources.set("source"sv, true);
    resources.set("stylesheet"sv, false);
    resources.set("thread-state"sv, true);
    resources.set("websocket"sv, false);

    JsonObject description;
    description.set("shared_worker"sv, false);
    description.set("service_worker"sv, false);
    description.set("frame"sv, true);
    description.set("process"sv, false);
    description.set("worker"sv, false);
    description.set("resources"sv, move(resources));

    return description;
}

FrameActor& WatcherActor::create_frame_target()
{
    auto& css_properties = devtools().register_actor<CSSPropertiesActor>();
    auto& thread = devtools().register_actor<ThreadActor>(m_tab, make_weak_ptr<WatcherActor>());
    auto& console = devtools().register_actor<ConsoleActor>(m_tab, thread);
    auto& style_sheets = devtools().register_actor<StyleSheetsActor>(m_tab);
    auto& inspector = devtools().register_actor<InspectorActor>(m_tab, style_sheets);
    auto& accessibility = devtools().register_actor<AccessibilityActor>(m_tab);

    auto& target = devtools().register_actor<FrameActor>(m_tab, make_weak_ptr<WatcherActor>(), css_properties, console, inspector, style_sheets, thread, accessibility);
    add_child_actor(target);
    m_target = target;
    m_thread = thread;
    attach_debugger_if_possible();
    if (m_is_watching_console_messages || m_is_watching_console_errors)
        start_sending_console_output(m_is_watching_console_messages, m_is_watching_console_errors);
    if (auto thread_configuration = m_thread_configuration.strong_ref())
        thread_configuration->reapply_configuration();
    if (auto breakpoint_list = m_breakpoint_list.strong_ref())
        breakpoint_list->reapply_breakpoints();
    return target;
}

void WatcherActor::start_sending_console_output(bool messages, bool errors)
{
    if (auto tab = m_tab.strong_ref())
        devtools().delegate().start_sending_console_output(tab->description(), messages, errors);
}

void WatcherActor::send_frame_target_available_message()
{
    auto& target = create_frame_target();
    send_frame_target_available_message(target);
}

void WatcherActor::switch_frame_target(FrameActor& previous_target, String const& url, String const& title)
{
    auto previous_target_ref = m_target.strong_ref();
    if (!previous_target_ref || previous_target_ref.ptr() != &previous_target)
        return;

    send_frame_target_destroyed_message(*previous_target_ref);
    previous_target_ref->stop_listening();
    unregister_child_actor(*previous_target_ref);

    m_debugger_is_attached = false;
    auto& target = create_frame_target();
    target.take_network_events_from(*previous_target_ref);
    send_frame_target_available_message(target);
    target.send_frame_update_message();
    target.set_pending_navigation_document_events_after_target_switch(url, title);
    if (m_is_watching_cookie_resources)
        send_cookies_resource_available_message();
    if (m_is_watching_indexed_db_resources)
        send_indexed_db_resource_available_message();
    if (m_is_watching_local_storage_resources)
        send_storage_resource_available_message(local_storage_actor());
    if (m_is_watching_session_storage_resources)
        send_storage_resource_available_message(session_storage_actor());
    if (m_is_watching_source_resources)
        send_source_resource_available_message();

    if (auto tab = m_tab.strong_ref()) {
        for (auto const& source : m_blackboxed_sources) {
            auto url = Utf16String::from_utf8(source.key);
            if (source.value.fully_blackboxed) {
                devtools().delegate().update_debugger_blackboxing(
                    tab->description(), url, {}, WebView::DebuggerBlackboxingOperation::Blackbox);
                if (!source.value.unblackboxed_ranges.is_empty()) {
                    devtools().delegate().update_debugger_blackboxing(
                        tab->description(), move(url), source.value.unblackboxed_ranges, WebView::DebuggerBlackboxingOperation::Unblackbox);
                }
            } else {
                devtools().delegate().update_debugger_blackboxing(
                    tab->description(), move(url), source.value.blackboxed_ranges, WebView::DebuggerBlackboxingOperation::Blackbox);
            }
        }
    }
}

void WatcherActor::send_frame_target_available_message(FrameActor& target)
{
    JsonObject message;
    message.set("type"sv, "target-available-form"sv);
    message.set("target"sv, target.serialize_target());
    send_message(move(message));
}

void WatcherActor::send_frame_target_destroyed_message(FrameActor& target)
{
    JsonObject options;
    options.set("isTargetSwitching"sv, true);
    options.set("shouldDestroyTargetFront"sv, true);

    JsonObject message;
    message.set("type"sv, "target-destroyed-form"sv);
    message.set("target"sv, target.serialize_target());
    message.set("options"sv, move(options));
    send_message(move(message));
}

CookiesActor& WatcherActor::cookies_actor()
{
    if (auto cookies = m_cookies.strong_ref())
        return *cookies;

    m_cookies = devtools().register_actor<CookiesActor>(m_tab);
    add_child_actor(*m_cookies);
    return *m_cookies.strong_ref();
}

IndexedDBActor& WatcherActor::indexed_db_actor()
{
    if (auto indexed_db = m_indexed_db.strong_ref())
        return *indexed_db;

    m_indexed_db = devtools().register_actor<IndexedDBActor>(m_tab);
    add_child_actor(*m_indexed_db);
    return *m_indexed_db.strong_ref();
}

void WatcherActor::send_cookies_resource_available_message()
{
    JsonArray cookies;
    cookies.must_append(cookies_actor().serialize_storage());

    JsonArray cookie_resources;
    cookie_resources.must_append("cookies"sv);
    cookie_resources.must_append(move(cookies));

    JsonArray array;
    array.must_append(move(cookie_resources));

    JsonObject message;
    message.set("type"sv, "resources-available-array"sv);
    message.set("array"sv, move(array));
    send_message(move(message));
}

void WatcherActor::send_source_resource_available_message()
{
    if (auto target = m_target.strong_ref())
        target->send_source_resource_available_message();
}

void WatcherActor::start_watching_source_resources()
{
    if (m_is_watching_source_resources)
        return;

    m_is_watching_source_resources = true;
    auto tab = m_tab.strong_ref();
    if (!tab)
        return;

    devtools().delegate().listen_for_sources(tab->description(), [weak_this = make_weak_ptr<WatcherActor>()](auto source) mutable {
        auto self = weak_this.strong_ref();
        if (!self)
            return;
        self->send_source_resource_available_message(source);
    });
}

void WatcherActor::stop_watching_source_resources()
{
    if (!m_is_watching_source_resources)
        return;

    m_is_watching_source_resources = false;
    auto tab = m_tab.strong_ref();
    if (!tab)
        return;

    devtools().delegate().stop_listening_for_sources(tab->description());
}

void WatcherActor::send_source_resource_available_message(Web::HTML::ScriptRegistryDescription const& source)
{
    if (auto target = m_target.strong_ref())
        target->send_source_resource_available_message(source);
}

void WatcherActor::start_watching_thread_state_resources()
{
    m_is_watching_thread_state_resources = true;
    attach_debugger_if_possible();
}

void WatcherActor::attach_debugger_if_possible()
{
    if (!m_is_watching_thread_state_resources || m_debugger_is_attached || !m_thread.strong_ref())
        return;

    auto tab = m_tab.strong_ref();
    if (!tab)
        return;

    m_debugger_is_attached = true;
    auto attached_thread = [watcher = make_weak_ptr<WatcherActor>(), thread = m_thread]() -> RefPtr<ThreadActor> {
        if (!watcher || watcher->m_thread.ptr() != thread.ptr())
            return {};
        return thread.strong_ref();
    };
    devtools().delegate().attach_debugger(
        tab->description(),
        [attached_thread](auto pause) {
            if (auto thread = attached_thread())
                thread->did_pause(move(pause));
        },
        [attached_thread] {
            if (auto thread = attached_thread())
                thread->did_resume();
        });
}

void WatcherActor::stop_watching_thread_state_resources()
{
    if (!m_is_watching_thread_state_resources)
        return;

    m_is_watching_thread_state_resources = false;
    if (m_debugger_is_attached) {
        m_debugger_is_attached = false;
        auto tab = m_tab.strong_ref();
        if (!tab)
            return;
        devtools().delegate().detach_debugger(tab->description());
    }
}

void WatcherActor::send_thread_state_available_message(JsonObject resource)
{
    if (auto target = m_target.strong_ref())
        target->send_thread_state_resource_available_message(move(resource));
}

void WatcherActor::update_debugger_blackboxing(String const& url, Vector<WebView::DebuggerBlackboxRange> ranges, WebView::DebuggerBlackboxingOperation operation)
{
    auto& state = m_blackboxed_sources.ensure(url);
    state.update(ranges, operation);
    if (state.is_empty())
        m_blackboxed_sources.remove(url);

    if (auto tab = m_tab.strong_ref())
        devtools().delegate().update_debugger_blackboxing(tab->description(), Utf16String::from_utf8(url), move(ranges), operation);
}

bool WatcherActor::is_source_fully_blackboxed(StringView url) const
{
    auto source = m_blackboxed_sources.find(url);
    return source != m_blackboxed_sources.end()
        && source->value.fully_blackboxed
        && source->value.unblackboxed_ranges.is_empty();
}

bool WatcherActor::is_paused_in_source(Web::HTML::ScriptRegistryIdentifier source_id) const
{
    auto thread = m_thread.strong_ref();
    return thread && thread->is_paused_in_source(source_id);
}

StorageActor& WatcherActor::local_storage_actor()
{
    if (auto storage = m_local_storage.strong_ref())
        return *storage;

    m_local_storage = devtools().register_actor<StorageActor>(m_tab, Web::StorageAPI::StorageEndpointType::LocalStorage);
    add_child_actor(*m_local_storage);
    return *m_local_storage.strong_ref();
}

StorageActor& WatcherActor::session_storage_actor()
{
    if (auto storage = m_session_storage.strong_ref())
        return *storage;

    m_session_storage = devtools().register_actor<StorageActor>(m_tab, Web::StorageAPI::StorageEndpointType::SessionStorage);
    add_child_actor(*m_session_storage);
    return *m_session_storage.strong_ref();
}

void WatcherActor::send_storage_resource_available_message(StorageActor& storage)
{
    JsonArray resources;
    resources.must_append(storage.serialize_storage());

    JsonArray typed_resources;
    typed_resources.must_append(storage.resource_type());
    typed_resources.must_append(move(resources));

    JsonArray array;
    array.must_append(move(typed_resources));

    JsonObject message;
    message.set("type"sv, "resources-available-array"sv);
    message.set("array"sv, move(array));
    send_message(move(message));
}

void WatcherActor::send_indexed_db_resource_available_message()
{
    indexed_db_actor().get_storage_resource([weak_self = make_weak_ptr<WatcherActor>()](JsonObject indexed_db) mutable {
        auto self = weak_self.strong_ref();
        if (!self)
            return;

        JsonArray indexed_databases;
        indexed_databases.must_append(move(indexed_db));

        JsonArray indexed_database_resources;
        indexed_database_resources.must_append("indexed-db"sv);
        indexed_database_resources.must_append(move(indexed_databases));

        JsonArray array;
        array.must_append(move(indexed_database_resources));

        JsonObject message;
        message.set("type"sv, "resources-available-array"sv);
        message.set("array"sv, move(array));
        self->send_message(move(message));
    });
}

}
