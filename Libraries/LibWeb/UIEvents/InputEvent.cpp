/*
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/StaticRange.h>
#include <LibWeb/HTML/EventNames.h>
#include <LibWeb/UIEvents/EventNames.h>
#include <LibWeb/UIEvents/InputEvent.h>
#include <LibWeb/UIEvents/UIEvent.h>

namespace Web::UIEvents {

// Defined in Bindings/Rust/src/ui_events/input_event.rs.
extern "C" DOM::Event* web_ui_events_create_input_event(UIEventData const*, bool has_data, FlatPtr data, bool is_composing, FlatPtr input_type, ReadonlySpan<GC::Ref<DOM::StaticRange>> target_ranges);

GC::Ref<DOM::Event> create_input_event_from_platform_event(Utf16FlyString const& type, InputEventOptions const& options, ReadonlySpan<GC::Ref<DOM::StaticRange>> target_ranges, HighResolutionTime::DOMHighResTimeStamp time_stamp)
{
    UIEventInit event_init;
    event_init.bubbles = true;
    event_init.cancelable = options.cancelable || type == EventNames::beforeinput;
    event_init.composed = true;
    auto event = ui_event_data(type, event_init, time_stamp);
    auto data = options.data.value_or({});
    return *web_ui_events_create_input_event(&event, options.data.has_value(), move(data).into_raw(), options.is_composing, options.input_type.raw_identity(), target_ranges);
}

}
