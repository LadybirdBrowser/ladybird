/*
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/UIEvents/MouseEvent.h>
#include <LibWebCommon/HighResolutionTime/Clocks.h>

namespace Web::UIEvents {

extern "C" {

// Defined in Bindings/Rust/src/ui_events/platform_event.rs, mouse_event.rs and pointer_event.rs.
DOM::Event* web_ui_events_create_click_for_labeled_control(DOM::Node* control, DOM::Event const* original);
bool web_ui_events_mouse_event_attributes(DOM::Event const*, MouseEventData*);
i32 web_ui_events_mouse_event_detail(DOM::Event const*);
void web_ui_events_mouse_event_move_to_target(DOM::Event*, DOM::Node const* target);
}

GC::Ref<DOM::Event> create_click_for_labeled_control(DOM::Node& control, DOM::Event const& original)
{
    return *web_ui_events_create_click_for_labeled_control(&control, &original);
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

void move_mouse_event_to_target(DOM::Event& event, DOM::Node const& target)
{
    web_ui_events_mouse_event_move_to_target(&event, &target);
}

bool fire_a_synthetic_pointer_event(DOM::Element& target, Utf16FlyString const& type, bool not_trusted)
{
    return web_ui_events_fire_a_synthetic_pointer_event(&target, type.raw_identity(), not_trusted, 0, HighResolutionTime::unsafe_shared_current_time());
}

}
