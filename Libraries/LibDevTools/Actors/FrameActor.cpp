/*
 * Copyright (c) 2025, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Enumerate.h>
#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <LibCore/EventLoop.h>
#include <LibDevTools/Actors/AccessibilityActor.h>
#include <LibDevTools/Actors/CSSPropertiesActor.h>
#include <LibDevTools/Actors/ConsoleActor.h>
#include <LibDevTools/Actors/FrameActor.h>
#include <LibDevTools/Actors/InspectorActor.h>
#include <LibDevTools/Actors/NetworkEventActor.h>
#include <LibDevTools/Actors/StyleSheetsActor.h>
#include <LibDevTools/Actors/TabActor.h>
#include <LibDevTools/Actors/ThreadActor.h>
#include <LibDevTools/Actors/WatcherActor.h>
#include <LibDevTools/DevToolsDelegate.h>
#include <LibDevTools/DevToolsServer.h>
#include <LibTextCodec/Decoder.h>
#include <LibWebCommon/WebView/ConsoleOutput.h>

namespace DevTools {

static JsonArray serialize_frame_list(WeakPtr<TabActor> const& tab_actor)
{
    JsonArray frames;

    if (auto tab = tab_actor.strong_ref()) {
        JsonObject frame;
        frame.set("id"sv, tab->description().id);
        frame.set("title"sv, tab->description().title);
        frame.set("url"sv, tab->description().url);
        frames.must_append(move(frame));
    }

    return frames;
}

static void set_resources_available_message(JsonObject& message, StringView resource_type, JsonArray resources)
{
    JsonArray resource;
    resource.must_append(resource_type);
    resource.must_append(move(resources));

    JsonArray array;
    array.must_append(move(resource));

    message.set("type"sv, "resources-available-array"sv);
    message.set("array"sv, move(array));
}

NonnullRefPtr<FrameActor> FrameActor::create(DevToolsServer& devtools, String name, WeakPtr<TabActor> tab, WeakPtr<WatcherActor> watcher, CSSPropertiesActor& css_properties, ConsoleActor& console, InspectorActor& inspector, StyleSheetsActor& style_sheets, ThreadActor& thread, AccessibilityActor& accessibility)
{
    return adopt_ref(*new FrameActor(devtools, move(name), move(tab), move(watcher), css_properties, console, inspector, style_sheets, thread, accessibility));
}

FrameActor::FrameActor(DevToolsServer& devtools, String name, WeakPtr<TabActor> tab, WeakPtr<WatcherActor> watcher, CSSPropertiesActor& css_properties, ConsoleActor& console, InspectorActor& inspector, StyleSheetsActor& style_sheets, ThreadActor& thread, AccessibilityActor& accessibility)
    : Actor(devtools, move(name))
    , m_tab(move(tab))
    , m_watcher(move(watcher))
    , m_css_properties(move(css_properties))
    , m_console(move(console))
    , m_inspector(move(inspector))
    , m_style_sheets(move(style_sheets))
    , m_thread(move(thread))
    , m_accessibility(move(accessibility))
{
    add_child_actor(css_properties);
    add_child_actor(console);
    add_child_actor(inspector);
    add_child_actor(style_sheets);
    add_child_actor(thread);
    add_child_actor(accessibility);

    if (auto tab = m_tab.strong_ref()) {
        devtools.delegate().listen_for_console_messages(
            tab->description(),
            weak_callback(*this, [](auto& self, WebView::ConsoleOutput console_output) {
                self.on_console_message(move(console_output));
            }));

        // FIXME: We should adopt WebContent to inform us when style sheets are available or removed.
        Core::deferred_invoke([weak_self = make_weak_ptr<FrameActor>()] {
            auto self = weak_self.strong_ref();
            if (!self)
                return;
            auto tab = self->m_tab.strong_ref();
            if (!tab)
                return;

            self->devtools().delegate().retrieve_style_sheets(tab->description(),
                self->async_handler<FrameActor>({}, [](auto& self, auto style_sheets, auto& response) {
                    self.style_sheets_available(response, move(style_sheets));
                }));
        });

        devtools.delegate().listen_for_network_events(
            tab->description(),
            weak_callback(*this, [](auto& self, DevToolsDelegate::NetworkRequestData data) {
                self.on_network_request_started(move(data));
            }),
            weak_callback(*this, [](auto& self, DevToolsDelegate::NetworkResponseData data) {
                self.on_network_response_headers_received(move(data));
            }),
            weak_callback(*this, [](auto& self, u64 request_id, ByteBuffer data) {
                self.on_network_response_body_received(request_id, move(data));
            }),
            weak_callback(*this, [](auto& self, DevToolsDelegate::NetworkRequestCompleteData data) {
                self.on_network_request_finished(move(data));
            }));

        devtools.delegate().listen_for_navigation_events(
            tab->description(),
            weak_callback(*this, [](auto& self, String url) {
                self.on_navigation_started(move(url));
            }),
            weak_callback(*this, [](auto& self, String url, String title) {
                self.on_navigation_finished(move(url), move(title));
            }));

        devtools.delegate().listen_for_inspect_element_requests(
            tab->description(),
            weak_callback(*this, [](auto& self, Web::UniqueNodeID node_id) {
                if (auto console = self.m_console.strong_ref())
                    console->inspect_element(node_id);
            }));

        m_is_listening = true;
    }
}

FrameActor::~FrameActor()
{
    stop_listening();
}

// A frame target is replaced once its navigation finishes, but the page's requests outlive it: Some are still in
// flight, and the client asks for the details of finished ones later.
void FrameActor::take_network_events_from(FrameActor& previous_target)
{
    for (auto& [request_id, network_event] : previous_target.m_network_events) {
        previous_target.forget_child_actor(*network_event);
        add_child_actor(*network_event);
        m_network_events.set(request_id, network_event);
    }
    previous_target.m_network_events.clear();
}

void FrameActor::stop_listening()
{
    if (!m_is_listening)
        return;

    if (auto tab = m_tab.strong_ref()) {
        devtools().delegate().stop_listening_for_console_messages(tab->description());
        devtools().delegate().stop_listening_for_network_events(tab->description());
        devtools().delegate().stop_listening_for_navigation_events(tab->description());
        devtools().delegate().stop_listening_for_inspect_element_requests(tab->description());
    }

    m_is_listening = false;
}

void FrameActor::handle_message(Message const& message)
{
    JsonObject response;

    if (message.type == "detach"sv) {
        if (auto tab = m_tab.strong_ref()) {
            devtools().delegate().stop_listening_for_dom_mutations(tab->description());
            devtools().delegate().stop_listening_for_console_messages(tab->description());
            tab->reset_selected_node();
        }

        send_response(message, move(response));
        return;
    }

    if (message.type == "reload"sv) {
        bool bypass_cache = false;
        if (auto options = message.data.get_object("options"sv); options.has_value())
            bypass_cache = options->get_bool("force"sv).value_or(false);

        if (auto tab = m_tab.strong_ref())
            devtools().delegate().reload_tab(tab->description(), bypass_cache);

        send_response(message, move(response));
        return;
    }

    if (message.type == "goBack"sv) {
        if (auto tab = m_tab.strong_ref())
            devtools().delegate().traverse_the_history_by_delta(tab->description(), -1);

        send_response(message, move(response));
        return;
    }

    if (message.type == "goForward"sv) {
        if (auto tab = m_tab.strong_ref())
            devtools().delegate().traverse_the_history_by_delta(tab->description(), 1);

        send_response(message, move(response));
        return;
    }

    if (message.type == "listFrames"sv) {
        response.set("frames"sv, serialize_frame_list(m_tab));
        send_response(message, move(response));
        send_pending_navigation_document_events_after_target_switch();
        return;
    }

    if (message.type == "listWorkers"sv) {
        // FIXME: Return dedicated, shared, and service worker targets once
        //        Ladybird exposes worker targets to DevTools.
        response.set("workers"sv, JsonArray {});
        send_response(message, move(response));
        return;
    }

    send_unrecognized_packet_type_error(message);
}

void FrameActor::send_frame_update_message()
{
    JsonObject message;
    message.set("type"sv, "frameUpdate"sv);
    message.set("frames"sv, serialize_frame_list(m_tab));
    send_message(move(message));
}

void FrameActor::set_pending_navigation_document_events_after_target_switch(String const& url, String const& title)
{
    m_pending_navigation_document_events_after_target_switch = PendingNavigationDocumentEvents {
        .url = url,
        .title = title,
    };
}

void FrameActor::send_pending_navigation_document_events_after_target_switch()
{
    if (!m_pending_navigation_document_events_after_target_switch.has_value())
        return;

    auto pending_events = m_pending_navigation_document_events_after_target_switch.release_value();
    send_document_event("dom-loading"sv, pending_events.url);
    send_document_event("dom-interactive"sv, pending_events.url, pending_events.title);
    send_document_event("dom-complete"sv, pending_events.url);
}

JsonObject FrameActor::serialize_target() const
{
    JsonObject traits;
    traits.set("frames"sv, true);
    traits.set("isBrowsingContext"sv, true);
    traits.set("logInPage"sv, false);
    traits.set("navigation"sv, true);
    traits.set("supportsTopLevelTargetFlag"sv, true);
    traits.set("watchpoints"sv, false);

    JsonObject target;
    target.set("actor"sv, name());
    target.set("targetType"sv, "frame"sv);

    if (auto tab_actor = m_tab.strong_ref()) {
        target.set("title"sv, tab_actor->description().title);
        target.set("url"sv, tab_actor->description().url);
        target.set("browsingContextID"sv, tab_actor->description().id);
        target.set("followWindowGlobalLifeCycle"sv, true);
        target.set("innerWindowId"sv, tab_actor->inner_window_id());
        target.set("isPopup"sv, false);
        target.set("isPrivate"sv, false);
        target.set("outerWindowID"sv, tab_actor->description().id);
        target.set("processID"sv, 1);
        target.set("topInnerWindowId"sv, tab_actor->inner_window_id());
        target.set("isTopLevelTarget"sv, true);
    }

    target.set("traits"sv, move(traits));

    if (auto accessibility = m_accessibility.strong_ref())
        target.set("accessibilityActor"sv, accessibility->name());
    if (auto console = m_console.strong_ref())
        target.set("consoleActor"sv, console->name());
    if (auto css_properties = m_css_properties.strong_ref())
        target.set("cssPropertiesActor"sv, css_properties->name());
    if (auto inspector = m_inspector.strong_ref())
        target.set("inspectorActor"sv, inspector->name());
    if (auto style_sheets = m_style_sheets.strong_ref())
        target.set("styleSheetsActor"sv, style_sheets->name());
    if (auto thread = m_thread.strong_ref())
        target.set("threadActor"sv, thread->name());

    return target;
}

void FrameActor::style_sheets_available(JsonObject& response, Vector<Web::CSS::StyleSheetIdentifier> style_sheets)
{
    JsonArray sheets;

    String tab_url;
    if (auto tab_actor = m_tab.strong_ref())
        tab_url = tab_actor->description().url;

    auto style_sheets_actor = m_style_sheets.strong_ref();
    if (!style_sheets_actor)
        return;

    for (auto const& [i, style_sheet] : enumerate(style_sheets)) {
        auto resource_id = StyleSheetsActor::resource_id_for_index(style_sheets_actor->name(), i);

        JsonValue href;
        JsonValue source_map_base_url;
        JsonValue title;

        if (style_sheet.url.has_value()) {
            if (style_sheet.type == Web::CSS::StyleSheetIdentifier::Type::UserAgent) {
                // LibWeb sets the URL to a style sheet name for UA style sheets. DevTools would reject these invalid URLs.
                auto style_sheet_url = style_sheet.url->to_utf8();
                href = MUST(String::formatted("resource://{}", style_sheet_url));
                title = move(style_sheet_url);
                source_map_base_url = tab_url;
            } else if (style_sheet.type == Web::CSS::StyleSheetIdentifier::Type::StyleElement) {
                source_map_base_url = style_sheet.url->to_utf8();
            } else {
                auto style_sheet_url = style_sheet.url->to_utf8();
                href = style_sheet_url;
                source_map_base_url = move(style_sheet_url);
            }
        } else {
            source_map_base_url = tab_url;
        }

        JsonObject sheet;
        sheet.set("atRules"sv, JsonArray {});
        sheet.set("constructed"sv, false);
        sheet.set("disabled"sv, false);
        sheet.set("fileName"sv, JsonValue {});
        sheet.set("href"sv, move(href));
        sheet.set("isNew"sv, false);
        sheet.set("nodeHref"sv, tab_url);
        sheet.set("resourceId"sv, move(resource_id));
        sheet.set("ruleCount"sv, style_sheet.rule_count);
        sheet.set("sourceMapBaseURL"sv, move(source_map_base_url));
        sheet.set("sourceMapURL"sv, ""sv);
        sheet.set("styleSheetIndex"sv, i);
        sheet.set("system"sv, style_sheet.type == Web::CSS::StyleSheetIdentifier::Type::UserAgent);
        sheet.set("title"sv, move(title));

        sheets.must_append(move(sheet));
    }

    JsonArray stylesheets;
    stylesheets.must_append("stylesheet"sv);
    stylesheets.must_append(move(sheets));

    JsonArray array;
    array.must_append(move(stylesheets));

    response.set("type"sv, "resources-available-array"sv);
    response.set("array"sv, move(array));

    style_sheets_actor->set_style_sheets(move(style_sheets));
}

void FrameActor::send_source_resource_available_message()
{
    auto tab = m_tab.strong_ref();
    if (!tab)
        return;

    devtools().delegate().retrieve_sources(tab->description(),
        async_handler<FrameActor>({}, [](auto& self, auto sources, auto& response) {
            auto thread = self.m_thread.strong_ref();
            if (!thread)
                return;

            set_resources_available_message(response, "source"sv, thread->serialize_sources(sources));
        }));
}

void FrameActor::send_source_resource_available_message(Web::HTML::ScriptRegistryDescription const& source)
{
    auto thread = m_thread.strong_ref();
    if (!thread)
        return;

    JsonArray serialized_sources;
    serialized_sources.must_append(thread->serialize_source(source));

    JsonObject message;
    set_resources_available_message(message, "source"sv, move(serialized_sources));
    send_message(move(message));
}

void FrameActor::send_thread_state_resource_available_message(JsonObject resource)
{
    JsonArray resources;
    resources.must_append(move(resource));

    JsonObject message;
    set_resources_available_message(message, "thread-state"sv, move(resources));
    send_message(move(message));

    if (auto thread = m_thread.strong_ref(); thread && !thread->is_paused())
        schedule_target_switch();
}

static JsonArray serialize_console_stacktrace(Vector<WebView::StackFrame> const& stack)
{
    JsonArray stack_array;
    for (auto const& frame : stack) {
        JsonObject frame_object;
        frame_object.set("functionName"sv, frame.function.value_or("<anonymous>"_string));
        frame_object.set("filename"sv, frame.file.value_or("unknown"_string));
        frame_object.set("lineNumber"sv, static_cast<i64>(frame.line.value_or(0)));
        frame_object.set("columnNumber"sv, static_cast<i64>(frame.column.value_or(0)));
        stack_array.must_append(move(frame_object));
    }
    return stack_array;
}

void FrameActor::on_console_message(WebView::ConsoleOutput console_output)
{
    JsonArray console_messages;
    JsonArray error_messages;

    JsonObject message;

    auto set_location = [&](WebView::StackFrame const& location) {
        if (location.file.has_value()) {
            if (auto id = devtools().delegate().extension_id_for_source(*location.file); id.has_value())
                message.set("addonId"sv, id.release_value());
        }
        message.set("filename"sv, location.file.value_or("unknown"_string));
        message.set("lineNumber"sv, static_cast<i64>(location.line.value_or(0)));
        message.set("columnNumber"sv, static_cast<i64>(location.column.value_or(0)));
    };

    console_output.output.visit(
        [&](WebView::ConsoleLog& log) {
            switch (log.type) {
            case WebView::ConsoleLogType::ConsoleAPI:
                switch (log.level) {
                // The client prefixes an assertion's message with "Assertion failed", which the console has done already.
                case WebView::ConsoleLogLevel::Assert:
                case WebView::ConsoleLogLevel::Error:
                    message.set("level"sv, "error"sv);
                    break;
                // The client formats a count or a time itself, from fields the console doesn't send, so these go as the text
                // that the console formatted.
                case WebView::ConsoleLogLevel::Count:
                case WebView::ConsoleLogLevel::TimeEnd:
                case WebView::ConsoleLogLevel::TimeLog:
                case WebView::ConsoleLogLevel::Log:
                    message.set("level"sv, "log"sv);
                    break;
                // The console reports a reset only for a label that has no count, which the client shows as a warning.
                case WebView::ConsoleLogLevel::CountReset:
                case WebView::ConsoleLogLevel::Warn:
                    message.set("level"sv, "warn"sv);
                    break;
                case WebView::ConsoleLogLevel::Debug:
                    message.set("level"sv, "debug"sv);
                    break;
                case WebView::ConsoleLogLevel::Dir:
                    message.set("level"sv, "dir"sv);
                    break;
                case WebView::ConsoleLogLevel::DirXML:
                    message.set("level"sv, "dirxml"sv);
                    break;
                case WebView::ConsoleLogLevel::Group:
                    message.set("level"sv, "group"sv);
                    break;
                case WebView::ConsoleLogLevel::GroupCollapsed:
                    message.set("level"sv, "groupCollapsed"sv);
                    break;
                case WebView::ConsoleLogLevel::Info:
                    message.set("level"sv, "info"sv);
                    break;
                case WebView::ConsoleLogLevel::Table:
                    message.set("level"sv, "table"sv);
                    break;
                case WebView::ConsoleLogLevel::Trace:
                    // A trace arrives as a ConsoleTrace instead.
                    return;
                }
                break;
            case WebView::ConsoleLogType::LogPoint:
                message.set("level"sv, "logPoint"sv);
                break;
            case WebView::ConsoleLogType::LogPointError:
                message.set("level"sv, "logPointError"sv);
                break;
            }

            if (log.location.has_value()) {
                set_location(*log.location);
            } else {
                message.set("filename"sv, "<eval>"sv);
                message.set("lineNumber"sv, 1);
                message.set("columnNumber"sv, 1);
            }
            if (log.stacktrace.has_value())
                message.set("stacktrace"sv, serialize_console_stacktrace(*log.stacktrace));
            message.set("timeStamp"sv, console_output.timestamp.milliseconds_since_epoch());
            // An object argument names the object by its ID, which needs an actor before the client can expand it.
            JsonArray arguments;
            auto thread = m_thread.strong_ref();
            for (auto& argument : log.arguments)
                arguments.must_append(thread ? thread->resolve_object_references(argument, WebView::DebuggerObjectScope::Console) : move(argument));
            message.set("arguments"sv, move(arguments));

            console_messages.must_append(move(message));
        },
        [&](WebView::ConsoleTrace const& trace) {
            message.set("level"sv, "trace"sv);
            message.set("timeStamp"sv, console_output.timestamp.milliseconds_since_epoch());

            JsonArray arguments;
            if (!trace.label.is_empty())
                arguments.must_append(trace.label);
            message.set("arguments"sv, move(arguments));

            message.set("stacktrace"sv, serialize_console_stacktrace(trace.stack));

            if (trace.stack.is_empty()) {
                message.set("filename"sv, "unknown"sv);
                message.set("lineNumber"sv, 0);
                message.set("columnNumber"sv, 0);
            } else {
                set_location(trace.stack.first());
            }

            console_messages.must_append(move(message));
        },
        [&](WebView::ConsoleGroupEnd const&) {
            message.set("level"sv, "groupEnd"sv);
            message.set("filename"sv, "<eval>"sv);
            message.set("lineNumber"sv, 1);
            message.set("columnNumber"sv, 1);
            message.set("timeStamp"sv, console_output.timestamp.milliseconds_since_epoch());
            message.set("arguments"sv, JsonArray {});

            console_messages.must_append(move(message));
        },
        [&](WebView::ConsoleError const& error) {
            StringBuilder stack;

            for (auto const& frame : error.trace) {
                if (frame.function.has_value())
                    stack.append(*frame.function);
                stack.append('@');
                stack.append(frame.file.map([](auto const& file) -> StringView { return file; }).value_or("unknown"sv));
                stack.appendff(":{}:{}\n", frame.line.value_or(0), frame.column.value_or(0));
            }

            JsonObject preview;
            preview.set("kind"sv, "Error"sv);
            preview.set("message"sv, error.message);
            preview.set("name"sv, error.name);
            if (!stack.is_empty())
                preview.set("stack"sv, MUST(stack.to_string()));

            JsonObject exception;
            exception.set("class"sv, error.name);
            exception.set("isError"sv, true);
            exception.set("preview"sv, move(preview));

            JsonObject page_error;
            for (auto const& frame : error.trace) {
                if (!frame.file.has_value())
                    continue;
                auto id = devtools().delegate().extension_id_for_source(*frame.file);
                if (!id.has_value())
                    continue;
                page_error.set("addonId"sv, id.release_value());
                page_error.set("sourceName"sv, *frame.file);
                page_error.set("lineNumber"sv, static_cast<i64>(frame.line.value_or(0)));
                page_error.set("columnNumber"sv, static_cast<i64>(frame.column.value_or(0)));
                break;
            }
            page_error.set("error"sv, true);
            page_error.set("exception"sv, move(exception));
            page_error.set("hasException"sv, !error.trace.is_empty());
            page_error.set("isPromiseRejection"sv, error.inside_promise);
            page_error.set("timeStamp"sv, console_output.timestamp.milliseconds_since_epoch());

            message.set("pageError"sv, move(page_error));
            error_messages.must_append(move(message));
        });

    JsonArray array;

    if (!console_messages.is_empty()) {
        JsonArray console_message;
        console_message.must_append("console-message"sv);
        console_message.must_append(move(console_messages));

        array.must_append(move(console_message));
    }
    if (!error_messages.is_empty()) {
        JsonArray error_message;
        error_message.must_append("error-message"sv);
        error_message.must_append(move(error_messages));

        array.must_append(move(error_message));
    }

    if (array.is_empty())
        return;

    JsonObject resources_message;
    resources_message.set("type"sv, "resources-available-array"sv);
    resources_message.set("array"sv, move(array));
    send_message(move(resources_message));
}

void FrameActor::on_network_request_started(DevToolsDelegate::NetworkRequestData data)
{
    auto& actor = devtools().register_actor<NetworkEventActor>(data.request_id);
    add_child_actor(actor);
    actor.set_request_info(move(data.url), move(data.method), data.start_time, move(data.request_headers), move(data.request_body), move(data.initiator_type));
    if (auto tab = m_tab.strong_ref())
        actor.set_browsing_context_ids(tab->description().id, tab->inner_window_id());
    actor.set_referrer_policy(move(data.referrer_policy));
    actor.set_is_navigation_request(data.is_navigation_request);
    actor.set_priority(data.priority);
    m_network_events.set(data.request_id, actor);

    JsonArray events;
    events.must_append(actor.serialize_initial_event());

    JsonArray network_event;
    network_event.must_append("network-event"sv);
    network_event.must_append(move(events));

    JsonArray array;
    array.must_append(move(network_event));

    JsonObject message;
    message.set("type"sv, "resources-available-array"sv);
    message.set("array"sv, move(array));
    send_message(move(message));
}

void FrameActor::on_network_response_headers_received(DevToolsDelegate::NetworkResponseData data)
{
    auto it = m_network_events.find(data.request_id);
    if (it == m_network_events.end())
        return;

    auto& actor = *it->value;

    // Extract Content-Type before moving headers
    String mime_type;
    i64 headers_size = 0;
    for (auto const& header : data.response_headers) {
        headers_size += static_cast<i64>(header.name.bytes().size() + header.value.bytes().size() + 4);
        if (header.name.equals_ignoring_ascii_case("content-type"sv))
            mime_type = TextCodec::isomorphic_decode(header.value);
    }

    actor.set_response_headers(move(data.response_headers));

    // Build resource updates object
    JsonObject resource_updates;
    resource_updates.set("status"sv, String::number(data.status_code));
    resource_updates.set("statusText"sv, data.reason_phrase.value_or(String {}));
    resource_updates.set("headersSize"sv, headers_size);
    resource_updates.set("mimeType"sv, mime_type);
    resource_updates.set("fromCache"sv, data.cache_state != Requests::CacheState::NotCached);
    // FIXME: Get actual HTTP version from response
    resource_updates.set("httpVersion"sv, "HTTP/1.1"sv);
    // FIXME: Get actual remote address and port from connection
    resource_updates.set("remoteAddress"sv, String {});
    resource_updates.set("remotePort"sv, 0);
    // FIXME: Calculate actual waiting time (time between request sent and first byte received)
    resource_updates.set("waitingTime"sv, 0);
    // Mark headers as available
    resource_updates.set("responseHeadersAvailable"sv, true);

    JsonObject update_entry;
    update_entry.set("resourceId"sv, static_cast<i64>(data.request_id));
    update_entry.set("resourceType"sv, "network-event"sv);
    update_entry.set("resourceUpdates"sv, move(resource_updates));
    update_entry.set("browsingContextID"sv, actor.browsing_context_id());
    update_entry.set("innerWindowId"sv, actor.inner_window_id());

    JsonArray updates;
    updates.must_append(move(update_entry));

    JsonArray network_event_updates;
    network_event_updates.must_append("network-event"sv);
    network_event_updates.must_append(move(updates));

    JsonArray array;
    array.must_append(move(network_event_updates));

    JsonObject message;
    message.set("type"sv, "resources-updated-array"sv);
    message.set("array"sv, move(array));
    send_message(move(message));
}

void FrameActor::on_network_response_body_received(u64 request_id, ByteBuffer data)
{
    auto it = m_network_events.find(request_id);
    if (it == m_network_events.end())
        return;

    it->value->append_response_body(move(data));
}

void FrameActor::on_network_request_finished(DevToolsDelegate::NetworkRequestCompleteData data)
{
    auto it = m_network_events.find(data.request_id);
    if (it == m_network_events.end())
        return;

    auto& actor = *it->value;
    actor.set_request_complete(data.body_size, data.timing_info);

    // NB: Every timing is an offset from the start of the request, so the total time is when the response ended.
    auto total_time = max<i64>(data.timing_info.response_end_microseconds, 0) / 1000;

    // Build resource updates object with content and timing info
    JsonObject resource_updates;
    resource_updates.set("contentSize"sv, static_cast<i64>(data.body_size));
    resource_updates.set("transferredSize"sv, static_cast<i64>(data.body_size));
    resource_updates.set("totalTime"sv, total_time);
    // Mark as complete
    resource_updates.set("responseContentAvailable"sv, true);
    resource_updates.set("eventTimingsAvailable"sv, true);

    JsonObject update_entry;
    update_entry.set("resourceId"sv, static_cast<i64>(data.request_id));
    update_entry.set("resourceType"sv, "network-event"sv);
    update_entry.set("resourceUpdates"sv, move(resource_updates));
    update_entry.set("browsingContextID"sv, actor.browsing_context_id());
    update_entry.set("innerWindowId"sv, actor.inner_window_id());

    JsonArray updates;
    updates.must_append(move(update_entry));

    JsonArray network_event_updates;
    network_event_updates.must_append("network-event"sv);
    network_event_updates.must_append(move(updates));

    JsonArray array;
    array.must_append(move(network_event_updates));

    JsonObject message;
    message.set("type"sv, "resources-updated-array"sv);
    message.set("array"sv, move(array));
    send_message(move(message));
}

void FrameActor::send_document_event(StringView name, String const& url, Optional<StringView> title)
{
    JsonObject document_event;
    document_event.set("resourceType"sv, "document-event"sv);
    document_event.set("name"sv, name);
    document_event.set("time"sv, UnixDateTime::now().milliseconds_since_epoch());
    document_event.set("isFrameSwitching"sv, false);

    if (name == "will-navigate"sv)
        document_event.set("newURI"sv, url);
    if (name == "dom-loading"sv || name == "dom-interactive"sv)
        document_event.set("url"sv, url);
    if (title.has_value())
        document_event.set("title"sv, title.value());

    JsonArray events;
    events.must_append(move(document_event));

    JsonArray document_event_array;
    document_event_array.must_append("document-event"sv);
    document_event_array.must_append(move(events));

    JsonArray array;
    array.must_append(move(document_event_array));

    JsonObject resources_message;
    resources_message.set("type"sv, "resources-available-array"sv);
    resources_message.set("array"sv, move(array));
    send_message(move(resources_message));
}

void FrameActor::on_navigation_started(String url)
{
    m_finished_navigation.clear();
    if (auto thread = m_thread.strong_ref())
        thread->resume(WebView::DebuggerResumeMode::Continue);

    if (auto inspector = m_inspector.strong_ref())
        inspector->on_navigation_started();

    // Clear our internal tracking of network events
    m_network_events.clear();

    send_document_event("will-navigate"sv, url);
}

void FrameActor::on_navigation_finished(String url, String title)
{
    // Update the tab description with the new URL and title
    if (auto tab = m_tab.strong_ref())
        tab->navigate_to(url, title);

    if (auto inspector = m_inspector.strong_ref())
        inspector->on_navigation_finished();

    m_finished_navigation = PendingNavigationDocumentEvents { move(url), move(title) };
    schedule_target_switch();
}

void FrameActor::schedule_target_switch()
{
    if (!m_finished_navigation.has_value())
        return;

    Core::deferred_invoke([weak_self = make_weak_ptr<FrameActor>()] {
        auto self = weak_self.strong_ref();
        if (!self || !self->m_finished_navigation.has_value())
            return;

        auto thread = self->m_thread.strong_ref();
        if (thread && thread->is_paused())
            return;

        auto navigation = self->m_finished_navigation.release_value();
        if (auto watcher = self->m_watcher.strong_ref())
            watcher->switch_frame_target(*self, navigation.url, navigation.title);
    });
}

}
