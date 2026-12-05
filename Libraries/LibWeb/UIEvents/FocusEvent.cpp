/*
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/Bindings/RustEventTarget.h>
#include <LibWeb/UIEvents/FocusEvent.h>

namespace Web::UIEvents {

// Defined in Bindings/Rust/src/ui_events/focus_event.rs.
extern "C" void web_ui_events_initialize_focus_event(DOM::Event*);

GC::Ref<DOM::Event> create_focus_event(Utf16FlyString const& type, UIEventInit const& event_init, GC::Ptr<DOM::EventTarget> related_target, HighResolutionTime::DOMHighResTimeStamp time_stamp)
{
    auto event = Bindings::RustUIEvent::create(type, event_init, time_stamp);
    event->set_related_target(related_target);
    web_ui_events_initialize_focus_event(event.ptr());
    return event;
}

}
