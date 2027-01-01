/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Page/Page.h>

namespace Web::EventTiming {

extern "C" {
// Called by Bindings/Rust/src/event_timing.
void web_event_timing_request_frame(HTML::Window*);

void web_event_timing_request_frame(HTML::Window* window)
{
    window->associated_document().page().client().request_frame();
}
}

}
