/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Forward.h>

namespace Web::EventTiming {

// NB: The relevant global object of the given event target, if it is a Window. Only nodes and windows are the targets
//     of events that are timed.
HTML::Window* relevant_window_of_event_target(DOM::EventTarget&);

// https://w3c.github.io/event-timing/#dispatch-pending-event-timing-entries
void dispatch_pending_event_timing_entries(DOM::Document&);

// Whether dispatching the document's pending Event Timing entries would deliver anything to script: an entry it would
// queue, or the duration and event count of a pending pointerdown or keydown it would set.
bool has_pending_event_timing_entries(DOM::Document const&);

// https://w3c.github.io/event-timing/#sec-modifications-HTML
bool has_dispatched_input_event(HTML::Window&);

}
