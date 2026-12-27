/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/HashMap.h>
#include <AK/JsonArray.h>
#include <AK/NeverDestroyed.h>
#include <LibCore/Timer.h>
#include <LibWebView/Application.h>
#include <LibWebView/Extension.h>
#include <LibWebView/ExtensionIdle.h>
#include <LibWebView/ExtensionRegistry.h>
#include <LibWebView/WebContentPage.h>

namespace WebView::ExtensionIdle {

// The interval applies to the whole extension. queryState() always uses its own interval.
struct Monitor {
    HashTable<Web::HTML::CrossProcessId> listeners;
    u64 interval { 60 };
    bool idle { false };
    u64 seconds_for_testing { 0 };
};

static NeverDestroyed<HashMap<u64, Monitor>> s_monitors;
static NeverDestroyed<Query> s_query;
static NeverDestroyed<RefPtr<Core::Timer>> s_timer;

// A single sample from the UI answers all pending queries, each at its own threshold.
static NeverDestroyed<Vector<Function<void(u64)>>> s_waiting;

static void sample(Function<void(u64)> done)
{
    s_waiting->append(move(done));
    if (s_waiting->size() == 1) {
        (*s_query)([](IPC::ReplyOr<u64> result) {
            auto waiting = move(*s_waiting);
            for (auto& answer : waiting)
                answer(result.is_error() ? 0 : result.value());
        });
    }
}

static void update(Extension const& extension, Monitor& monitor, u64 seconds)
{
    if (!extension.has_api_permission("idle"sv))
        return;
    bool idle = seconds >= monitor.interval;
    HashTable<Web::HTML::CrossProcessId> live;
    WebContentPage::for_each_extension_document(extension, [&](WebContentPage& page, Web::HTML::CrossProcessId id) {
        if (!monitor.listeners.contains(id))
            return;
        live.set(id);
        if (idle != monitor.idle)
            page.async_deliver_extension_event(id, {}, 0, "idle.onStateChanged"_string, idle ? "[\"idle\"]"_string : "[\"active\"]"_string); }, WebContentPage::IncludeDocumentsToCommit::Yes);
    monitor.listeners = move(live);
    monitor.idle = idle && !monitor.listeners.is_empty();
}

static void poll()
{
    // Adding a listener or changing the interval while the UI is sampling can use that same poll.
    static bool pending = false;
    if (pending)
        return;
    pending = true;
    sample([](u64 seconds) {
        pending = false;
        Optional<u64> next;
        for (auto const& extension : Application::extension_registry().extensions()) {
            auto monitor = s_monitors->get(extension->load_serial());
            if (!monitor.has_value() || monitor->listeners.is_empty())
                continue;
            update(*extension, *monitor, seconds);
            if (monitor->listeners.is_empty())
                continue;
            // While active, wait until the earliest possible transition. Check at least once
            // a minute for closed documents, and once a second for input while idle.
            auto delay = monitor->idle ? 1 : min<u64>(60, monitor->interval - seconds);
            next = min(next.value_or(delay), delay);
        }
        if (next.has_value() && *s_timer)
            (*s_timer)->restart(AK::Duration::from_seconds(*next));
    });
}

void set_ui(Query query)
{
    *s_query = move(query);
    if (*s_query)
        *s_timer = Core::Timer::create_single_shot(AK::Duration::zero(), poll);
    else
        *s_timer = nullptr;
}

static void stop_if_unused()
{
    if (!*s_timer)
        return;
    for (auto const& it : *s_monitors) {
        if (!it.value.listeners.is_empty())
            return;
    }
    (*s_timer)->stop();
}

void permission_revoked(Extension const& extension)
{
    // Keep the extension's interval. Its documents will subscribe again if permission returns.
    auto monitor = s_monitors->get(extension.load_serial());
    if (!monitor.has_value() || monitor->listeners.is_empty())
        return;
    monitor->listeners.clear();
    stop_if_unused();
}

void extension_did_unload(Extension const& extension)
{
    if (s_monitors->remove(extension.load_serial()))
        stop_if_unused();
}

static void start_observing(Extension const& extension, Monitor& monitor)
{
    // A new observer starts active and can immediately report idle. In particular,
    // raising the interval while idle does not imply the user just became active.
    monitor.idle = false;
    if (*s_timer)
        (*s_timer)->restart(AK::Duration::zero());
    else
        update(extension, monitor, monitor.seconds_for_testing);
}

String set_idle_time_for_testing(StringView argument)
{
    auto parts = argument.split_view(' ');
    auto seconds = parts.size() == 2 ? parts[0].to_number<u64>() : Optional<u64> {};
    if (!seconds.has_value())
        return "Expected an idle time and an extension ID"_string;
    auto extension = Application::extension_registry().find_by_id(parts[1]);
    if (!extension)
        return "No such extension"_string;
    auto& monitor = s_monitors->ensure(extension->load_serial());
    monitor.seconds_for_testing = *seconds;
    update(*extension, monitor, *seconds);
    return {};
}

void handle_request(Extension& extension, Web::HTML::CrossProcessId document_id, ExtensionAPIReply reply, StringView function_name, StringView arguments_json)
{
    if (!extension.has_api_permission("idle"sv))
        return reply("The extension does not have the idle permission"_string, {});
    auto arguments = JsonValue::from_string(arguments_json);
    if (arguments.is_error() || !arguments.value().is_array() || arguments.value().as_array().size() != 1)
        return reply("Expected one argument"_string, {});

    auto& monitor = s_monitors->ensure(extension.load_serial());
    auto const& argument = arguments.value().as_array()[0];
    if (function_name.is_one_of("addListener"sv, "removeListener"sv)) {
        if (!argument.is_string() || argument.as_string() != "onStateChanged"sv)
            return reply("There is no such idle event"_string, {});
        if (function_name == "addListener"sv) {
            bool first = monitor.listeners.is_empty();
            monitor.listeners.set(document_id);
            if (first)
                start_observing(extension, monitor);
        } else if (monitor.listeners.remove(document_id) && monitor.listeners.is_empty()) {
            stop_if_unused();
        }
        return reply({}, {});
    }

    auto interval = argument.get_u64();
    if (!interval.has_value() || *interval < 15)
        return reply("Invalid idle detection interval"_string, {});

    if (function_name == "setDetectionInterval"sv) {
        if (monitor.interval != *interval) {
            monitor.interval = *interval;
            if (!monitor.listeners.is_empty())
                start_observing(extension, monitor);
        }
        return reply({}, {});
    }

    if (s_waiting->size() >= 256)
        return reply("Too many pending idle queries"_string, {});

    auto done = [extension = NonnullRefPtr { extension }, interval = *interval, reply = move(reply)](u64 seconds) {
        if (!extension->is_loaded() || !extension->has_api_permission("idle"sv))
            return reply("The extension does not have the idle permission"_string, {});
        reply({}, seconds >= interval ? "\"idle\""_string : "\"active\""_string);
    };
    if (!*s_query)
        return done(monitor.seconds_for_testing);
    sample(move(done));
}

}
