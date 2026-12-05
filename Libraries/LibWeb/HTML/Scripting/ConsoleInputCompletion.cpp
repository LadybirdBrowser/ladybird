/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/DOM/HTMLCollection.h>
#include <LibWeb/DOM/NodeList.h>
#include <LibWeb/HTML/Scripting/ConsoleInputCompletion.h>
#include <LibWeb/HTML/Scripting/Environments.h>

namespace Web::HTML {

// The completion of console input, which Libraries/LibWeb/Bindings/Rust/src/html/console_input_completion.rs runs.
extern "C" {
bool web_html_complete_console_input(EnvironmentSettingsObject*, ReadonlyBytes input, void* context, void (*append_match)(void*, ReadonlyBytes), void (*set_match_prop)(void*, ReadonlyBytes));
bool web_html_wrappable_is_node_list_or_html_collection(Bindings::Wrappable*);
}

bool web_html_wrappable_is_node_list_or_html_collection(Bindings::Wrappable* wrappable)
{
    return is<DOM::NodeList>(wrappable) || is<DOM::HTMLCollection>(wrappable);
}

Optional<ConsoleInputCompletion> complete_console_input(EnvironmentSettingsObject& settings, StringView input)
{
    ConsoleInputCompletion completion;
    auto completed = web_html_complete_console_input(
        &settings, input.bytes(), &completion,
        [](void* completion, ReadonlyBytes match) {
            static_cast<ConsoleInputCompletion*>(completion)->matches.append(String::from_utf8_without_validation(match));
        },
        [](void* completion, ReadonlyBytes match_prop) {
            static_cast<ConsoleInputCompletion*>(completion)->match_prop = String::from_utf8_without_validation(match_prop);
        });
    if (!completed)
        return {};
    return completion;
}

}
