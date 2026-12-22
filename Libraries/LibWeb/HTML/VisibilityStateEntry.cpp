/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/HTML/VisibilityStateEntry.h>

namespace Web::HTML {

// NB: Bindings/Rust/src/html/visibility_state.rs numbers the states in this order.
static_assert(to_underlying(VisibilityState::Visible) == 0);
static_assert(to_underlying(VisibilityState::Hidden) == 1);

extern "C" {
// Defined in Bindings/Rust/src/html/visibility_state_entry.rs.
VisibilityStateEntry* web_rust_html_create_visibility_state_entry(VisibilityState, double timestamp);
}

GC::Ref<VisibilityStateEntry> VisibilityStateEntry::create(VisibilityState visibility_state, HighResolutionTime::DOMHighResTimeStamp timestamp)
{
    return *web_rust_html_create_visibility_state_entry(visibility_state, timestamp);
}

}
