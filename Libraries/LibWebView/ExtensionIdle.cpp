/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/HashMap.h>
#include <AK/JsonArray.h>
#include <AK/NeverDestroyed.h>
#include <LibWebView/Application.h>
#include <LibWebView/Extension.h>
#include <LibWebView/ExtensionIdle.h>
#include <LibWebView/ExtensionRegistry.h>

namespace WebView::ExtensionIdle {

static NeverDestroyed<Query> s_query;
static NeverDestroyed<HashMap<u64, u64>> s_idle_seconds_for_testing;

void set_ui(Query query)
{
    *s_query = move(query);
}

void extension_did_unload(Extension const& extension)
{
    s_idle_seconds_for_testing->remove(extension.load_serial());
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
    s_idle_seconds_for_testing->set(extension->load_serial(), *seconds);
    return {};
}

// A single sample from the UI answers all pending queries, each at its own threshold.
static NeverDestroyed<Vector<Function<void(u64)>>> s_waiting;

void query_state(Extension& extension, ExtensionAPIReply reply, StringView arguments_json)
{
    if (!extension.has_api_permission("idle"sv))
        return reply("The extension does not have the idle permission"_string, {});
    auto arguments = JsonValue::from_string(arguments_json);
    if (arguments.is_error() || !arguments.value().is_array() || arguments.value().as_array().size() != 1)
        return reply("Expected a detection interval"_string, {});
    auto interval = arguments.value().as_array()[0].get_u64();
    if (!interval.has_value() || *interval < 15)
        return reply("Invalid idle detection interval"_string, {});

    if (s_waiting->size() >= 256)
        return reply("Too many pending idle queries"_string, {});

    auto done = [extension = NonnullRefPtr { extension }, interval = *interval, reply = move(reply)](u64 seconds) {
        if (!extension->is_loaded() || !extension->has_api_permission("idle"sv))
            return reply("The extension does not have the idle permission"_string, {});
        reply({}, seconds >= interval ? "\"idle\""_string : "\"active\""_string);
    };
    if (!*s_query)
        return done(s_idle_seconds_for_testing->get(extension.load_serial()).value_or(0));

    s_waiting->append(move(done));
    if (s_waiting->size() == 1) {
        (*s_query)([](IPC::ReplyOr<u64> result) {
            auto waiting = move(*s_waiting);
            for (auto& answer : waiting)
                answer(result.is_error() ? 0 : result.value());
        });
    }
}

}
