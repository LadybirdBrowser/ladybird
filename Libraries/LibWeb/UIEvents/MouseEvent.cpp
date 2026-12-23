/*
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Event.h>
#include <LibWeb/UIEvents/MouseEvent.h>

namespace Web::UIEvents {

extern "C" {

// Defined in Bindings/Rust/src/ui_events/platform_event.rs, mouse_event.rs and pointer_event.rs.
DOM::Event* web_ui_events_create_mouse_event(FlatPtr type, MouseEventOptions const&, double page_x, double page_y, double offset_x, double offset_y, HighResolutionTime::DOMHighResTimeStamp);
DOM::Event* web_ui_events_create_pointer_event(FlatPtr type, PointerEventOptions const&, double page_x, double page_y, double offset_x, double offset_y, HighResolutionTime::DOMHighResTimeStamp);
DOM::Event* web_ui_events_create_mouse_event_from_mouse_event(DOM::Event const* original, HighResolutionTime::DOMHighResTimeStamp);
bool web_ui_events_mouse_event_attributes(DOM::Event const*, MouseEventData*);
i32 web_ui_events_mouse_event_detail(DOM::Event const*);
void web_ui_events_mouse_event_set_offset(DOM::Event*, double offset_x, double offset_y);
bool web_ui_events_pointer_event_pointer_type(DOM::Event const*, FlatPtr* pointer_type);
}

GC::Ref<DOM::Event> create_mouse_event(Utf16FlyString const& type, MouseEventOptions const& options, double page_x, double page_y, double offset_x, double offset_y, HighResolutionTime::DOMHighResTimeStamp time_stamp)
{
    return *web_ui_events_create_mouse_event(type.raw_identity(), options, page_x, page_y, offset_x, offset_y, time_stamp);
}

GC::Ref<DOM::Event> create_mouse_event_from_mouse_event(DOM::Event const& mouse_event, HighResolutionTime::DOMHighResTimeStamp time_stamp)
{
    return *web_ui_events_create_mouse_event_from_mouse_event(&mouse_event, time_stamp);
}

Optional<MouseEventData> mouse_event_attributes(DOM::Event const& event)
{
    MouseEventData data;
    if (!web_ui_events_mouse_event_attributes(&event, &data))
        return {};
    return data;
}

i32 mouse_event_detail(DOM::Event const& event)
{
    return web_ui_events_mouse_event_detail(&event);
}

void set_mouse_event_offset(DOM::Event& event, double offset_x, double offset_y)
{
    web_ui_events_mouse_event_set_offset(&event, offset_x, offset_y);
}

GC::Ref<DOM::Event> create_pointer_event(Utf16FlyString const& type, PointerEventOptions const& options, double page_x, double page_y, double offset_x, double offset_y, HighResolutionTime::DOMHighResTimeStamp time_stamp)
{
    return *web_ui_events_create_pointer_event(type.raw_identity(), options, page_x, page_y, offset_x, offset_y, time_stamp);
}

Optional<Utf16FlyString> pointer_event_pointer_type(DOM::Event const& event)
{
    FlatPtr pointer_type = 0;
    if (!web_ui_events_pointer_event_pointer_type(&event, &pointer_type))
        return {};
    return Utf16FlyString::adopt_raw(pointer_type);
}

}
