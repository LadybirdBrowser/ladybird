/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/VM.h>
#include <LibWeb/Bindings/RustEventTarget.h>
#include <LibWeb/HTML/WindowProxy.h>
#include <LibWeb/UIEvents/Touch.h>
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
Touch* web_ui_events_create_touch(JSVM*, DOM::EventTarget*, TouchData const*);
DOM::EventTarget* web_ui_events_touch_target(Touch const*);
void web_ui_events_touch_data(Touch const*, TouchData*);
void web_ui_events_initialize_touch_event(JSVM*, DOM::Event*, ReadonlySpan<GC::Ref<Touch>> touches, ReadonlySpan<GC::Ref<Touch>> target_touches, ReadonlySpan<GC::Ref<Touch>> changed_touches, TouchEventModifiers);
void web_ui_events_touch_event_retarget_touch_lists(JSVM*, Bindings::RustInterfaceCell*, ReadonlySpan<GC::Ptr<DOM::EventTarget>> touch_targets);

// Called by Bindings/Rust/src/ui_events/touch_event.rs.
void web_ui_events_set_touch_target_list(DOM::Event*, ReadonlySpan<DOM::EventTarget*> touch_targets);
}

static JSVM* vm()
{
    return JS::HostABI::vm_to_abi(JS::VM::the());
}

GC::Ref<Touch> Touch::create(GC::Ref<DOM::EventTarget> target, TouchData const& data)
{
    return *web_ui_events_create_touch(vm(), target.ptr(), &data);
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
    auto event = Bindings::RustUIEvent::create(type, event_init, time_stamp);
    TouchEventModifiers touch_event_modifiers {
        .alt_key = (modifiers & Mod_Alt) != 0,
        .meta_key = (modifiers & Mod_Super) != 0,
        .ctrl_key = (modifiers & Mod_Ctrl) != 0,
        .shift_key = (modifiers & Mod_Shift) != 0,
    };
    web_ui_events_initialize_touch_event(vm(), event.ptr(), touches, target_touches, changed_touches, touch_event_modifiers);
    return event;
}

GC::Ref<DOM::Event> create_touch_event_for_create_event(HighResolutionTime::DOMHighResTimeStamp time_stamp)
{
    auto event = Bindings::RustUIEvent::create(Utf16FlyString {}, {}, time_stamp);
    web_ui_events_initialize_touch_event(vm(), event.ptr(), {}, {}, {}, {});
    return event;
}

void retarget_touch_lists(DOM::Event& event)
{
    if (auto* owner = event.rust_event_owner(Bindings::InterfaceName::TouchEvent))
        web_ui_events_touch_event_retarget_touch_lists(vm(), owner, event.touch_target_list().span());
}

void web_ui_events_set_touch_target_list(DOM::Event* event, ReadonlySpan<DOM::EventTarget*> touch_targets)
{
    auto& touch_target_list = event->touch_target_list();
    touch_target_list.ensure_capacity(touch_target_list.size() + touch_targets.size());
    for (auto* touch_target : touch_targets)
        touch_target_list.unchecked_append(touch_target);
}

}
