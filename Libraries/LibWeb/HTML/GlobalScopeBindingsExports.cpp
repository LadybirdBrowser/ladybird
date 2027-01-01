/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Utf16String.h>
#include <LibURL/RustIntegration.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/NavigableContainer.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HTML/WindowProxy.h>
#include <LibWeb/Page/Page.h>
#include <LibWebCommon/HTML/SandboxingFlagSet.h>

// NB: The engine functions that the Rust bindings of the members of Window call. The Rust bindings check the this value
//     and pass the start of its cell, the DOM::EventTarget of the Window.

namespace Web::HTML {

static Window& as_window(DOM::EventTarget* target)
{
    return static_cast<Window&>(*target);
}

extern "C" {
void web_html_window_page_did_request_alert(DOM::EventTarget*, FlatPtr message);
bool web_html_window_page_did_request_confirm(DOM::EventTarget*, FlatPtr message);
bool web_html_window_page_did_request_prompt(DOM::EventTarget*, FlatPtr message, FlatPtr default_, FlatPtr* result);
void web_html_run_animation_frame_steps(GC::Function<void(double)>&, double now);
}

void web_html_window_page_did_request_alert(DOM::EventTarget* target, FlatPtr message)
{
    auto& window = as_window(target);
    window.page().did_request_alert(window.associated_document().id(), Utf16String::from_raw(message));
}

bool web_html_window_page_did_request_confirm(DOM::EventTarget* target, FlatPtr message)
{
    auto& window = as_window(target);
    return window.page().did_request_confirm(window.associated_document().id(), Utf16String::from_raw(message));
}

bool web_html_window_page_did_request_prompt(DOM::EventTarget* target, FlatPtr message, FlatPtr default_, FlatPtr* result)
{
    *result = 0;
    auto& window = as_window(target);
    auto answer = window.page().did_request_prompt(window.associated_document().id(), Utf16String::from_raw(message), Utf16String::from_raw(default_));
    if (!answer.has_value())
        return false;
    *result = answer.release_value().to_raw_leaked();
    return true;
}

void web_html_run_animation_frame_steps(GC::Function<void(double)>& steps, double now)
{
    steps.function()(now);
}

}
