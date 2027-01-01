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

}
