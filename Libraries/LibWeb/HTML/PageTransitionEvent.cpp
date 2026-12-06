/*
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/HTML/PageTransitionEvent.h>

namespace Web::HTML {

extern "C" {
// Defined in Bindings/Rust/src/html/page_transition_event.rs.
DOM::Event* web_rust_page_transition_event_create(HighResolutionTime::DOMHighResTimeStamp time_stamp, FlatPtr type, bool bubbles, bool cancelable, bool composed, bool persisted);
}

GC::Ref<DOM::Event> create_page_transition_event(HighResolutionTime::DOMHighResTimeStamp time_stamp, Utf16FlyString const& type, DOM::EventInit const& event_init, bool persisted)
{
    return *web_rust_page_transition_event_create(time_stamp, type.raw_identity(), event_init.bubbles, event_init.cancelable, event_init.composed, persisted);
}

}
