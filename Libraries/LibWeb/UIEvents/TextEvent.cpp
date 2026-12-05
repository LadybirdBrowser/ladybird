/*
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/Bindings/RustEventTarget.h>
#include <LibWeb/UIEvents/TextEvent.h>

namespace Web::UIEvents {

// Defined in Bindings/Rust/src/ui_events/text_event.rs.
extern "C" void web_ui_events_initialize_text_event(DOM::Event*, FlatPtr data);

GC::Ref<DOM::Event> create_text_event(Utf16FlyString const& type, UIEventInit const& event_init, Utf16String const& data, HighResolutionTime::DOMHighResTimeStamp time_stamp)
{
    auto event = Bindings::RustUIEvent::create(type, event_init, time_stamp);
    web_ui_events_initialize_text_event(event.ptr(), data.raw_identity());
    return event;
}

}
