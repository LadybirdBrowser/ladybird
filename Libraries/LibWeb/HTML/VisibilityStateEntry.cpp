/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/Bindings/Document.h>
#include <LibWeb/HTML/VisibilityStateEntry.h>

namespace Web::HTML {

extern "C" {
// Defined in Bindings/Rust/src/html/visibility_state_entry.rs.
VisibilityStateEntry* web_rust_html_create_visibility_state_entry(FlatPtr visibility_state, double timestamp);
}

GC::Ref<VisibilityStateEntry> VisibilityStateEntry::create(VisibilityState visibility_state, HighResolutionTime::DOMHighResTimeStamp timestamp)
{
    return *web_rust_html_create_visibility_state_entry(Bindings::idl_enum_to_string(visibility_state).into_raw(),
        timestamp);
}

}
