/*
 * Copyright (c) 2024, Tim Ledbetter <tim.ledbetter@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/Bindings/RustEventTarget.h>
#include <LibWeb/HTML/BeforeUnloadEvent.h>

namespace Web::HTML {

extern "C" {
// Defined in Bindings/Rust/src/html/before_unload_event.rs.
DOM::Event* web_rust_before_unload_event_create(HighResolutionTime::DOMHighResTimeStamp time_stamp, FlatPtr type, bool bubbles, bool cancelable, bool composed);
DOM::Event* web_rust_before_unload_event_create_for_create_event(HighResolutionTime::DOMHighResTimeStamp time_stamp);
FlatPtr web_rust_before_unload_event_return_value(Bindings::RustInterfaceCell* event);
}

GC::Ref<DOM::Event> create_before_unload_event(HighResolutionTime::DOMHighResTimeStamp time_stamp, Utf16FlyString const& type, DOM::EventInit const& event_init)
{
    return *web_rust_before_unload_event_create(time_stamp, type.raw_identity(), event_init.bubbles, event_init.cancelable, event_init.composed);
}

GC::Ref<DOM::Event> create_before_unload_event(HighResolutionTime::DOMHighResTimeStamp time_stamp)
{
    return *web_rust_before_unload_event_create_for_create_event(time_stamp);
}

Optional<Utf16String> before_unload_event_return_value(DOM::Event const& event)
{
    auto* owner = event.rust_event_owner(Bindings::InterfaceName::BeforeUnloadEvent);
    if (!owner)
        return {};
    return Utf16String::adopt_raw(web_rust_before_unload_event_return_value(owner));
}

}
