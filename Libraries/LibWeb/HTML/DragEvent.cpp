/*
 * Copyright (c) 2024, Maciej <sppmacd@pm.me>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/Bindings/RustEventTarget.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HTML/WindowProxy.h>

namespace Web::HTML {

extern "C" {

// Called by Bindings/Rust/src/html/drag_and_drop.rs and Bindings/Rust/src/ui_events/focus_event.rs.
WindowProxy* web_html_relevant_window_proxy(DOM::Node&, Window** window);
}

WindowProxy* web_html_relevant_window_proxy(DOM::Node& node, Window** window)
{
    auto& relevant = relevant_window(node);
    if (window)
        *window = &relevant;
    return relevant.window().ptr();
}

}
