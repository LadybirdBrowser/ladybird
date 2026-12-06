/*
 * Copyright (c) 2024, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Event.h>
#include <LibWeb/HTML/PopStateEvent.h>

namespace Web::HTML {

extern "C" {
// Defined in Bindings/Rust/src/html/pop_state_event.rs.
DOM::Event* web_rust_pop_state_event_create(HighResolutionTime::DOMHighResTimeStamp time_stamp, FlatPtr type, History const* history);
}

GC::Ref<DOM::Event> create_pop_state_event(HighResolutionTime::DOMHighResTimeStamp time_stamp, Utf16FlyString const& type, History const& history)
{
    return *web_rust_pop_state_event_create(time_stamp, type.raw_identity(), &history);
}

}
