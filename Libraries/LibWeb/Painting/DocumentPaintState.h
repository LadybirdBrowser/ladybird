/*
 * Copyright (c) 2026, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Forward.h>

namespace Web::Painting {

// Whether the document's window, the document, its root element or its body has a blocking wheel event listener, which
// covers the whole viewport with a blocking wheel event region.
bool has_root_blocking_wheel_event_listener(DOM::Document&);

void recompute_custom_highlight_states(Layout::BegunRead const& read, DOM::Document&, CSS::HighlightRegistry&);

}
