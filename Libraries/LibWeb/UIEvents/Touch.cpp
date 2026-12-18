/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/EventTarget.h>
#include <LibWeb/HTML/WindowProxy.h>
#include <LibWeb/UIEvents/Touch.h>
#include <LibWeb/UIEvents/UIEvent.h>
#include <LibWebCommon/UIEvents/KeyCode.h>

namespace Web::UIEvents {

// The modifier keys of a TouchEvent (Bindings/Rust/src/ui_events/touch_event.rs).
struct TouchEventModifiers {
    bool alt_key;
    bool meta_key;
    bool ctrl_key;
    bool shift_key;
};

extern "C" {

// Defined in Bindings/Rust/src/ui_events/touch.rs and touch_event.rs.
Touch* web_ui_events_create_touch(DOM::EventTarget*, TouchData const*);
DOM::EventTarget* web_ui_events_touch_target(Touch const*);
void web_ui_events_touch_data(Touch const*, TouchData*);
DOM::Event* web_ui_events_create_touch_event(UIEventData const*, ReadonlySpan<GC::Ref<Touch>> touches, ReadonlySpan<GC::Ref<Touch>> target_touches, ReadonlySpan<GC::Ref<Touch>> changed_touches, TouchEventModifiers);
}

GC::Ref<Touch> Touch::create(GC::Ref<DOM::EventTarget> target, TouchData const& data)
{
    return *web_ui_events_create_touch(target.ptr(), &data);
}

GC::Ref<DOM::EventTarget> Touch::target() const
{
    return *web_ui_events_touch_target(this);
}

TouchData Touch::data() const
{
    TouchData data;
    web_ui_events_touch_data(this, &data);
    return data;
}

GC::Ref<DOM::Event> create_touch_event(Utf16FlyString const& type, bool cancelable, GC::Ptr<HTML::WindowProxy> view, unsigned modifiers, ReadonlySpan<GC::Ref<Touch>> touches, ReadonlySpan<GC::Ref<Touch>> target_touches, ReadonlySpan<GC::Ref<Touch>> changed_touches, HighResolutionTime::DOMHighResTimeStamp time_stamp)
{
    UIEventInit event_init;
    event_init.bubbles = true;
    event_init.cancelable = cancelable;
    event_init.composed = true;
    event_init.view = view;
    auto event = ui_event_data(type, event_init, time_stamp);
    TouchEventModifiers touch_event_modifiers {
        .alt_key = (modifiers & Mod_Alt) != 0,
        .meta_key = (modifiers & Mod_Super) != 0,
        .ctrl_key = (modifiers & Mod_Ctrl) != 0,
        .shift_key = (modifiers & Mod_Shift) != 0,
    };
    return *web_ui_events_create_touch_event(&event, touches, target_touches, changed_touches, touch_event_modifiers);
}

}
