/*
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/UIEvents/CompositionEvent.h>

namespace Web::UIEvents {

// Defined in Bindings/Rust/src/ui_events/composition_event.rs.
extern "C" DOM::Event* web_ui_events_create_composition_event(UIEventData const*, FlatPtr data);

GC::Ref<DOM::Event> create_composition_event(Utf16FlyString const& type, UIEventInit const& event_init, Utf16String const& data, HighResolutionTime::DOMHighResTimeStamp time_stamp)
{
    auto event = ui_event_data(type, event_init, time_stamp);
    return *web_ui_events_create_composition_event(&event, data.raw_identity());
}

}
