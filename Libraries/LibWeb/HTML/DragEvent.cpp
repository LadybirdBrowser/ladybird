/*
 * Copyright (c) 2024, Maciej <sppmacd@pm.me>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/VM.h>
#include <LibWeb/Bindings/RustEventTarget.h>
#include <LibWeb/HTML/DragDataStore.h>
#include <LibWeb/HTML/DragEvent.h>

namespace Web::HTML {

extern "C" {

void web_rust_initialize_drag_event(JSVM*, DOM::Event const*, UIEvents::MouseEventData const*, RustDragDataStore const*, size_t current_drag_operation);
void web_rust_finish_drag_event(Bindings::RustInterfaceCell const*);
FlatPtr web_rust_drag_event_drop_effect(Bindings::RustInterfaceCell const*);
FlatPtr web_rust_drag_event_operation(Bindings::RustInterfaceCell const*);
}

GC::Ref<DOM::Event> create_drag_event(Utf16FlyString const& name, UIEvents::MouseEventOptions const& options, double page_x, double page_y, double offset_x, double offset_y, HighResolutionTime::DOMHighResTimeStamp time_stamp, DragDataStore const& store, Utf16FlyString const& current_drag_operation)
{
    auto event = UIEvents::create_event_for_mouse_event(name, options, time_stamp);
    auto data = UIEvents::mouse_event_data(options, page_x, page_y, offset_x, offset_y);
    web_rust_initialize_drag_event(JS::HostABI::vm_to_abi(JS::VM::the()), event.ptr(), &data, store.rust_store(), current_drag_operation.raw_identity());
    return event;
}

GC::Ref<DOM::Event> create_drag_event_for_create_event(HighResolutionTime::DOMHighResTimeStamp time_stamp)
{
    auto event = UIEvents::create_event_for_mouse_event(Utf16FlyString {}, {}, time_stamp);
    UIEvents::MouseEventData data;
    web_rust_initialize_drag_event(JS::HostABI::vm_to_abi(JS::VM::the()), event.ptr(), &data, nullptr, "none"_utf16_fly_string.raw_identity());
    return event;
}

static Bindings::RustInterfaceCell const* drag_event_owner(DOM::Event const& event)
{
    auto* owner = event.rust_event_owner(Bindings::InterfaceName::DragEvent);
    VERIFY(owner);
    return owner;
}

void finish_drag_event(DOM::Event const& event)
{
    web_rust_finish_drag_event(drag_event_owner(event));
}

Utf16FlyString drag_event_drop_effect(DOM::Event const& event)
{
    return Utf16FlyString::adopt_raw(web_rust_drag_event_drop_effect(drag_event_owner(event)));
}

Utf16FlyString drag_event_operation(DOM::Event const& event)
{
    return Utf16FlyString::adopt_raw(web_rust_drag_event_operation(drag_event_owner(event)));
}

}
