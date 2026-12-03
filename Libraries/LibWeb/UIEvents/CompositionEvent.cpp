/*
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/VM.h>
#include <LibWeb/Bindings/RustEventTarget.h>
#include <LibWeb/UIEvents/CompositionEvent.h>

namespace Web::UIEvents {

// Defined in Bindings/Rust/src/ui_events/composition_event.rs.
extern "C" void web_ui_events_initialize_composition_event(JSVM*, DOM::Event*, FlatPtr data);

GC::Ref<DOM::Event> create_composition_event(Utf16FlyString const& type, UIEventInit const& event_init, Utf16String const& data, HighResolutionTime::DOMHighResTimeStamp time_stamp)
{
    auto event = Bindings::RustUIEvent::create(type, event_init, time_stamp);
    web_ui_events_initialize_composition_event(JS::HostABI::vm_to_abi(JS::VM::the()), event.ptr(), data.raw_identity());
    return event;
}

}
