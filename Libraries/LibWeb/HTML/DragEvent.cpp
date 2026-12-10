/*
 * Copyright (c) 2024, Maciej <sppmacd@pm.me>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/Bindings/RustEventTarget.h>
#include <LibWeb/HTML/DragEvent.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HTML/WindowProxy.h>

namespace Web::HTML {

extern "C" {

// Defined in Bindings/Rust/src/html/drag_event.rs.
void web_rust_initialize_drag_event_for_create_event(DOM::Event const*);

// Called by Bindings/Rust/src/html/drag_and_drop.rs.
WindowProxy* web_html_relevant_window_proxy(DOM::Node&);
}

GC::Ref<DOM::Event> create_drag_event_for_create_event(HighResolutionTime::DOMHighResTimeStamp time_stamp)
{
    auto event = UIEvents::create_event_for_mouse_event(Utf16FlyString {}, {}, time_stamp);
    web_rust_initialize_drag_event_for_create_event(event.ptr());
    return event;
}

WindowProxy* web_html_relevant_window_proxy(DOM::Node& node)
{
    return relevant_window(node).window().ptr();
}

}
