/*
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/VM.h>
#include <LibWeb/Bindings/RustEventTarget.h>
#include <LibWeb/DOM/StaticRange.h>
#include <LibWeb/UIEvents/EventNames.h>
#include <LibWeb/UIEvents/InputEvent.h>

namespace Web::UIEvents {

extern "C" {

// Defined in Bindings/Rust/src/ui_events/input_event.rs.
void web_ui_events_initialize_input_event(JSVM*, DOM::Event*, bool has_data, size_t data, bool is_composing, size_t input_type, ReadonlySpan<GC::Ref<DOM::StaticRange>> target_ranges);

// Called by Bindings/Rust/src/ui_events/input_event.rs.
Bindings::RustInterfaceCell* web_ui_events_input_event_of_event(DOM::Event const*);
}

GC::Ref<DOM::Event> create_input_event_from_platform_event(Utf16FlyString const& type, InputEventOptions const& options, ReadonlySpan<GC::Ref<DOM::StaticRange>> target_ranges, HighResolutionTime::DOMHighResTimeStamp time_stamp)
{
    UIEventInit event_init;
    event_init.bubbles = true;
    event_init.cancelable = options.cancelable || type == EventNames::beforeinput;
    event_init.composed = true;
    auto event = Bindings::RustUIEvent::create(type, event_init, time_stamp);
    auto data = options.data.value_or({});
    web_ui_events_initialize_input_event(JS::HostABI::vm_to_abi(JS::VM::the()), event.ptr(), options.data.has_value(), move(data).into_raw(), options.is_composing, options.input_type.raw_identity(), target_ranges);
    return event;
}

Bindings::RustInterfaceCell* web_ui_events_input_event_of_event(DOM::Event const* event)
{
    return event->rust_event_owner(Bindings::InterfaceName::InputEvent);
}

}
