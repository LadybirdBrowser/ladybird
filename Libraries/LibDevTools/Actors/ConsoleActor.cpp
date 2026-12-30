/*
 * Copyright (c) 2025, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <AK/Time.h>
#include <LibDevTools/Actors/ConsoleActor.h>
#include <LibDevTools/Actors/TabActor.h>
#include <LibDevTools/Actors/ThreadActor.h>
#include <LibDevTools/DevToolsDelegate.h>
#include <LibDevTools/DevToolsServer.h>
#include <LibWebCommon/DOM/NodeType.h>

namespace DevTools {

NonnullRefPtr<ConsoleActor> ConsoleActor::create(DevToolsServer& devtools, String name, WeakPtr<TabActor> tab, WeakPtr<ThreadActor> thread)
{
    return adopt_ref(*new ConsoleActor(devtools, move(name), move(tab), move(thread)));
}

ConsoleActor::ConsoleActor(DevToolsServer& devtools, String name, WeakPtr<TabActor> tab, WeakPtr<ThreadActor> thread)
    : Actor(devtools, move(name))
    , m_tab(move(tab))
    , m_thread(move(thread))
{
}

ConsoleActor::~ConsoleActor() = default;

void ConsoleActor::did_unregister()
{
    while (!m_pending_evaluations.is_empty())
        send_evaluation_error(m_pending_evaluations.begin()->key, "The console target went away"_string);
    Actor::did_unregister();
}

void ConsoleActor::send_evaluation_result(String result_id, JsonValue value, bool is_throw, JsonValue exception_message)
{
    auto input = m_pending_evaluations.take(result_id);
    if (!input.has_value())
        return;

    JsonObject response;
    response.set("type"sv, "evaluationResult"sv);
    response.set("timestamp"sv, AK::UnixDateTime::now().milliseconds_since_epoch());
    response.set("resultID"sv, move(result_id));
    response.set("input"sv, input.release_value());
    response.set("result"sv, is_throw ? JsonValue {} : move(value));
    response.set("exception"sv, is_throw ? move(value) : JsonValue {});
    response.set("exceptionMessage"sv, move(exception_message));
    response.set("hasException"sv, is_throw);
    response.set("helperResult"sv, JsonValue {});
    send_message(move(response));
}

void ConsoleActor::send_evaluation_error(String result_id, String error)
{
    send_evaluation_result(move(result_id), error, true, error);
}

// The client selects the element of an inspectObject event's grip in its Inspector, resolving the grip's
// contentDomReference to a node actor through the walker's getNodeActorFromContentDomReference request.
void ConsoleActor::inspect_element(Web::UniqueNodeID node_id)
{
    auto tab = m_tab.strong_ref();
    if (!tab)
        return;

    JsonObject preview;
    preview.set("kind"sv, "DOMNode"sv);
    preview.set("nodeType"sv, to_underlying(Web::DOM::NodeType::ELEMENT_NODE));

    JsonObject content_dom_reference;
    content_dom_reference.set("browsingContextId"sv, tab->description().id);
    content_dom_reference.set("id"sv, node_id.value());

    JsonObject grip;
    grip.set("type"sv, "object"sv);
    grip.set("preview"sv, move(preview));
    grip.set("contentDomReference"sv, move(content_dom_reference));

    JsonObject message;
    message.set("type"sv, "inspectObject"sv);
    message.set("objectActor"sv, move(grip));
    message.set("inspectFromAnnotation"sv, "browser-context-menu"sv);
    send_message(move(message));
}

void ConsoleActor::handle_message(Message const& message)
{
    JsonObject response;

    if (message.type == "autocomplete"sv) {
        auto text = get_required_parameter<String>(message, "text"sv);
        if (!text.has_value())
            return;

        // The client asks for the completions at the cursor, a UTF-16 offset into the text, so only the text before it
        // is completed.
        auto input = text.release_value();
        if (auto cursor = message.data.get_integer<size_t>("cursor"sv); cursor.has_value()) {
            auto utf16_input = Utf16String::from_utf8(input);
            if (*cursor < utf16_input.length_in_code_units())
                input = utf16_input.substring_view(0, *cursor).to_utf8_but_should_be_ported_to_utf16();
        }

        auto tab = m_tab.strong_ref();
        if (!tab) {
            response.set("matches"sv, JsonValue {});
            send_response(message, move(response));
            return;
        }

        devtools().delegate().complete_console_input(tab->description(), input,
            async_handler(message, [](auto&, DevToolsDelegate::ConsoleInputCompletion completion, auto& response) {
                if (completion.matches.has_value()) {
                    JsonArray matches;
                    for (auto& match : *completion.matches)
                        matches.must_append(move(match));
                    response.set("matches"sv, move(matches));
                } else {
                    response.set("matches"sv, JsonValue {});
                }
                response.set("matchProp"sv, move(completion.match_prop));
                response.set("isElementAccess"sv, false);
            }));
        return;
    }

    if (message.type == "evaluateJSAsync"sv) {
        auto text = get_required_parameter<String>(message, "text"sv);
        if (!text.has_value())
            return;

        auto result_id = MUST(String::formatted("{}-{}", name(), m_execution_id++));

        response.set("resultID"sv, result_id);
        send_response(message, move(response));

        m_pending_evaluations.set(result_id, *text);
        // FIXME: We do not support eager evaluation of scripts.
        if (message.data.get_bool("eager"sv).value_or(false)) {
            send_evaluation_error(result_id, "Eager evaluation is not supported"_string);
            return;
        }

        auto tab = m_tab.strong_ref();
        if (!tab) {
            send_evaluation_error(result_id, "Unable to locate tab"_string);
            return;
        }

        if (auto frame_actor = message.data.get_string("frameActor"sv); frame_actor.has_value()) {
            auto thread = m_thread.strong_ref();
            auto frame_id = thread ? thread->frame_id_for_actor(*frame_actor) : Optional<u64> {};
            if (!frame_id.has_value()) {
                send_evaluation_error(result_id, "Unable to locate paused frame"_string);
                return;
            }

            devtools().delegate().evaluate_javascript_in_debugger_frame(tab->description(), *frame_id, *text,
                weak_callback(*this, [result_id, frame = *frame_actor](auto& self, auto result) {
                    auto thread = self.m_thread.strong_ref();
                    if (!thread || !thread->frame_id_for_actor(frame).has_value()) {
                        self.send_evaluation_error(result_id, "Unable to locate paused frame"_string);
                        return;
                    }
                    if (result.is_error()) {
                        self.send_evaluation_error(result_id, result.release_error());
                        return;
                    }
                    auto evaluation = result.release_value();
                    self.send_evaluation_result(result_id, thread->serialize_debugger_value(evaluation.value), evaluation.is_throw);
                }));
            return;
        }

        devtools().delegate().evaluate_javascript(tab->description(), *text,
            weak_callback(*this, [result_id](auto& self, auto result) {
                if (result.is_error()) {
                    self.send_evaluation_error(result_id, MUST(String::formatted("{}", result.error())));
                    return;
                }
                auto thread = self.m_thread.strong_ref();
                if (!thread) {
                    self.send_evaluation_error(result_id, "The console target went away"_string);
                    return;
                }
                self.send_evaluation_result(result_id, thread->serialize_debugger_value(result.value(), WebView::DebuggerObjectScope::Console));
            }));
        return;
    }

    send_unrecognized_packet_type_error(message);
}

}
