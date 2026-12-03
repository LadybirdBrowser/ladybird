/*
 * Copyright (c) 2021-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/VM.h>
#include <LibWeb/Bindings/RustEventTarget.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWeb/UIEvents/KeyboardEvent.h>

namespace Web::UIEvents {

extern "C" {

// Defined in Bindings/Rust/src/ui_events/keyboard_event.rs.
void web_ui_events_initialize_keyboard_event_from_platform_event(JSVM*, DOM::Event*, FlatPtr event_name, KeyCode, u32 modifiers, u32 code_point, bool repeat, KeyCode physical_key);
void web_ui_events_initialize_keyboard_event(JSVM*, DOM::Event*);
u32 web_ui_events_keyboard_event_key_code(Bindings::RustInterfaceCell const*);
void web_ui_events_keyboard_event_set_key_code(Bindings::RustInterfaceCell*, u32);
void web_ui_events_keyboard_event_set_is_composing(Bindings::RustInterfaceCell*, bool);
bool web_ui_events_produces_keypress(u32 code_point);

// Called by Bindings/Rust/src/ui_events/keyboard_event.rs.
Bindings::RustInterfaceCell* web_ui_events_keyboard_event_of_event(DOM::Event const*);
}

GC::Ref<DOM::Event> create_keyboard_event_from_platform_event(JS::Object const& relevant_global_object, Utf16FlyString const& event_name, KeyCode platform_key, unsigned modifiers, u32 code_point, bool repeat, KeyCode physical_key)
{
    UIEventInit event_init;
    event_init.bubbles = true;
    event_init.cancelable = true;
    event_init.composed = true;
    auto event = Bindings::RustUIEvent::create(event_name, event_init, HighResolutionTime::current_high_resolution_time(relevant_global_object));
    web_ui_events_initialize_keyboard_event_from_platform_event(JS::HostABI::vm_to_abi(JS::VM::the()), event.ptr(), event_name.raw_identity(), platform_key, modifiers, code_point, repeat, physical_key);
    return event;
}

GC::Ref<DOM::Event> create_keyboard_event_for_create_event(HighResolutionTime::DOMHighResTimeStamp time_stamp)
{
    auto event = Bindings::RustUIEvent::create(Utf16FlyString {}, {}, time_stamp);
    web_ui_events_initialize_keyboard_event(JS::HostABI::vm_to_abi(JS::VM::the()), event.ptr());
    return event;
}

Optional<u32> keyboard_event_key_code(DOM::Event const& event)
{
    auto* owner = event.rust_event_owner(Bindings::InterfaceName::KeyboardEvent);
    if (!owner)
        return {};
    return web_ui_events_keyboard_event_key_code(owner);
}

void set_keyboard_event_key_code(DOM::Event& event, u32 key_code)
{
    auto* owner = event.rust_event_owner(Bindings::InterfaceName::KeyboardEvent);
    VERIFY(owner);
    web_ui_events_keyboard_event_set_key_code(owner, key_code);
}

void set_keyboard_event_is_composing(DOM::Event& event, bool is_composing)
{
    auto* owner = event.rust_event_owner(Bindings::InterfaceName::KeyboardEvent);
    VERIFY(owner);
    web_ui_events_keyboard_event_set_is_composing(owner, is_composing);
}

bool produces_keypress(u32 code_point)
{
    return web_ui_events_produces_keypress(code_point);
}

Bindings::RustInterfaceCell* web_ui_events_keyboard_event_of_event(DOM::Event const* event)
{
    return event->rust_event_owner(Bindings::InterfaceName::KeyboardEvent);
}

}
