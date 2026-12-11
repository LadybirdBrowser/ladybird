/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/EventTiming/EventTiming.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Page/Page.h>

namespace Web::EventTiming {

extern "C" {
// Defined in Bindings/Rust/src/event_timing/event_timing.rs.
bool web_rust_event_timing_has_pending_event_timing_entries(HTML::Window*);
void web_rust_event_timing_dispatch_pending_event_timing_entries(HTML::Window*);
bool web_rust_event_timing_has_dispatched_input_event(HTML::Window*);

// Called by Bindings/Rust/src/event_timing.
void web_event_timing_request_frame(HTML::Window*);

void web_event_timing_request_frame(HTML::Window* window)
{
    window->associated_document().page().client().request_frame();
}
}

HTML::Window* relevant_window_of_event_target(DOM::EventTarget& target)
{
    if (auto* window = as_if<HTML::Window>(target))
        return window;
    if (auto* node = as_if<DOM::Node>(target))
        return as_if<HTML::Window>(*node->document().relevant_global_event_target());
    return nullptr;
}

bool has_pending_event_timing_entries(DOM::Document const& document)
{
    auto window = document.window();
    if (!window)
        return false;
    return web_rust_event_timing_has_pending_event_timing_entries(window.ptr());
}

// https://w3c.github.io/event-timing/#dispatch-pending-event-timing-entries
void dispatch_pending_event_timing_entries(DOM::Document& document)
{
    // 1. Let window be doc's relevant global object.
    auto& window = HTML::relevant_window(document);
    web_rust_event_timing_dispatch_pending_event_timing_entries(&window);
}

bool has_dispatched_input_event(HTML::Window& window)
{
    return web_rust_event_timing_has_dispatched_input_event(&window);
}

}
